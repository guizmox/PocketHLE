//! `unicorn-engine`-backed CPU.
//!
//! Compiled only with `--features unicorn`. Apart from the build cost,
//! this is the authoritative ARM backend used at runtime.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

use ::unicorn_engine::unicorn_const::{
    Arch as UcArch, MemType, Mode, Prot as UcProt, TlbEntry, TlbType,
};
use ::unicorn_engine::{RegisterARM, RegisterMIPS, UcHookId, Unicorn};

use crate::{regs::ArmReg, Arch, Cpu, CpuError, Prot, StopReason};

#[path = "unicorn_arm_snapshot.rs"]
mod arm_snapshot;
pub use arm_snapshot::ArmRegisterSnapshot;

#[path = "unicorn_execution_snapshot.rs"]
mod execution_snapshot;
pub use execution_snapshot::ArmExecutionSnapshot;
use execution_snapshot::HookKind;

#[path = "unicorn_memory_snapshot.rs"]
mod memory_snapshot;
pub use memory_snapshot::ArmMemorySnapshot;

#[cfg(test)]
#[path = "unicorn_blocks.rs"]
mod blocks;
#[path = "unicorn_pacing.rs"]
mod pacing;
pub use pacing::ArmProfile;

#[path = "slice_timer.rs"]
mod slice_timer;

/// Which guest pages exist, and which of them the CPU is allowed to
/// fetch instructions from.
///
/// Shared with the virtual-TLB fill hook installed by
/// [`UnicornCpu::new_for_arch`], which is the only thing that answers
/// "may this page be read / written / executed" once we take Unicorn
/// off its architectural page-table walk.
#[derive(Default)]
struct GuestMap {
    /// `(start, end_exclusive, executable)` for every successful
    /// [`Cpu::map_region`], kept sorted by `start`.
    regions: Vec<(u64, u64, bool)>,
    /// Pages seen by an instruction fetch, kept sorted. Executable-capable
    /// data mappings retain the data-store path until actual code is fetched.
    promoted_exec: Vec<u64>,
    /// Explicit VirtualAlloc permissions take precedence over compatibility
    /// promotion of old heap/code arenas. Latest range overrides earlier ones.
    protected: Vec<(u64, u64, Prot)>,
}

impl GuestMap {
    fn insert(&mut self, start: u64, len: u64, exec: bool) {
        let entry = (start, start.saturating_add(len), exec);
        let at = self.regions.partition_point(|r| r.0 < start);
        self.regions.insert(at, entry);
    }

    fn remove(&mut self, start: u64, len: u64) {
        let end = start + len;
        self.regions = self
            .regions
            .iter()
            .flat_map(|&(lo, hi, exec)| {
                let mut parts = Vec::new();
                if hi <= start || lo >= end {
                    parts.push((lo, hi, exec));
                } else {
                    if lo < start {
                        parts.push((lo, start, exec));
                    }
                    if hi > end {
                        parts.push((end, hi, exec));
                    }
                }
                parts
            })
            .collect();
        self.protected = self
            .protected
            .iter()
            .flat_map(|&(lo, hi, prot)| {
                let mut parts = Vec::new();
                if hi <= start || lo >= end {
                    parts.push((lo, hi, prot));
                } else {
                    if lo < start {
                        parts.push((lo, start, prot));
                    }
                    if hi > end {
                        parts.push((end, hi, prot));
                    }
                }
                parts
            })
            .collect();
        self.promoted_exec
            .retain(|&page| page < start || page >= end);
    }
    /// `Some(executable)` when `addr` falls inside a mapped region.
    fn region_for(&self, addr: u64) -> Option<bool> {
        let at = self.regions.partition_point(|r| r.0 <= addr);
        self.regions[..at]
            .iter()
            .rev()
            .find(|r| addr < r.1)
            .map(|r| r.2)
    }

    fn is_promoted_exec(&self, page: u64) -> bool {
        !self.promoted_exec.is_empty() && self.promoted_exec.binary_search(&page).is_ok()
    }

    fn promote_exec(&mut self, page: u64) {
        if let Err(at) = self.promoted_exec.binary_search(&page) {
            self.promoted_exec.insert(at, page);
        }
    }
}

type FaultDiagnostic = (String, u64, bool);

pub struct UnicornCpu {
    // Field drop order matters: join the stop timer before closing Unicorn.
    scheduler_timer: Option<slice_timer::SliceTimer>,
    uc: Unicorn<'static, ()>,
    last_hook: Rc<RefCell<Option<u32>>>,
    /// Address of the last invalid memory access, recorded so crash
    /// reports can name the faulting address instead of just the
    /// access kind.
    last_fault: Rc<RefCell<Option<FaultDiagnostic>>>,
    last_access: Rc<Cell<Option<(u32, crate::GuestAccess)>>>,
    stop_requested: Rc<RefCell<bool>>,
    /// Mapping table backing the virtual-TLB hook; `None` when the
    /// architectural TLB is in use and Unicorn resolves pages itself.
    guest_map: Option<Rc<RefCell<GuestMap>>>,
    arch: Arch,
    mips_status: u32,
    code_hooks: Vec<(u32, u32, UcHookId, HookKind)>,
    inline_arithmetic: std::collections::HashMap<u32, Rc<Cell<crate::arithmetic64::Arithmetic64>>>,
    inline_error: Rc<RefCell<Option<String>>>,
    #[cfg(test)]
    backend_runs: u64,
    pacer: Option<Box<pacing::Pacer>>,
    // Keep alternating operands (for example CRT buffer comparisons) from
    // enumerating every Unicorn mapping on each permission probe.
    guest_access_regions: [Cell<Option<GuestAccessRegion>>; 4],
    next_guest_access_region: Cell<usize>,
    images: Rc<RefCell<crate::image_pages::ImagePages>>,
    deferred_memory: Rc<RefCell<crate::deferred_memory::PendingMemory>>,
    scheduler_timeout_us: u64,
    shared_regions:
        std::collections::BTreeMap<u32, (u32, std::sync::Arc<crate::shared_memory::SharedRegion>)>,
}

#[derive(Clone, Copy)]
struct GuestAccessRegion {
    begin: u64,
    end: u64,
    permissions: u32,
}

impl UnicornCpu {
    fn prepare_host_write(&mut self, va: u32, size: u32) -> Result<(), CpuError> {
        if self.shared_regions.iter().any(|(&base, (len, region))| {
            u64::from(base) < u64::from(va) + u64::from(size)
                && u64::from(base) + u64::from(*len) > u64::from(va)
                && !region.memory.writable()
        }) {
            return Err(CpuError::BadMemory { va, size });
        }

        materialize_images(&mut self.uc, &self.images, va, size)?;
        materialize_deferred(&mut self.uc, &self.deferred_memory, va, size)
    }

    fn invalidate_guest_access_regions(&mut self) {
        self.guest_access_regions = Default::default();
        self.next_guest_access_region.set(0);
    }

    pub fn new() -> Result<Self, CpuError> {
        Self::new_for_arch(Arch::Arm)
    }

    pub fn new_for_arch(arch: Arch) -> Result<Self, CpuError> {
        Self::new_with_vfp_mode(arch, false)
    }

    /// The experimental mode relaxes ARM scalar floating-point semantics.
    pub fn new_with_vfp_mode(arch: Arch, experimental_vfp: bool) -> Result<Self, CpuError> {
        let (uc_arch, mode) = match arch {
            Arch::Arm => (UcArch::ARM, Mode::LITTLE_ENDIAN),
            Arch::Mips => (UcArch::MIPS, Mode::MIPS32 | Mode::LITTLE_ENDIAN),
        };
        let mut uc = Unicorn::new(uc_arch, mode)
            .map_err(|e| CpuError::Backend(format!("Unicorn::new failed: {e:?}")))?;
        if arch == Arch::Arm {
            // This flat WinCE address space maps and protects 4 KiB pages.
            // ARM926's 1 KiB default also limits QEMU's IOTLB to 1024
            // physical sections, which demand-paged browser DLLs can exceed.
            // Set the granularity before any operation initializes Unicorn.
            uc.ctl_set_page_size(4096)
                .map_err(|e| CpuError::Backend(format!("ARM page size: {e:?}")))?;
            if experimental_vfp {
                // Private ARM scalar VFP control (one unsigned int argument).
                let result = unsafe {
                    ::unicorn_engine::uc_ctl(
                        uc.get_handle(),
                        ::unicorn_engine::ControlType(0x4400_504c_u32 as _),
                        1u32,
                    )
                };
                if result as u32 != 0 {
                    return Err(CpuError::Backend(format!(
                        "configuring experimental VFP mode: {result:?}"
                    )));
                }
            }
            let _ = uc.reg_write(RegisterARM::FPEXC, 0x4000_0000);
            let _ = uc.reg_write(RegisterARM::C1_C0_2, 0x00F0_0000);
        }
        let last_fault: Rc<RefCell<Option<FaultDiagnostic>>> = Rc::new(RefCell::new(None));
        let images = Rc::new(RefCell::new(crate::image_pages::ImagePages {
            ..Default::default()
        }));
        let deferred_memory = Rc::new(RefCell::new(
            crate::deferred_memory::PendingMemory::default(),
        ));
        let guest_map = install_virtual_tlb(&mut uc, arch, &last_fault, &images, &deferred_memory);
        let last_access = Rc::new(Cell::new(None));
        let access = last_access.clone();
        let sink = last_fault.clone();
        let pending = images.clone();
        if guest_map.is_none() {
            let _ = uc.add_mem_hook(
                ::unicorn_engine::unicorn_const::HookType::MEM_INVALID,
                0,
                u64::MAX,
                move |uc, kind, addr, size, _value| {
                    use crate::GuestAccess;
                    if matches!(
                        kind,
                        MemType::READ_UNMAPPED | MemType::WRITE_UNMAPPED | MemType::FETCH_UNMAPPED
                    ) {
                        match materialize_images(uc, &pending, addr as u32, size as u32) {
                            Ok(true) => return true,
                            Err(error) => {
                                *sink.borrow_mut() = Some((error.to_string(), addr, false));
                                return false;
                            }
                            Ok(false) => {}
                        }
                    }
                    let mut fault = sink.borrow_mut();
                    let guest_fault = fault.as_ref().is_none_or(|(_, _, guest)| *guest);
                    if guest_fault {
                        let operation = match kind {
                            MemType::READ_UNMAPPED | MemType::READ_PROT => Some(GuestAccess::Read),
                            MemType::WRITE_UNMAPPED | MemType::WRITE_PROT => {
                                Some(GuestAccess::Write)
                            }
                            MemType::FETCH_UNMAPPED | MemType::FETCH_PROT => {
                                Some(GuestAccess::Execute)
                            }
                            _ => None,
                        };
                        if let (Ok(address), Some(operation)) = (u32::try_from(addr), operation) {
                            access.set(Some((address, operation)));
                        }
                        *fault = Some((format!("{kind:?} size={size}"), addr, true));
                    }
                    false
                },
            );
        }
        Ok(Self {
            uc,
            arch,
            last_fault,
            last_access,
            guest_map,
            last_hook: Rc::new(RefCell::new(None)),
            stop_requested: Rc::new(RefCell::new(false)),
            mips_status: 0,
            code_hooks: Vec::new(),
            inline_arithmetic: std::collections::HashMap::new(),
            inline_error: Rc::new(RefCell::new(None)),
            #[cfg(test)]
            backend_runs: 0,
            pacer: None,
            guest_access_regions: Default::default(),
            next_guest_access_region: Cell::new(0),
            images,
            deferred_memory,
            scheduler_timeout_us: 0,
            shared_regions: Default::default(),
            scheduler_timer: None,
        })
    }
}

/// Serve the softmmu from our own mapping table instead of the guest's
/// page tables, and return that table.
///
/// This is the single biggest win available to a software-rendered
/// Pocket PC game. PocketHLE loads WinCE images flat and never builds
/// ARM page tables, so guest code runs with the MMU off — and QEMU's
/// MMU-disabled path hands back `PAGE_READ | PAGE_WRITE | PAGE_EXEC`
/// for *every* page. A page QEMU believes is executable keeps its
/// `TLB_NOTDIRTY` bit forever, because `notdirty_write()` only clears
/// it when the TLB entry has no code address; and a store to a
/// `TLB_NOTDIRTY` page abandons the TCG inline fast path for a C
/// helper. `jit_store_tlb_variants` in `tests/jit_microbench.rs`
/// measures the difference: 38.1 ns per guest store with the
/// architectural TLB, 3.6 ns with this one.
///
/// Zuma paints its 800x480 frame with plain `STR` instructions rather
/// than a memcpy, so that 10x store penalty *was* its frame budget.
/// Marking data pages non-executable is what lets QEMU clear
/// `TLB_NOTDIRTY` and inline them.
///
/// The same measurement shows the fast path also requires that no
/// memory hook covers the address (`uc_mem_hook_installed()` is the
/// third condition in `notdirty_write()`), which is why the caller only
/// installs the `MEM_INVALID` hook when this returns `None`: fault
/// addresses are recorded here instead, and with the access type.
///
/// Set `POCKETHLE_CPU_TLB=1` to keep Unicorn's architectural TLB, which
/// restores the pre-optimisation behaviour exactly.
fn install_virtual_tlb(
    uc: &mut Unicorn<'static, ()>,
    arch: Arch,
    last_fault: &Rc<RefCell<Option<FaultDiagnostic>>>,
    images: &Rc<RefCell<crate::image_pages::ImagePages>>,
    deferred_memory: &Rc<RefCell<crate::deferred_memory::PendingMemory>>,
) -> Option<Rc<RefCell<GuestMap>>> {
    if std::env::var_os("POCKETHLE_CPU_TLB").is_some() {
        return None;
    }
    if uc.ctl_set_tlb_type(TlbType::VIRTUAL).is_err() {
        return None;
    }
    if arch == Arch::Mips {
        // A MIPS refill must not restore delay-slot state before resuming
        // translated code. Older Unicorn libraries keep their CPU TLB.
        let mapping_only = unsafe {
            ::unicorn_engine::uc_ctl(
                uc.get_handle(),
                ::unicorn_engine::ControlType(0x4400504au32 as _),
                0x50484d4950535631u64,
            )
        };
        if mapping_only as u32 != 0 {
            let _ = uc.ctl_set_tlb_type(TlbType::CPU);
            return None;
        }
    }
    let map: Rc<RefCell<GuestMap>> = Rc::new(RefCell::new(GuestMap::default()));
    let regions = map.clone();
    let sink = last_fault.clone();
    // `begin > end` is Unicorn's "every address" bound check. The
    // address handed to the callback is already page-aligned.
    let pending = images.clone();
    let deferred = deferred_memory.clone();
    let installed = uc.add_tlb_hook(1, 0, move |uc, page, kind| {
        if let Err(error) = materialize_images(uc, &pending, page as u32, 1) {
            *sink.borrow_mut() = Some((error.to_string(), page, false));
            return None;
        }
        // Native protect/unmap invalidates code with FETCH translations too.
        // Data-only pending ranges must not read pixels for that maintenance,
        // nor become executable via the legacy data-code promotion path.
        let deferred_fetch = kind == MemType::FETCH && deferred.borrow().pending(page as u32);
        let mut map = regions.borrow_mut();
        let Some(_) = map.region_for(page) else {
            *sink.borrow_mut() = Some((format!("{kind:?} unmapped"), page, true));
            return None;
        };
        if let Some(&(_, _, prot)) = map
            .protected
            .iter()
            .rev()
            .find(|&&(start, end, _)| page >= start && page < end)
        {
            let required = match kind {
                MemType::FETCH => Prot::EXEC,
                MemType::WRITE => Prot::WRITE,
                _ => Prot::READ,
            };
            if !prot.contains(required) {
                *sink.borrow_mut() = Some((format!("{kind:?} protected"), page, true));
                return None;
            }
            if deferred_fetch {
                return Some(TlbEntry {
                    paddr: page,
                    perms: UcProt::READ | UcProt::WRITE,
                });
            }
            drop(map);
            if let Err(error) = materialize_deferred(uc, &deferred, page as u32, 1) {
                *sink.borrow_mut() = Some((error.to_string(), page, false));
                return None;
            }
            return Some(TlbEntry {
                paddr: page,
                perms: map_prot(prot),
            });
        }
        // Report read/write for anything mapped, matching what the
        // MMU-disabled ARM walk used to grant: Unicorn still enforces
        // the region's own `UC_PROT_*` bits in its store/load helper,
        // and a page we hand back as non-executable stays on the slow
        // helper path anyway whenever it is genuinely read-only.
        let mut perms = UcProt::READ | UcProt::WRITE;
        if deferred_fetch {
            return Some(TlbEntry { paddr: page, perms });
        }
        if map.is_promoted_exec(page) {
            perms |= UcProt::EXEC;
        } else if kind == MemType::FETCH {
            // The mapping's executable permission is not evidence that data
            // on this page has ever been code. Advertise EXEC to the TLB on
            // its first instruction fetch, including legacy heap trampolines.
            // Keep it afterwards so guest writes invalidate translated code;
            // code generation also re-arms existing physical aliases. Native
            // mapping permissions and explicit protection checks stay intact.
            map.promote_exec(page);
            perms |= UcProt::EXEC;
        }
        drop(map);
        if let Err(error) = materialize_deferred(uc, &deferred, page as u32, 1) {
            *sink.borrow_mut() = Some((error.to_string(), page, false));
            return None;
        }
        Some(TlbEntry { paddr: page, perms })
    });
    if installed.is_err() {
        // Without the hook the virtual TLB would derive permissions
        // from the access type alone, so a page used for both loads
        // and stores would refill on every access. Go back to the
        // architectural TLB instead.
        let _ = uc.ctl_set_tlb_type(TlbType::CPU);
        return None;
    }
    if arch == Arch::Mips {
        log::info!("MIPS virtual TLB enabled");
        return Some(map);
    }
    // Installed callback above always returns paddr == page. Only this fixed
    // mapping contract permits cross-page direct TB links. A CPU-TLB fallback
    // never opts in; older native libraries safely reject the private control.
    let chaining = unsafe {
        ::unicorn_engine::uc_ctl(
            uc.get_handle(),
            ::unicorn_engine::ControlType(0x44005049u32 as _),
            0x504841524d494431u64,
        )
    };
    if chaining as u32 == 0 {
        log::info!("ARM identity-mapping block chaining enabled");
    }
    Some(map)
}

/// Called only by a TLB miss, an invalid access, or an HLE host access.
/// No per-instruction/read/write hook is installed on the normal fast path.
fn materialize_images(
    uc: &mut Unicorn<'_, ()>,
    images: &Rc<RefCell<crate::image_pages::ImagePages>>,
    va: u32,
    len: u32,
) -> Result<bool, CpuError> {
    crate::image_batch::materialize(&mut UnicornImageBackend(uc), images, va, len)
}

fn materialize_deferred(
    uc: &mut Unicorn<'_, ()>,
    pending: &Rc<RefCell<crate::deferred_memory::PendingMemory>>,
    va: u32,
    len: u32,
) -> Result<(), CpuError> {
    let regions = pending.borrow().overlapping(va, len);
    for region in regions {
        let bytes = region
            .source
            .materialize()
            .map_err(|e| CpuError::Backend(format!("deferred memory: {e}")))?;
        if bytes.len() != region.size as usize {
            return Err(CpuError::Backend("deferred memory size mismatch".into()));
        }
        uc.mem_write(region.base as u64, &bytes)
            .map_err(|e| CpuError::Backend(format!("deferred memory write: {e:?}")))?;
        pending.borrow_mut().remove(region.base);
    }
    Ok(())
}

struct UnicornImageBackend<'a, 'uc>(&'a mut Unicorn<'uc, ()>);
impl crate::image_batch::ImageBackend for UnicornImageBackend<'_, '_> {
    fn map(&mut self, address: u32, size: u32, prot: Prot) -> Result<(), CpuError> {
        self.0
            .mem_map(address as u64, size as u64, map_prot(prot))
            .map_err(|e| CpuError::Backend(format!("image batch mem_map: {e:?}")))
    }
    fn write(&mut self, address: u32, bytes: &[u8]) -> Result<(), CpuError> {
        self.0
            .mem_write(address as u64, bytes)
            .map_err(|e| CpuError::Backend(format!("image batch mem_write: {e:?}")))
    }
    fn unmap(&mut self, address: u32, size: u32) -> Result<(), CpuError> {
        self.0
            .mem_unmap(address as u64, size as u64)
            .map_err(|e| CpuError::Backend(format!("image batch mem_unmap: {e:?}")))
    }
}

fn map_prot(p: Prot) -> UcProt {
    let mut m = UcProt::NONE;
    if p.contains(Prot::READ) {
        m |= UcProt::READ;
    }
    if p.contains(Prot::WRITE) {
        m |= UcProt::WRITE;
    }
    if p.contains(Prot::EXEC) {
        m |= UcProt::EXEC;
    }
    m
}

fn map_arm_reg(r: ArmReg) -> RegisterARM {
    use ArmReg::*;
    match r {
        R0 => RegisterARM::R0,
        R1 => RegisterARM::R1,
        R2 => RegisterARM::R2,
        R3 => RegisterARM::R3,
        R4 => RegisterARM::R4,
        R5 => RegisterARM::R5,
        R6 => RegisterARM::R6,
        R7 => RegisterARM::R7,
        R8 => RegisterARM::R8,
        R9 => RegisterARM::R9,
        R10 => RegisterARM::R10,
        R11 => RegisterARM::R11,
        R12 => RegisterARM::R12,
        Sp => RegisterARM::SP,
        Lr => RegisterARM::LR,
        Pc => RegisterARM::PC,
        Cpsr => RegisterARM::CPSR,
    }
}

fn map_mips_reg(r: ArmReg) -> RegisterMIPS {
    use ArmReg::*;
    match r {
        R0 => RegisterMIPS::A0,
        R1 => RegisterMIPS::A1,
        R2 => RegisterMIPS::A2,
        R3 => RegisterMIPS::A3,
        R4 => RegisterMIPS::S0,
        R5 => RegisterMIPS::S1,
        R6 => RegisterMIPS::S2,
        R7 => RegisterMIPS::S3,
        R8 => RegisterMIPS::S4,
        R9 => RegisterMIPS::S5,
        R10 => RegisterMIPS::S6,
        R11 => RegisterMIPS::S7,
        R12 => RegisterMIPS::GP,
        Sp => RegisterMIPS::SP,
        Lr => RegisterMIPS::RA,
        Pc => RegisterMIPS::PC,
        Cpsr => RegisterMIPS::DSPCARRY,
    }
}

/// Serve the exact existing arithmetic while Unicorn is in its code callback.
/// Advancing PC skips the intercepted word; the next ARM BX LR preserves ARM /
/// Thumb interworking. A timer stop at that point resumes at the BX LR, never
/// recomputing a published result. CPSR, FPSCR, LR, SP and R2..R12 are untouched.
fn serve_inline_arithmetic64(
    uc: &mut Unicorn<'_, ()>,
    address: u32,
    operation: crate::arithmetic64::Arithmetic64,
) -> Result<(), ::unicorn_engine::uc_error> {
    let low = uc.reg_read(RegisterARM::R0)? as u32 as u64;
    if operation == crate::arithmetic64::Arithmetic64::SingleSquareRoot {
        uc.reg_write(RegisterARM::R0, operation.evaluate(low, 0))?;
        return uc.reg_write(RegisterARM::PC, u64::from(address.wrapping_add(4)));
    }
    let n = low | ((uc.reg_read(RegisterARM::R1)? as u32 as u64) << 32);
    let d = if operation.unary() {
        0
    } else {
        uc.reg_read(RegisterARM::R2)? as u32 as u64
            | ((uc.reg_read(RegisterARM::R3)? as u32 as u64) << 32)
    };
    let value = operation.evaluate(n, d);
    uc.reg_write(RegisterARM::R0, value as u32 as u64)?;
    uc.reg_write(RegisterARM::R1, (value >> 32) as u64)?;
    uc.reg_write(RegisterARM::PC, u64::from(address.wrapping_add(4)))
}

/// Optional per-slice wall-clock watchdog, in microseconds.
///
/// Returns `0` (disabled) by default. We deliberately do **not** bound
/// a slice by an instruction *count*: passing a non-zero `count` to
/// `uc_emu_start` makes Unicorn install an internal per-instruction
/// hook that disables QEMU's translation-block chaining, which costs
/// roughly 5-10x throughput on tight guest loops (this is exactly why
/// the JIT microbenchmark — which calls `emu_start(.., 0, 0)` — runs
/// far faster than real games used to). The thunk code hooks already
/// stop emulation on every WinCE API call, so the host frame hook and
/// stop requests still get a turn on any normal game frame. The
/// watchdog is only a safety net for a pathological guest that loops
/// forever without ever calling an API; set
/// `POCKETHLE_SLICE_TIMEOUT_MS` to enable it.
fn slice_watchdog_us() -> u64 {
    static CACHED: OnceLock<u64> = OnceLock::new();
    *CACHED.get_or_init(|| {
        std::env::var("POCKETHLE_SLICE_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|ms| ms.saturating_mul(1000))
            .unwrap_or(0)
    })
}

impl UnicornCpu {
    fn run_once(
        &mut self,
        start_va: u32,
        scheduler_us: u64,
        watchdog_us: u64,
    ) -> Result<StopReason, CpuError> {
        #[cfg(test)]
        {
            self.backend_runs += 1;
        }
        *self.last_hook.borrow_mut() = None;
        *self.last_fault.borrow_mut() = None;
        self.last_access.set(None);
        *self.stop_requested.borrow_mut() = false;
        *self.inline_error.borrow_mut() = None;
        // IMPORTANT: run with `count = 0` (no instruction limit) so the
        // QEMU TCG keeps chaining translation blocks at full speed. A
        // non-zero `count` would silently install a per-instruction
        // counting hook and tank throughput ~5-10x. Slices are instead
        // ended by the IAT-thunk code hooks (which call `emu_stop` on
        // every emulated API call) and the reusable scheduler timer for
        // API-free loops. A separate diagnostic watchdog remains opt-in.
        if scheduler_us != 0 {
            if let Some(timer) = &self.scheduler_timer {
                timer.arm(scheduler_us);
            }
        }
        let r = self.uc.emu_start(
            start_va as u64,
            0,           // until = 0 → run until stopped
            watchdog_us, // remaining explicit diagnostic watchdog
            0,           // count = 0 → keep TB chaining (do NOT pass a limit)
        );
        if let Some(timer) = &self.scheduler_timer {
            timer.disarm();
        }
        if let Some(error) = self.inline_error.borrow_mut().take() {
            return Err(CpuError::Backend(error));
        }
        if let Some(addr) = *self.last_hook.borrow() {
            return Ok(StopReason::Hook(addr));
        }
        match r {
            // No hook fired: either an explicit stop was requested from
            // another thread/hook, or the watchdog timeout elapsed.
            // Both are benign slice boundaries — the caller refreshes
            // state and resumes from the current PC.
            Ok(()) => {
                if *self.stop_requested.borrow() {
                    Ok(StopReason::Requested)
                } else {
                    Ok(StopReason::InstructionLimit)
                }
            }
            Err(::unicorn_engine::unicorn_const::uc_error::INSN_INVALID) => {
                Err(CpuError::InvalidInstruction(self.read_reg(ArmReg::Pc)?))
            }
            Err(e) => {
                let fault = self.last_fault.borrow().clone();
                if let Some((kind, fallback_addr, guest)) = fault {
                    let access = self.last_access.get().or_else(|| {
                        (guest && self.guest_map.is_some())
                            .then(|| self.virtual_tlb_fault())
                            .flatten()
                    });
                    let addr = access.map_or(fallback_addr, |(address, _)| u64::from(address));
                    let details = format!(
                        "emu_start: {e:?} ({kind}) at guest address 0x{addr:08x}; pc=0x{:08x} lr=0x{:08x} sp=0x{:08x} r0=0x{:08x} r1=0x{:08x} r2=0x{:08x} r3=0x{:08x}",
                        self.read_reg(ArmReg::Pc).unwrap_or(0),
                        self.read_reg(ArmReg::Lr).unwrap_or(0),
                        self.read_reg(ArmReg::Sp).unwrap_or(0),
                        self.read_reg(ArmReg::R0).unwrap_or(0),
                        self.read_reg(ArmReg::R1).unwrap_or(0),
                        self.read_reg(ArmReg::R2).unwrap_or(0),
                        self.read_reg(ArmReg::R3).unwrap_or(0),
                    );
                    if let Some((address, access)) = access {
                        return Err(CpuError::GuestAccess {
                            address,
                            access,
                            details,
                        });
                    }
                    Err(CpuError::Backend(details))
                } else {
                    // An identity-mapped page can reject the fetch after the
                    // virtual TLB lookup, without a MEM_INVALID notification.
                    if e == ::unicorn_engine::unicorn_const::uc_error::FETCH_PROT
                        && self.arch == Arch::Arm
                    {
                        let address = self.read_reg(ArmReg::Pc)?;
                        return Err(CpuError::GuestAccess {
                            address,
                            access: crate::GuestAccess::Execute,
                            details: format!("emu_start: {e:?} at guest address 0x{address:08x}"),
                        });
                    }
                    Err(CpuError::Backend(format!("emu_start: {e:?}")))
                }
            }
        }
    }
}

impl UnicornCpu {
    fn virtual_tlb_fault(&self) -> Option<(u32, crate::GuestAccess)> {
        let mut address = 0u64;
        let mut operation = 0u32;
        // The bundled backend reports the unaligned address of the actual
        // access. External Unicorn builds may only provide our page diagnostic.
        let result = unsafe {
            ::unicorn_engine::uc_ctl(
                self.uc.get_handle(),
                ::unicorn_engine::ControlType(0x8800504b_u32 as _),
                &mut address as *mut u64,
                &mut operation as *mut u32,
            )
        };
        if result as u32 != 0 {
            return None;
        }
        let access = match operation {
            1 => crate::GuestAccess::Read,
            2 => crate::GuestAccess::Write,
            3 => crate::GuestAccess::Execute,
            _ => return None,
        };
        Some((u32::try_from(address).ok()?, access))
    }
}

impl Cpu for UnicornCpu {
    fn arch(&self) -> Arch {
        self.arch
    }

    fn install_inline_arithmetic64(
        &mut self,
        va: u32,
        operation: crate::arithmetic64::Arithmetic64,
    ) -> Result<bool, CpuError> {
        if self.arch != Arch::Arm {
            return Ok(false);
        }
        if let Some(installed) = self.inline_arithmetic.get(&va) {
            installed.set(operation);
            return Ok(true);
        }
        let operation = Rc::new(Cell::new(operation));
        let selected = operation.clone();
        let calls = self.pacer.as_ref().map(|p| p.transcendental_calls.clone());
        let error = self.inline_error.clone();
        let stop = self.stop_requested.clone();
        let callback = move |uc: &mut Unicorn<'_, ()>, address: u64, _size: u32| {
            // Only a register-only runtime helper is served here. No kernel,
            // memory access, guest callback, nested emulation or timer reset.
            if let Err(failure) = serve_inline_arithmetic64(uc, address as u32, selected.get()) {
                *error.borrow_mut() =
                    Some(format!("inline arithmetic at 0x{address:08x}: {failure:?}"));
                *stop.borrow_mut() = true;
                let _ = uc.emu_stop();
            } else if let Some(count) = &calls {
                use crate::arithmetic64::Arithmetic64::{DoubleCosine, DoubleSine};
                if matches!(selected.get(), DoubleSine | DoubleCosine) {
                    count.set(count.get() + 1);
                }
            }
        };
        let id = self
            .uc
            .add_code_hook(va as u64, va as u64, callback)
            .map_err(|e| CpuError::Backend(format!("arithmetic code hook: {e:?}")))?;
        self.code_hooks.push((va, va, id, HookKind::Arithmetic));
        self.inline_arithmetic.insert(va, operation);
        Ok(true)
    }

    fn supports_image_paging(&self) -> bool {
        self.arch == Arch::Arm
    }

    fn map_image_region(
        &mut self,
        va: u32,
        size: u32,
        prot: Prot,
        bytes: &[u8],
        budget: std::sync::Arc<dyn crate::image_pages::ImagePageBudget>,
    ) -> Result<bool, CpuError> {
        if self.arch != Arch::Arm {
            self.map_region(va, size, prot)?;
            self.write_mem(va, bytes)?;
            return Ok(false);
        }
        let end = u64::from(va) + u64::from(size);
        let regions = self
            .uc
            .mem_regions()
            .map_err(|e| CpuError::Backend(format!("mem_regions: {e:?}")))?;
        if regions
            .iter()
            .any(|region| region.begin < end && region.end >= u64::from(va))
        {
            return Err(CpuError::BadMemory { va, size });
        }
        self.images
            .borrow_mut()
            .reserve(va, size, prot, bytes, budget)?;
        if let Some(map) = &self.guest_map {
            map.borrow_mut()
                .insert(va as u64, size as u64, prot.contains(Prot::EXEC));
        }
        let _ = self.uc.ctl_flush_tlb();
        Ok(true)
    }

    fn map_mmio_region(
        &mut self,
        va: u32,
        size: u32,
        device: Box<dyn crate::MmioDevice>,
    ) -> Result<(), CpuError> {
        let end = va
            .checked_add(size)
            .filter(|_| va % 4096 == 0 && size != 0 && size % 4096 == 0)
            .ok_or(CpuError::BadMemory { va, size })?;
        if self.images.borrow().pages.range(va..end).next().is_some() {
            return Err(CpuError::BadMemory { va, size });
        }
        let device = Rc::new(RefCell::new(device));
        let input = Rc::clone(&device);
        self.uc
            .mmio_map(
                u64::from(va),
                u64::from(size),
                Some(move |_: &mut Unicorn<'_, ()>, offset, width| {
                    input.borrow_mut().read(offset as u32, width)
                }),
                Some(move |_: &mut Unicorn<'_, ()>, offset, width, value| {
                    device.borrow_mut().write(offset as u32, width, value)
                }),
            )
            .map_err(|error| CpuError::Backend(format!("mmio_map: {error:?}")))?;
        if let Some(map) = &self.guest_map {
            let mut map = map.borrow_mut();
            map.insert(u64::from(va), u64::from(size), false);
            map.protected
                .push((u64::from(va), u64::from(end), Prot::READ | Prot::WRITE));
        }
        let _ = self.uc.ctl_flush_tlb();
        Ok(())
    }

    fn map_region(&mut self, va: u32, size: u32, prot: Prot) -> Result<(), CpuError> {
        if self
            .images
            .borrow()
            .pages
            .range(va..va.saturating_add(size))
            .next()
            .is_some()
        {
            return Err(CpuError::BadMemory { va, size });
        }
        self.uc
            .mem_map(va as u64, size as u64, map_prot(prot))
            .map_err(|e| CpuError::Backend(format!("mem_map: {e:?}")))?;
        if let Some(map) = &self.guest_map {
            let mut map = map.borrow_mut();
            map.insert(va as u64, size as u64, prot.contains(Prot::EXEC));
            if self.arch == Arch::Mips {
                // Preserve the MIPS loader's explicit page permissions.
                map.protected
                    .push((u64::from(va), u64::from(va) + u64::from(size), prot));
            }
            // Pages inside the new region may already have a
            // "fault" verdict cached from a probe, so drop the TLB.
            // Mappings are created at load time and by VirtualAlloc,
            // never on a hot path.
            let _ = self.uc.ctl_flush_tlb();
        }
        Ok(())
    }

    unsafe fn map_shared_region(
        &mut self,
        va: u32,
        size: u32,
        prot: Prot,
        region: std::sync::Arc<crate::shared_memory::SharedRegion>,
        offset: u32,
    ) -> Result<(), CpuError> {
        region.validate(va, size, offset, prot)?;
        if self
            .images
            .borrow()
            .pages
            .range(va..va + size)
            .next()
            .is_some()
        {
            return Err(CpuError::BadMemory { va, size });
        }
        // SAFETY: region.validate checked page alignment and host bounds;
        // shared_regions retains the backing until after mem_unmap/uc_close.
        unsafe {
            self.uc
                .mem_map_ptr(
                    va as u64,
                    size as u64,
                    map_prot(prot),
                    region.memory.pointer(offset).cast(),
                )
                .map_err(|e| CpuError::Backend(format!("mem_map_ptr: {e:?}")))?;
        }
        if let Some(map) = &self.guest_map {
            let mut map = map.borrow_mut();
            map.insert(va as u64, size as u64, prot.contains(Prot::EXEC));
            map.protected.push((va as u64, (va + size) as u64, prot));
        }
        self.shared_regions.insert(va, (size, region));
        let _ = self.uc.ctl_flush_tlb();
        Ok(())
    }
    fn unmap_region(&mut self, va: u32, size: u32) -> Result<(), CpuError> {
        self.invalidate_guest_access_regions();
        let end = u64::from(va) + u64::from(size);
        let pending_regions = self.deferred_memory.borrow().overlapping(va, size);
        for r in pending_regions {
            if u64::from(r.base) < u64::from(va) || u64::from(r.base) + u64::from(r.size) > end {
                materialize_deferred(&mut self.uc, &self.deferred_memory, r.base, r.size)?;
            }
        }
        let end_va = va
            .checked_add(size)
            .ok_or(CpuError::BadMemory { va, size })?;
        if self.shared_regions.iter().any(|(&base, (len, _))| {
            base < end_va && base + *len > va && (base != va || *len != size)
        }) {
            return Err(CpuError::BadMemory { va, size });
        }
        let lazy = self
            .images
            .borrow()
            .pages
            .range(va..end_va)
            .next()
            .is_some();
        if lazy {
            if va % 4096 != 0
                || size % 4096 != 0
                || (va..end_va)
                    .step_by(4096)
                    .any(|page| !self.images.borrow().pages.contains_key(&page))
            {
                return Err(CpuError::BadMemory { va, size });
            }
            for page in (va..end_va).step_by(4096) {
                let image = self.images.borrow_mut().pages.remove(&page).unwrap();
                if image.resident {
                    if let Err(error) = self.uc.mem_unmap(page as u64, 4096) {
                        self.images.borrow_mut().pages.insert(page, image);
                        return Err(CpuError::Backend(format!("mem_unmap image: {error:?}")));
                    }
                }
                // Drop refunds a committed page; cold backing has no RAM charge.
            }
        } else {
            self.uc
                .mem_unmap(va as u64, size as u64)
                .map_err(|e| CpuError::Backend(format!("mem_unmap: {e:?}")))?;
        }
        self.deferred_memory.borrow_mut().discard(va, size)?;
        self.shared_regions.remove(&va);
        if let Some(map) = &self.guest_map {
            map.borrow_mut().remove(va as u64, size as u64);
        }
        let end = u64::from(va) + u64::from(size);
        self.inline_arithmetic
            .retain(|address, _| *address < va || u64::from(*address) >= end);
        let mut index = 0;
        while index < self.code_hooks.len() {
            let (lo, hi, id, _) = self.code_hooks[index];
            if lo >= va && u64::from(hi) < end {
                self.uc
                    .remove_hook(id)
                    .map_err(|e| CpuError::Backend(format!("remove_hook: {e:?}")))?;
                self.code_hooks.remove(index);
            } else {
                index += 1;
            }
        }
        let _ = self.uc.ctl_remove_cache(u64::from(va), end - 1);
        let _ = self.uc.ctl_flush_tlb();
        Ok(())
    }
    fn flush_instruction_cache(&mut self, range: Option<(u32, u32)>) -> Result<(), CpuError> {
        let result = match range {
            Some((base, size)) if size != 0 => {
                let end = u64::from(base) + u64::from(size);
                self.uc.ctl_remove_cache(u64::from(base), end)
            }
            Some(_) => return Ok(()),
            None => self.uc.ctl_flush_tb(),
        };
        result.map_err(|error| CpuError::Backend(format!("flush instruction cache: {error:?}")))
    }

    fn protect_region(&mut self, va: u32, size: u32, prot: Prot) -> Result<(), CpuError> {
        self.invalidate_guest_access_regions();
        if prot.contains(Prot::WRITE)
            && self.shared_regions.iter().any(|(&base, (len, region))| {
                u64::from(base) < u64::from(va) + u64::from(size)
                    && base + *len > va
                    && !region.memory.writable()
            })
        {
            return Err(CpuError::BadMemory { va, size });
        }

        materialize_images(&mut self.uc, &self.images, va, size)?;
        self.uc
            .mem_protect(va as u64, size as u64, map_prot(prot))
            .map_err(|error| CpuError::Backend(format!("mem_protect: {error:?}")))?;
        if let Some(map) = &self.guest_map {
            map.borrow_mut()
                .protected
                .push((va as u64, va as u64 + size as u64, prot));
        }
        let _ = self.uc.ctl_flush_tlb();
        Ok(())
    }

    fn check_guest_access(&self, va: u32, len: u32, required: Prot) -> Result<(), CpuError> {
        let pages = crate::image_pages::ImagePages::range(va, len)?;
        if len == 0 {
            return Ok(());
        }
        let last = u64::from(va) + u64::from(len) - 1;
        // Bindgen's C enum underlying type differs between Windows and Unix.
        let permissions = map_prot(required).0 as u32;
        let denied = CpuError::BadMemory { va, size: len };
        for region in self.guest_access_regions.iter().filter_map(Cell::get) {
            if region.begin <= u64::from(va) && last <= region.end {
                return if region.permissions & permissions == permissions {
                    Ok(())
                } else {
                    Err(denied)
                };
            }
        }
        let regions = self
            .uc
            .mem_regions()
            .map_err(|e| CpuError::Backend(format!("mem_regions: {e:?}")))?;
        let images = self.images.borrow();
        for page in pages {
            let allowed = if let Some(r) = regions
                .iter()
                .find(|r| r.begin <= u64::from(page) && r.end >= u64::from(page))
            {
                let prot = r.perms as u32;
                if r.begin <= u64::from(va) && last <= r.end {
                    let index = self.next_guest_access_region.get();
                    self.guest_access_regions[index].set(Some(GuestAccessRegion {
                        begin: r.begin,
                        end: r.end,
                        permissions: prot,
                    }));
                    self.next_guest_access_region
                        .set((index + 1) % self.guest_access_regions.len());
                    // This mapping covers the entire request, including the last byte.
                    return if prot & permissions == permissions {
                        Ok(())
                    } else {
                        Err(denied)
                    };
                }
                prot & permissions == permissions
            } else {
                images
                    .pages
                    .get(&page)
                    .is_some_and(|p| !p.resident && p.prot.contains(required))
            };
            if !allowed {
                return Err(denied);
            }
        }
        Ok(())
    }
    fn supports_deferred_memory(&self) -> bool {
        self.arch == Arch::Arm && self.guest_map.is_some()
    }
    fn defer_memory(
        &mut self,
        va: u32,
        size: u32,
        source: std::sync::Arc<dyn crate::DeferredMemorySource>,
    ) -> Result<bool, CpuError> {
        if !self.supports_deferred_memory() {
            return Ok(false);
        }
        self.deferred_memory.borrow().validate(va, size)?;
        if self
            .check_guest_access(va, size, Prot::READ | Prot::WRITE)
            .is_err()
        {
            return Ok(false);
        }
        let end = u64::from(va) + u64::from(size);
        let regions = self
            .uc
            .mem_regions()
            .map_err(|e| CpuError::Backend(format!("deferred regions: {e:?}")))?;
        let mapped = regions.iter().any(|r| {
            r.begin <= u64::from(va)
                && r.end + 1 >= end
                && (r.perms as u32) & (UcProt::READ | UcProt::WRITE).0 as u32
                    == (UcProt::READ | UcProt::WRITE).0 as u32
                && (r.perms as u32) & UcProt::EXEC.0 as u32 == 0
        });
        if !mapped
            || self.shared_regions.iter().any(|(&base, (len, _))| {
                u64::from(base) < end && u64::from(base) + u64::from(*len) > u64::from(va)
            })
        {
            return Ok(false);
        }
        // Flush before publication: failure cannot leave new pending bytes
        // behind a previously cached physical pointer.
        self.uc
            .ctl_flush_tlb()
            .map_err(|e| CpuError::Backend(format!("deferred TLB flush: {e:?}")))?;
        self.deferred_memory.borrow_mut().insert(va, size, source);
        Ok(true)
    }
    fn deferred_memory_range(&self, va: u32) -> Option<(u32, u32)> {
        self.deferred_memory.borrow().range(va)
    }
    fn deferred_memory_pending(&self, va: u32) -> bool {
        self.deferred_memory.borrow().pending(va)
    }
    fn discard_deferred_memory(&mut self, va: u32, size: u32) -> Result<(), CpuError> {
        self.deferred_memory.borrow_mut().discard(va, size)
    }

    fn prepare_guest_write(&mut self, va: u32, len: u32) -> Result<(), CpuError> {
        self.check_guest_access(va, len, Prot::WRITE)?;
        self.prepare_host_write(va, len)
    }

    fn write_mem(&mut self, va: u32, data: &[u8]) -> Result<(), CpuError> {
        let size =
            u32::try_from(data.len()).map_err(|_| CpuError::BadMemory { va, size: u32::MAX })?;
        self.prepare_host_write(va, size)?;
        self.uc
            .mem_write(va as u64, data)
            .map_err(|e| CpuError::Backend(format!("mem_write: {e:?}")))
    }

    fn fill_mem(
        &mut self,
        va: u32,
        value: u8,
        size: u32,
        scratch: &mut Vec<u8>,
    ) -> Result<(), CpuError> {
        const BLOCK: u32 = 128 * 1024;
        if size < 2 * BLOCK {
            return self.write_mem(va, crate::fill_buffer(scratch, value, size as usize));
        }
        // Prepare the entire range before the first write. Splitting a write
        // must not change a deferred page fault or partially fill a mapped
        // prefix when the end is missing. Host writes ignore guest permissions.
        self.prepare_host_write(va, size)?;
        self.check_guest_access(va, size, Prot::empty())?;
        let block = crate::fill_buffer(scratch, value, BLOCK as usize);
        for offset in (0..size).step_by(BLOCK as usize) {
            let count = (size - offset).min(BLOCK) as usize;
            self.uc
                .mem_write(u64::from(va) + u64::from(offset), &block[..count])
                .map_err(|e| CpuError::Backend(format!("mem_write: {e:?}")))?;
        }
        Ok(())
    }

    fn read_mem(&mut self, va: u32, len: u32) -> Result<Vec<u8>, CpuError> {
        // Avoid allocating a guest-sized buffer for an unmapped bulk read.
        if len >= 256 * 1024 {
            self.check_guest_access(va, len, Prot::empty())?;
        }
        materialize_images(&mut self.uc, &self.images, va, len)?;
        materialize_deferred(&mut self.uc, &self.deferred_memory, va, len)?;
        let mut out = vec![0u8; len as usize];
        self.uc
            .mem_read(va as u64, &mut out)
            .map_err(|e| CpuError::Backend(format!("mem_read: {e:?}")))?;
        Ok(out)
    }

    fn read_mem_into(&mut self, va: u32, dst: &mut [u8]) -> Result<(), CpuError> {
        materialize_images(&mut self.uc, &self.images, va, dst.len() as u32)?;
        materialize_deferred(&mut self.uc, &self.deferred_memory, va, dst.len() as u32)?;
        // Bypass the default `read_mem` -> Vec allocation: feed
        // unicorn's `mem_read` the caller's buffer directly. Used by
        // the per-frame GAPI flush (~150 KiB).
        self.uc
            .mem_read(va as u64, dst)
            .map_err(|e| CpuError::Backend(format!("mem_read: {e:?}")))
    }

    fn read_reg(&mut self, reg: ArmReg) -> Result<u32, CpuError> {
        if self.arch == Arch::Mips && reg == ArmReg::Cpsr {
            return Ok(self.mips_status);
        }
        let value = match self.arch {
            Arch::Arm => self.uc.reg_read(map_arm_reg(reg)),
            Arch::Mips => self.uc.reg_read(map_mips_reg(reg)),
        };
        value
            .map(|v| v as u32)
            .map_err(|e| CpuError::Backend(format!("reg_read: {e:?}")))
    }

    fn read_args6(&mut self) -> Result<[u32; 6], CpuError> {
        let mut ids = [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3, ArmReg::Sp].map(|reg| {
            match self.arch {
                Arch::Arm => map_arm_reg(reg) as i32,
                Arch::Mips => map_mips_reg(reg) as i32,
            }
        });
        let mut values = [0u32; 5];
        let mut pointers = values.each_mut().map(|value| (value as *mut u32).cast());
        // SAFETY: both supported backends expose 32-bit argument registers
        // and SP. Each output has its own live, correctly sized stack slot;
        // Unicorn consumes these pointers synchronously and retains none.
        // Its allocating Rust batch wrapper is intentionally avoided here.
        let status = unsafe {
            ::unicorn_engine::uc_reg_read_batch(
                self.uc.get_handle(),
                ids.as_mut_ptr(),
                pointers.as_mut_ptr(),
                5,
            )
        };
        if status != ::unicorn_engine::unicorn_const::uc_error::OK {
            return Err(CpuError::Backend(format!("call register read: {status:?}")));
        }
        let sp = values[4];
        let base = sp
            .checked_add(self.stack_arg_offset())
            .ok_or(CpuError::BadMemory { va: sp, size: 8 })?;
        let mut bytes = [0; 8];
        self.read_mem_into(base, &mut bytes)?;
        Ok([
            values[0],
            values[1],
            values[2],
            values[3],
            u32::from_le_bytes(bytes[..4].try_into().unwrap()),
            u32::from_le_bytes(bytes[4..].try_into().unwrap()),
        ])
    }

    fn read_fpscr(&mut self) -> Result<u32, CpuError> {
        if self.arch != Arch::Arm {
            return Ok(0);
        }
        self.uc
            .reg_read(RegisterARM::FPSCR)
            .map(|v| v as u32)
            .map_err(|e| CpuError::Backend(format!("FPSCR read: {e:?}")))
    }
    fn read_nonvolatile_vfp(&mut self) -> Result<[u64; 8], CpuError> {
        let mut values = [0; 8];
        if self.arch == Arch::Arm {
            for (index, value) in values.iter_mut().enumerate() {
                *value = self
                    .uc
                    .reg_read(RegisterARM::D8 as i32 + index as i32)
                    .map_err(|e| CpuError::Backend(format!("VFP context read: {e:?}")))?;
            }
        }
        Ok(values)
    }
    fn write_nonvolatile_vfp(&mut self, values: &[u64; 8]) -> Result<(), CpuError> {
        if self.arch == Arch::Arm {
            for (index, value) in values.iter().enumerate() {
                self.uc
                    .reg_write(RegisterARM::D8 as i32 + index as i32, *value)
                    .map_err(|e| CpuError::Backend(format!("VFP context write: {e:?}")))?;
            }
        }
        Ok(())
    }
    fn write_fpscr(&mut self, value: u32) -> Result<(), CpuError> {
        if self.arch != Arch::Arm {
            return Ok(());
        }
        self.uc
            .reg_write(RegisterARM::FPSCR, u64::from(value))
            .map_err(|e| CpuError::Backend(format!("FPSCR write: {e:?}")))
    }

    fn write_reg(&mut self, reg: ArmReg, value: u32) -> Result<(), CpuError> {
        if self.arch == Arch::Mips && reg == ArmReg::Cpsr {
            self.mips_status = value;
            return Ok(());
        }
        let result = match self.arch {
            Arch::Arm => self.uc.reg_write(map_arm_reg(reg), value as u64),
            Arch::Mips => self.uc.reg_write(map_mips_reg(reg), value as u64),
        };
        result.map_err(|e| CpuError::Backend(format!("reg_write: {e:?}")))
    }

    fn read_return(&mut self) -> Result<u32, CpuError> {
        if self.arch == Arch::Mips {
            return self
                .uc
                .reg_read(RegisterMIPS::V0)
                .map(|v| v as u32)
                .map_err(|e| CpuError::Backend(format!("reg_read: {e:?}")));
        }
        self.read_reg(ArmReg::R0)
    }

    fn write_return(&mut self, value: u32) -> Result<(), CpuError> {
        if self.arch == Arch::Mips {
            return self
                .uc
                .reg_write(RegisterMIPS::V0, value as u64)
                .map_err(|e| CpuError::Backend(format!("reg_write: {e:?}")));
        }
        self.write_reg(ArmReg::R0, value)
    }

    fn write_return_pair(&mut self, first: u32, second: u32) -> Result<(), CpuError> {
        if self.arch == Arch::Mips {
            self.uc
                .reg_write(RegisterMIPS::V0, first as u64)
                .map_err(|e| CpuError::Backend(format!("reg_write: {e:?}")))?;
            return self
                .uc
                .reg_write(RegisterMIPS::V1, second as u64)
                .map_err(|e| CpuError::Backend(format!("reg_write: {e:?}")));
        }
        self.write_return(first)?;
        self.write_reg(ArmReg::R1, second)
    }

    fn add_code_hook(&mut self, va: u32) -> Result<(), CpuError> {
        self.add_code_hook_range(va, va)
    }

    fn add_register_trace(&mut self, va: u32, label: &'static str) -> Result<(), CpuError> {
        if self.arch != Arch::Arm {
            return Err(CpuError::Unsupported("ARM register trace"));
        }
        let cb = move |uc: &mut Unicorn<'_, ()>, addr: u64, _size: u32| {
            let r0 = uc.reg_read(RegisterARM::R0).unwrap_or(0);
            let r1 = uc.reg_read(RegisterARM::R1).unwrap_or(0);
            let r2 = uc.reg_read(RegisterARM::R2).unwrap_or(0);
            let r3 = uc.reg_read(RegisterARM::R3).unwrap_or(0);
            let r4 = uc.reg_read(RegisterARM::R4).unwrap_or(0);
            let r6 = uc.reg_read(RegisterARM::R6).unwrap_or(0);
            // Warning level keeps an explicitly installed diagnostic visible
            // with the Android launcher's default log verbosity.
            log::warn!("ARM trace {label} pc=0x{addr:08x} r0=0x{r0:08x} r1=0x{r1:08x} r2=0x{r2:08x} r3=0x{r3:08x} r4=0x{r4:08x} r6=0x{r6:08x}");
        };
        let id = self
            .uc
            .add_code_hook(va as u64, va as u64, cb)
            .map_err(|e| CpuError::Backend(format!("register trace: {e:?}")))?;
        self.code_hooks.push((va, va, id, HookKind::Trace));
        Ok(())
    }

    fn add_instruction_hook(&mut self, va: u32) -> Result<(), CpuError> {
        self.add_code_hook(va)
    }

    fn add_code_hook_range(&mut self, lo: u32, hi: u32) -> Result<(), CpuError> {
        let last = self.last_hook.clone();
        let stop = self.stop_requested.clone();
        // Report the address that actually trapped, not the range's
        // bounds: with one hook covering a whole run of thunk slots
        // the run loop identifies the import by the trapping PC.
        let cb = move |uc: &mut Unicorn<'_, ()>, addr: u64, _size: u32| {
            *last.borrow_mut() = Some(addr as u32);
            *stop.borrow_mut() = true;
            let _ = uc.emu_stop();
        };
        let id = self
            .uc
            .add_code_hook(lo as u64, hi as u64, cb)
            .map_err(|e| CpuError::Backend(format!("add_code_hook: {e:?}")))?;
        self.code_hooks.push((lo, hi, id, HookKind::Dispatch));
        Ok(())
    }

    fn execution_delay(&mut self) -> Result<std::time::Duration, CpuError> {
        match &mut self.pacer {
            Some(pacer) => pacer.delay(&self.uc),
            None => Ok(std::time::Duration::ZERO),
        }
    }

    fn account_transcendental(&mut self) {
        if let Some(pacer) = &self.pacer {
            let count = &pacer.transcendental_calls;
            count.set(count.get() + 1);
        }
    }

    fn account_transfer(&mut self, kind: crate::MemoryTransfer, bytes: u32) {
        if let Some(pacer) = &mut self.pacer {
            pacer.transfer(kind, bytes);
        }
    }

    fn set_slice_timeout_us(&mut self, timeout_us: u64) -> Result<(), CpuError> {
        // Limit bursts between observations, including API-free guest loops.
        let timeout_us = if self.pacer.is_some() {
            timeout_us.min(1000)
        } else {
            timeout_us
        };
        if timeout_us == self.scheduler_timeout_us {
            return Ok(());
        }
        if let Some(pacer) = &self.pacer {
            pacing::set_budget(
                &mut self.uc,
                if timeout_us == 0 {
                    0
                } else {
                    pacer.slice_budget()
                },
            )?;
        }
        if timeout_us != 0 && self.scheduler_timer.is_none() {
            self.scheduler_timer = Some(
                slice_timer::SliceTimer::new(self.uc.get_handle() as usize)
                    .map_err(|e| CpuError::Backend(format!("CPU slice timer: {e}")))?,
            );
        }
        self.scheduler_timeout_us = timeout_us;
        if let Some(timer) = &self.scheduler_timer {
            timer.set_enabled(timeout_us != 0);
        }
        Ok(())
    }

    fn run_until_hook(
        &mut self,
        start_va: u32,
        _max_instructions: u64,
    ) -> Result<StopReason, CpuError> {
        // Helper callbacks redirect to their padded BX LR without stopping the
        // engine. One backend run retains one scheduler/watchdog deadline.
        self.run_once(start_va, self.scheduler_timeout_us, slice_watchdog_us())
    }

    fn request_stop(&mut self) {
        *self.stop_requested.borrow_mut() = true;
        let _ = self.uc.emu_stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_read_rejects_unmapped_tail_before_allocating() {
        let mut cpu = UnicornCpu::new().unwrap();
        cpu.map_region(0x10000, 0x1000, Prot::READ).unwrap();
        assert!(matches!(
            cpu.read_mem(0x10000, 0x40000),
            Err(CpuError::BadMemory {
                va: 0x10000,
                size: 0x40000
            })
        ));
    }

    #[test]
    fn large_fill_preserves_neighbors_and_checks_the_entire_range() {
        let mut cpu = UnicornCpu::new().unwrap();
        let base = 0x10000;
        let size = 0x60000;
        let mut scratch = vec![0x11; 8];
        cpu.map_region(base, size, Prot::READ).unwrap();
        cpu.fill_mem(base + 1, 0xab, size - 2, &mut scratch)
            .unwrap();
        assert!(scratch.len() < size as usize);
        let before = cpu.read_mem(base, size).unwrap();
        assert_eq!(before[0], 0);
        assert_eq!(before[before.len() - 1], 0);
        assert!(before[1..before.len() - 1].iter().all(|&b| b == 0xab));
        assert!(cpu.fill_mem(base, 0, size + 1, &mut scratch).is_err());
        assert_eq!(cpu.read_mem(base, size).unwrap(), before);
        assert!(cpu.fill_mem(u32::MAX - 1, 0, size, &mut scratch).is_err());
    }

    #[test]
    fn six_call_arguments_preserve_arm_and_mips_abi_across_stack_pages() {
        for arch in [Arch::Arm, Arch::Mips] {
            let mut cpu = UnicornCpu::new_for_arch(arch).unwrap();
            cpu.map_region(0x4000, 0x2000, Prot::READ | Prot::WRITE)
                .unwrap();
            let expected: [u32; 6] = [
                0x89abcdef, 0x76543210, 0x80000000, 0xffffffff, 0x10203040, 0xfedcba98,
            ];
            for (index, &value) in expected[..4].iter().enumerate() {
                cpu.write_arg(index as u8, value).unwrap();
            }
            let sp = 0x4ffc - cpu.stack_arg_offset();
            cpu.write_reg(ArmReg::Sp, sp).unwrap();
            cpu.write_mem(
                0x4ffc,
                &expected[4..]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            assert_eq!(cpu.read_args6().unwrap(), expected, "{arch:?}");
            assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), sp);
            for (index, &value) in expected[..4].iter().enumerate() {
                assert_eq!(cpu.read_arg(index as u8).unwrap(), value);
            }
            // A later call must see new registers and stack data.
            cpu.write_arg(0, 7).unwrap();
            cpu.write_mem(0x5000, &9u32.to_le_bytes()).unwrap();
            let fresh = cpu.read_args6().unwrap();
            assert_eq!((fresh[0], fresh[5]), (7, 9));
            cpu.unmap_region(0x5000, 0x1000).unwrap();
            assert!(
                cpu.read_args6().is_err(),
                "missing sixth argument: {arch:?}"
            );
            cpu.write_reg(ArmReg::Sp, u32::MAX - 3).unwrap();
            assert!(cpu.read_args6().is_err(), "stack overflow: {arch:?}");
        }
    }

    #[test]
    fn six_call_arguments_do_not_read_past_the_required_stack_words() {
        let mut cpu = UnicornCpu::new().unwrap();
        cpu.map_region(0x4000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::Sp, 0x4ff8).unwrap();
        cpu.write_mem(0x4ff8, &[5, 0, 0, 0, 6, 0, 0, 0]).unwrap();
        assert_eq!(&cpu.read_args6().unwrap()[4..], &[5, 6]);
        assert!(cpu.read_u8(0x5000).is_err());
    }

    #[test]
    fn timed_inline_divisions_resume_without_skipping_hooks_or_repeating_results() {
        use crate::arithmetic64::Arithmetic64;
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.map_region(0x3000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        // Sum 1024 distinct 64-bit quotients entirely in guest registers.
        // Every helper redirects PC and may race the reusable slice timer.
        let mut words = [
            0xe92d4070u32, // push {r4,r5,r6,lr}
            0xe3a04000,
            0xe3a05000,
            0xe3a06b01, // sum=0, count=1024
            0xe1a00006,
            0xe3e01000, // n = 0xffffffff00000000 | count
            0xe3a02011,
            0xe3a03000, // divisor=17
            0,          // bl 0x1200
            0xe0944000,
            0xe0a55001, // sum += r0:r1
            0xe2566001, // subs r6,r6,#1
            0x1afffff6, // bne 0x1010
            0xe1a00004,
            0xe1a01005,
            0xe8bd4070,
            0xe12fff1e,
        ];
        words[8] = 0xeb000000 | ((0x1200u32 - (0x1020 + 8)) >> 2);
        let code: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        cpu.write_mem(0x1000, &code).unwrap();
        cpu.write_mem(0x1200, &0xe12fff1eu32.to_le_bytes().repeat(2))
            .unwrap();
        cpu.install_inline_arithmetic64(0x1200, Arithmetic64::UnsignedDivide)
            .unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        cpu.set_slice_timeout_us(1).unwrap();
        let expected = (1..=1024u64).fold(0u64, |sum, n| {
            sum.wrapping_add((0xffffffff00000000 | n) / 17)
        });
        for _ in 0..256 {
            cpu.write_reg(ArmReg::Sp, 0x3ff0).unwrap();
            cpu.write_reg(ArmReg::Lr, 0x1100).unwrap();
            let mut pc = 0x1000;
            let mut finished = false;
            for _ in 0..10000 {
                match cpu.run_until_hook(pc, 0).unwrap() {
                    StopReason::Hook(0x1100) => {
                        finished = true;
                        break;
                    }
                    StopReason::InstructionLimit => pc = cpu.read_reg(ArmReg::Pc).unwrap(),
                    reason => panic!("unexpected division stop: {reason:?}"),
                }
            }
            assert!(finished, "timed divisions did not reach their return hook");
            let actual = u64::from(cpu.read_reg(ArmReg::R0).unwrap())
                | (u64::from(cpu.read_reg(ArmReg::R1).unwrap()) << 32);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn mips_delay_slot_store_preserves_the_following_call() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Mips).unwrap();
        cpu.map_region(0x1000, 0x2000, Prot::ALL).unwrap();
        // A store in a branch delay slot refills a previously untouched page.
        // The next instruction is a call, which must not inherit delay-slot state.
        let words = [
            0x24012000u32, // addiu at,zero,0x2000
            0x10400009,    // beq v0,zero,0x102c (not taken)
            0xac220000,    // sw v0,0(at), in the delay slot
            0x0c000440,    // jal 0x1100
            0x00000000,    // nop
        ];
        let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        cpu.write_mem(0x1000, &bytes).unwrap();
        cpu.write_mem(0x1100, &0x0000000du32.to_le_bytes()).unwrap();
        cpu.write_return(0x40000001).unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 0).unwrap(),
            StopReason::Hook(0x1100)
        );
        assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x1014);
        assert_eq!(cpu.read_return().unwrap(), 0x40000001);
        assert_eq!(
            cpu.read_mem(0x2000, 4).unwrap(),
            0x40000001u32.to_le_bytes()
        );
    }

    #[test]
    fn mips_virtual_tlb_preserves_delay_slot_loads_and_faults() {
        if std::env::var_os("POCKETHLE_CPU_TLB").is_some() {
            return;
        }
        for (branch, condition, target, mapped) in [
            (0x1080_0002u32, 0, 0x100c, true), // beq taken
            (0x1080_0002, 1, 0x1008, true),    // beq not taken
            (0x5080_0002, 1, 0x1008, false),   // beql not taken: annul the slot
            (0x1080_0002, 0, 0, false),        // taken branch with a real fault
        ] {
            let mut cpu = UnicornCpu::new_for_arch(Arch::Mips).unwrap();
            assert!(cpu.guest_map.is_some());
            cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::EXEC)
                .unwrap();
            // Branch; lw v0,0(a1) in the slot; break on both paths.
            let code: Vec<_> = [branch, 0x8ca2_0000, 0x0000_000d, 0x0000_000d]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            cpu.write_mem(0x1000, &code).unwrap();
            cpu.add_code_hook(0x1008).unwrap();
            cpu.add_code_hook(0x100c).unwrap();
            cpu.write_reg(ArmReg::R0, condition).unwrap();
            cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
            cpu.write_return(0xdead_beef).unwrap();
            if mapped {
                cpu.map_region(0x2000, 0x1000, Prot::READ).unwrap();
                cpu.write_mem(0x2000, &0x1234_5678u32.to_le_bytes())
                    .unwrap();
            }
            let result = cpu.run_until_hook(0x1000, 0);
            if target == 0 {
                let error = result.unwrap_err();
                assert!(error.to_string().contains("0x00002000"), "{error}");
            } else {
                assert_eq!(result.unwrap(), StopReason::Hook(target));
            }
            assert_eq!(
                cpu.read_return().unwrap(),
                if mapped { 0x1234_5678 } else { 0xdead_beef }
            );
        }
    }

    #[test]
    fn arm_win_ce_page_size_supports_fragmented_image_memory() {
        let mut cpu = UnicornCpu::new().unwrap();
        assert_eq!(cpu.uc.ctl_get_page_size().unwrap(), 4096);
        let first = 0x1000_0000;
        // Keep holes between mappings so every page consumes an IOTLB section.
        for index in 0..1100 {
            cpu.map_region(first + index * 8192, 4096, Prot::READ | Prot::WRITE)
                .unwrap();
        }
        let last = first + 1099 * 8192;
        cpu.write_mem(last, &0x1234_5678u32.to_le_bytes()).unwrap();
        assert_eq!(cpu.read_u32_le(last).unwrap(), 0x1234_5678);
        assert!(cpu.read_u32_le(last - 4096).is_err());
    }

    #[test]
    fn mips_tlb_preserves_kernel_segment_aliases() {
        for address in [0x8000_2000, 0xa000_2000] {
            let mut cpu = UnicornCpu::new_for_arch(Arch::Mips).unwrap();
            cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::EXEC)
                .unwrap();
            cpu.map_region(0x2000, 0x1000, Prot::READ | Prot::WRITE)
                .unwrap();
            // lw v0,0(a0); break; sw a1,0(a0); break.
            let code = [0x8c82_0000u32, 0x0000_000d, 0xac85_0000, 0x0000_000d];
            let bytes: Vec<_> = code.into_iter().flat_map(u32::to_le_bytes).collect();
            cpu.write_mem(0x1000, &bytes).unwrap();
            cpu.write_mem(0x2000, &0x1234_5678u32.to_le_bytes())
                .unwrap();
            cpu.add_code_hook(0x1004).unwrap();
            cpu.add_code_hook(0x100c).unwrap();
            cpu.write_reg(ArmReg::R0, address).unwrap();
            cpu.write_reg(ArmReg::R1, 0x8765_4321).unwrap();
            assert_eq!(
                cpu.run_until_hook(0x1000, 0).unwrap(),
                StopReason::Hook(0x1004)
            );
            assert_eq!(cpu.read_return().unwrap(), 0x1234_5678);
            assert_eq!(
                cpu.run_until_hook(0x1008, 0).unwrap(),
                StopReason::Hook(0x100c)
            );
            assert_eq!(cpu.read_u32_le(0x2000).unwrap(), 0x8765_4321);

            // Translating code through an alias must not hide writes to
            // the physical page through its low address.
            cpu.map_region(0x3000, 0x1000, Prot::ALL).unwrap();
            cpu.write_mem(0x3000, &[1, 0, 2, 0x24, 0x0d, 0, 0, 0])
                .unwrap();
            let code_alias = address + 0x1000;
            cpu.add_code_hook(code_alias + 4).unwrap();
            assert_eq!(
                cpu.run_until_hook(code_alias, 0).unwrap(),
                StopReason::Hook(code_alias + 4)
            );
            assert_eq!(cpu.read_return().unwrap(), 1);
            cpu.write_reg(ArmReg::R0, 0x3000).unwrap();
            cpu.write_reg(ArmReg::R1, 0x2402_0002).unwrap();
            assert_eq!(
                cpu.run_until_hook(0x1008, 0).unwrap(),
                StopReason::Hook(0x100c)
            );
            assert_eq!(
                cpu.run_until_hook(code_alias, 0).unwrap(),
                StopReason::Hook(code_alias + 4)
            );
            assert_eq!(cpu.read_return().unwrap(), 2);

            cpu.protect_region(0x2000, 0x1000, Prot::READ).unwrap();
            cpu.write_reg(ArmReg::R0, address).unwrap();
            cpu.write_reg(ArmReg::R1, 0xdead_beef).unwrap();
            assert!(cpu.run_until_hook(0x1008, 0).is_err());
            assert_eq!(cpu.read_u32_le(0x2000).unwrap(), 0x8765_4321);
        }
    }

    #[test]
    fn mips_virtual_tlb_respects_protection_and_remapping() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Mips).unwrap();
        if std::env::var_os("POCKETHLE_CPU_TLB").is_some() {
            return;
        }
        assert!(cpu.guest_map.is_some());
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::EXEC)
            .unwrap();
        cpu.map_region(0x2000, 0x1000, Prot::READ).unwrap();
        // sw a0,0(a1); break. The hook fires only after the store.
        cpu.write_mem(0x1000, &[0, 0, 0xa4, 0xac, 0x0d, 0, 0, 0])
            .unwrap();
        cpu.add_code_hook(0x1004).unwrap();
        cpu.write_reg(ArmReg::R0, 0x1234_5678).unwrap();
        cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
        assert!(cpu.run_until_hook(0x1000, 0).is_err());
        assert_eq!(cpu.read_u32_le(0x2000).unwrap(), 0);

        cpu.protect_region(0x2000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 0).unwrap(),
            StopReason::Hook(0x1004)
        );
        assert_eq!(cpu.read_u32_le(0x2000).unwrap(), 0x1234_5678);
        assert!(cpu.run_until_hook(0x2000, 0).is_err());

        cpu.unmap_region(0x2000, 0x1000).unwrap();
        assert!(cpu.run_until_hook(0x1000, 0).is_err());
        cpu.map_region(0x2000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 0).unwrap(),
            StopReason::Hook(0x1004)
        );
        assert_eq!(cpu.read_u32_le(0x2000).unwrap(), 0x1234_5678);

        // A guest write into executable RAM must invalidate translated code.
        cpu.map_region(0x3000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x3000, &[1, 0, 2, 0x24, 0x0d, 0, 0, 0])
            .unwrap();
        cpu.add_code_hook(0x3004).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x3000, 0).unwrap(),
            StopReason::Hook(0x3004)
        );
        assert_eq!(cpu.read_return().unwrap(), 1);

        cpu.write_reg(ArmReg::R0, 0x2402_0002).unwrap();
        cpu.write_reg(ArmReg::R1, 0x3000).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 0).unwrap(),
            StopReason::Hook(0x1004)
        );
        assert_eq!(
            cpu.run_until_hook(0x3000, 0).unwrap(),
            StopReason::Hook(0x3004)
        );
        assert_eq!(cpu.read_return().unwrap(), 2);
    }

    #[test]
    fn fixed_optimizations_execute_with_the_virtual_tlb() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &[42, 0, 160, 227, 30, 255, 47, 225])
            .unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1008).unwrap();
        cpu.add_code_hook(0x1008).unwrap();
        cpu.run_until_hook(0x1000, 100).unwrap();
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 42);
    }

    #[test]
    fn guest_fault_reports_the_exact_byte_address_and_operation() {
        let mut cpu = UnicornCpu::new().unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &0xe5910000u32.to_le_bytes()).unwrap(); // ldr r0, [r1]
        cpu.write_reg(ArmReg::R1, 0x3804).unwrap();
        assert!(matches!(
            cpu.run_until_hook(0x1000, 1),
            Err(CpuError::GuestAccess {
                address: 0x3804,
                access: crate::GuestAccess::Read,
                ..
            })
        ));
    }

    #[test]
    fn guest_permission_cache_tracks_protect_and_unmap() {
        let mut cpu = UnicornCpu::new().unwrap();
        cpu.map_region(0x1000, 0x2000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x4000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        assert!(cpu.check_guest_access(0x1fff, 2, Prot::WRITE).is_ok());
        assert!(cpu.check_guest_access(0x4000, 2, Prot::WRITE).is_ok());
        cpu.protect_region(0x2000, 0x1000, Prot::READ).unwrap();
        assert!(cpu.check_guest_access(0x1fff, 2, Prot::WRITE).is_err());
        assert!(cpu.check_guest_access(0x1fff, 2, Prot::READ).is_ok());
        cpu.unmap_region(0x2000, 0x1000).unwrap();
        assert!(cpu.check_guest_access(0x2000, 1, Prot::READ).is_err());
        cpu.map_region(0x2000, 0x1000, Prot::WRITE).unwrap();
        assert!(cpu.check_guest_access(0x2000, 1, Prot::WRITE).is_ok());
        assert!(cpu.check_guest_access(0x2000, 1, Prot::READ).is_err());
    }

    #[test]
    fn inline_arithmetic64_matches_wide_integer_oracle_without_kernel_dispatch_or_clobbering() {
        use crate::arithmetic64::Arithmetic64;
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &0xe12fff1eu32.to_le_bytes()).unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        let operations = [
            Arithmetic64::SignedDivide,
            Arithmetic64::UnsignedDivide,
            Arithmetic64::SignedRemainder,
            Arithmetic64::UnsignedRemainder,
        ];
        let edges = [
            0,
            1,
            2,
            u32::MAX as u64,
            1u64 << 32,
            i64::MAX as u64,
            i64::MIN as u64,
            u64::MAX - 1,
            u64::MAX,
        ];
        let mut cases: Vec<_> = edges
            .iter()
            .flat_map(|&a| edges.iter().map(move |&b| (a, b)))
            .collect();
        let mut seed = 0xa3d7b9c1e2f40567u64;
        for _ in 0..2000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let a = seed;
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            cases.push((a, seed));
        }
        for (index, operation) in operations.into_iter().enumerate() {
            let thunk = 0x1200 + index as u32 * 32;
            cpu.write_mem(thunk, &[0x1e, 0xff, 0x2f, 0xe1, 0x1e, 0xff, 0x2f, 0xe1])
                .unwrap();
            assert!(cpu.install_inline_arithmetic64(thunk, operation).unwrap());
            for &(n, d) in &cases {
                cpu.write_reg(ArmReg::R0, n as u32).unwrap();
                cpu.write_reg(ArmReg::R1, (n >> 32) as u32).unwrap();
                cpu.write_reg(ArmReg::R2, d as u32).unwrap();
                cpu.write_reg(ArmReg::R3, (d >> 32) as u32).unwrap();
                cpu.write_reg(ArmReg::R4, 0xdeadbeef).unwrap();
                cpu.write_reg(ArmReg::R12, 0xcafebabe).unwrap();
                cpu.write_reg(ArmReg::Sp, 0x1f00).unwrap();
                cpu.write_reg(ArmReg::Lr, 0x1100).unwrap();
                let flags = (cpu.read_reg(ArmReg::Cpsr).unwrap() & 0x0fffffff) | 0xa0000000;
                cpu.write_reg(ArmReg::Cpsr, flags).unwrap();
                cpu.write_fpscr(0x02000000).unwrap();
                assert_eq!(
                    cpu.run_until_hook(thunk, 100).unwrap(),
                    StopReason::Hook(0x1100)
                );
                let actual = u64::from(cpu.read_reg(ArmReg::R0).unwrap())
                    | (u64::from(cpu.read_reg(ArmReg::R1).unwrap()) << 32);
                let expected = if d == 0 {
                    0
                } else {
                    match operation {
                        Arithmetic64::SignedDivide => {
                            ((n as i64 as i128) / (d as i64 as i128)) as u64
                        }
                        Arithmetic64::SignedRemainder => {
                            ((n as i64 as i128) % (d as i64 as i128)) as u64
                        }
                        Arithmetic64::UnsignedDivide => (u128::from(n) / u128::from(d)) as u64,
                        Arithmetic64::UnsignedRemainder => (u128::from(n) % u128::from(d)) as u64,
                        _ => unreachable!(),
                    }
                };
                assert_eq!(actual, expected, "{operation:?} {n:#x} {d:#x}");
                assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), d as u32);
                assert_eq!(cpu.read_reg(ArmReg::R3).unwrap(), (d >> 32) as u32);
                assert_eq!(cpu.read_reg(ArmReg::R4).unwrap(), 0xdeadbeef);
                assert_eq!(cpu.read_reg(ArmReg::R12).unwrap(), 0xcafebabe);
                assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), 0x1f00);
                assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x1100);
                assert_eq!(cpu.read_reg(ArmReg::Cpsr).unwrap(), flags);
                assert_eq!(cpu.read_fpscr().unwrap(), 0x02000000);
            }
        }
    }

    #[test]
    fn inline_arithmetic_hooks_are_removed_with_their_mapping() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.install_inline_arithmetic64(0x1000, crate::arithmetic64::Arithmetic64::SignedDivide)
            .unwrap();
        cpu.unmap_region(0x1000, 0x1000).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &0xe12fff1eu32.to_le_bytes()).unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        cpu.write_reg(ArmReg::R0, 17).unwrap();
        cpu.write_reg(ArmReg::R1, 0).unwrap();
        cpu.write_reg(ArmReg::R2, 3).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1100).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 100).unwrap(),
            StopReason::Hook(0x1100)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 17);
    }

    #[test]
    fn inline_arithmetic_returns_to_thumb_and_remains_preemptible() {
        use crate::arithmetic64::Arithmetic64;
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &0x47a0u16.to_le_bytes()).unwrap(); // Thumb blx r4
        cpu.write_mem(0x1200, &[0x1e, 0xff, 0x2f, 0xe1, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        cpu.install_inline_arithmetic64(0x1200, Arithmetic64::SignedDivide)
            .unwrap();
        cpu.add_code_hook(0x1002).unwrap();
        cpu.write_reg(ArmReg::R0, (-123i64) as u32).unwrap();
        cpu.write_reg(ArmReg::R1, u32::MAX).unwrap();
        cpu.write_reg(ArmReg::R2, 5).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_reg(ArmReg::R4, 0x1200).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1001, 100).unwrap(),
            StopReason::Hook(0x1002)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), (-24i32) as u32);
        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), u32::MAX);
        assert_ne!(cpu.read_reg(ArmReg::Cpsr).unwrap() & 0x20, 0);
        // No stopping API hook inside this ARM loop; the scheduler still gets control.
        for (offset, word) in [0xe1a0e00fu32, 0xe12fff14, 0xeafffffc]
            .into_iter()
            .enumerate()
        {
            cpu.write_mem(0x1400 + offset as u32 * 4, &word.to_le_bytes())
                .unwrap();
        }
        cpu.set_slice_timeout_us(1000).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1400, 0).unwrap(),
            StopReason::InstructionLimit
        );
    }

    #[test]
    fn wall_clock_preemption_resumes_an_api_free_poll_without_changing_guest_state() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.map_region(0x2000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        // Poll a host-refreshed cell, like native GetTickCount. No API or
        // instruction hook occurs inside the loop; only completion is hooked.
        let words = [
            0xe59f1014u32, // ldr r1,[pc,#20] -> literal 0x2000
            0xe5910000,    // ldr r0,[r1]
            0xe3500000,    // cmp r0,#0
            0x0afffffc,    // beq 0x1004
            0xe3a0702a,    // mov r7,#42
            0xea000039,    // b 0x1100
            0xe12fff1e,
            0x2000,
        ];
        let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        cpu.write_mem(0x1000, &bytes).unwrap();
        cpu.write_mem(0x2000, &0u32.to_le_bytes()).unwrap();
        cpu.write_reg(ArmReg::R7, 17).unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        cpu.set_slice_timeout_us(20_000).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 0).unwrap(),
            StopReason::InstructionLimit
        );
        assert_eq!(cpu.read_reg(ArmReg::R7).unwrap(), 17);
        let pc = cpu.read_reg(ArmReg::Pc).unwrap();
        cpu.write_mem(0x2000, &1u32.to_le_bytes()).unwrap();
        assert_eq!(cpu.run_until_hook(pc, 0).unwrap(), StopReason::Hook(0x1100));
        assert_eq!(cpu.read_reg(ArmReg::R7).unwrap(), 42);
        cpu.set_slice_timeout_us(0).unwrap();
    }

    #[test]
    fn register_trace_observes_without_stopping_or_changing_arm_execution() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        // mov r0,#1; add r0,r0,#1; bx lr
        let words = [0xe3a00001u32, 0xe2800001, 0xe12fff1e];
        cpu.write_mem(
            0x1000,
            &words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.add_register_trace(0x1004, "test-observation").unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1100).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 100).unwrap(),
            StopReason::Hook(0x1100)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 2);
    }

    #[test]
    fn identity_cross_page_links_follow_code_permissions_and_remapping() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x4000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &0xea0007feu32.to_le_bytes()).unwrap();
        let target = [0xe2800001u32, 0xe2522001, 0x1afff7fc, 0xea0003fb];
        cpu.write_mem(
            0x3000,
            &target
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.add_code_hook(0x4000).unwrap();
        for increment in [1u32, 3] {
            cpu.write_mem(0x3000, &(0xe2800000u32 | increment).to_le_bytes())
                .unwrap();
            // Unicorn host writes require explicit translated-code invalidation.
            cpu.flush_instruction_cache(Some((0x3000, 4))).unwrap();
            cpu.write_reg(ArmReg::R0, 0).unwrap();
            cpu.write_reg(ArmReg::R2, 5000).unwrap();
            assert_eq!(
                cpu.run_until_hook(0x1000, 100000).unwrap(),
                StopReason::Hook(0x4000)
            );
            assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 5000 * increment);
        }
        // Guest writes must invalidate and unlink the already-chained target.
        cpu.write_mem(0x2000, &[0x00, 0x30, 0x81, 0xe5, 0xfd, 0xfb, 0xff, 0xea])
            .unwrap();
        cpu.write_reg(ArmReg::R1, 0x3000).unwrap();
        cpu.write_reg(ArmReg::R3, 0xe2800005).unwrap();
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        cpu.write_reg(ArmReg::R2, 5000).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x2000, 100000).unwrap(),
            StopReason::Hook(0x4000)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 25000);
        cpu.protect_region(0x3000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::R2, 2).unwrap();
        assert!(cpu.run_until_hook(0x1000, 100).is_err());
        cpu.unmap_region(0x3000, 0x1000).unwrap();
        cpu.map_region(0x3000, 0x1000, Prot::ALL).unwrap();
        let target = [0xe2800007u32, 0xe2522001, 0x1afff7fc, 0xea0003fb];
        cpu.write_mem(
            0x3000,
            &target
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        cpu.write_reg(ArmReg::R2, 5000).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 100000).unwrap(),
            StopReason::Hook(0x4000)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 35000);
    }

    #[test]
    fn unmap_and_remap_do_not_keep_old_hooks_or_translated_arm_code() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.map_region(0x3000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &[0x01, 0x00, 0xa0, 0xe3, 0x3d, 0x00, 0x00, 0xea])
            .unwrap();
        cpu.write_mem(0x1100, &0xe12fff1eu32.to_le_bytes()).unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        cpu.add_code_hook(0x3000).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x3000).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 100).unwrap(),
            StopReason::Hook(0x1100)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 1);
        cpu.unmap_region(0x1000, 0x1000).unwrap();
        assert!(cpu.read_mem(0x1000, 1).is_err());
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &[0x02, 0x00, 0xa0, 0xe3, 0x3d, 0x00, 0x00, 0xea])
            .unwrap();
        cpu.write_mem(0x1100, &0xe12fff1eu32.to_le_bytes()).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 100).unwrap(),
            StopReason::Hook(0x3000)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 2);
    }

    #[test]
    fn unmapping_removes_permission_and_execution_promotion_history() {
        let mut map = GuestMap::default();
        map.insert(0x1000, 0x3000, false);
        map.protected.push((0x1000, 0x4000, Prot::READ));
        map.promote_exec(0x1000);
        map.promote_exec(0x2000);
        map.promote_exec(0x3000);
        map.remove(0x2000, 0x1000);
        assert_eq!(map.region_for(0x2000), None);
        assert!(!map.is_promoted_exec(0x2000));
        assert_eq!(
            map.protected,
            vec![(0x1000, 0x2000, Prot::READ), (0x3000, 0x4000, Prot::READ)]
        );
        map.insert(0x2000, 0x1000, true);
        assert_eq!(map.region_for(0x2000), Some(true));
    }
    #[test]
    fn executable_capable_data_is_promoted_on_fetch_and_tracks_guest_code_writes() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.map_region(0x100000, 0x1000, Prot::ALL).unwrap();
        // Store an instruction into an as-yet data-only executable mapping.
        cpu.write_mem(0x1000, &[0x00, 0x30, 0x81, 0xe5, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        cpu.write_mem(0x100100, &[0x01, 0x00, 0xa0, 0xe3, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        cpu.add_code_hook(0x1800).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1800).unwrap();
        cpu.write_reg(ArmReg::R1, 0x100100).unwrap();
        cpu.write_reg(ArmReg::R3, 0xe3a00007).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 100).unwrap(),
            StopReason::Hook(0x1800)
        );
        let Some(map) = cpu.guest_map.as_ref() else {
            panic!("virtual TLB required");
        };
        assert!(!map.borrow().is_promoted_exec(0x100000));
        assert_eq!(
            cpu.run_until_hook(0x100100, 100).unwrap(),
            StopReason::Hook(0x1800)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 7);
        assert!(cpu
            .guest_map
            .as_ref()
            .unwrap()
            .borrow()
            .is_promoted_exec(0x100000));
        // A real guest write must invalidate the block created by that fetch.
        cpu.write_reg(ArmReg::R3, 0xe3a00009).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 100).unwrap(),
            StopReason::Hook(0x1800)
        );
        assert_eq!(
            cpu.run_until_hook(0x100100, 100).unwrap(),
            StopReason::Hook(0x1800)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 9);
    }

    #[test]
    fn executable_data_fast_stores_rearm_when_code_is_generated_through_an_alias() {
        let mut uc: Unicorn<'_, ()> = Unicorn::new(UcArch::ARM, Mode::LITTLE_ENDIAN).unwrap();
        uc.mem_map(0x1000, 0x1000, UcProt::ALL).unwrap();
        uc.mem_map(0x100000, 0x1000, UcProt::ALL).unwrap();
        uc.ctl_set_tlb_type(TlbType::VIRTUAL).unwrap();
        uc.add_tlb_hook(1, 0, |_, page, _| {
            let physical = if (0x300000..0x301000).contains(&page) {
                0x100000 + page - 0x300000
            } else if (0x1000..0x2000).contains(&page) || (0x100000..0x101000).contains(&page) {
                page
            } else {
                return None;
            };
            Some(TlbEntry {
                paddr: physical,
                perms: UcProt::ALL,
            })
        })
        .unwrap();
        uc.mem_write(0x1000, &[0x00, 0x30, 0x81, 0xe5, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        uc.mem_write(0x100100, &[0x01, 0x00, 0xa0, 0xe3, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        uc.reg_write(RegisterARM::LR, 0x1800).unwrap();
        // First use is data-only: a store through the alias may become fast.
        uc.reg_write(RegisterARM::R1, 0x300100).unwrap();
        uc.reg_write(RegisterARM::R3, 0xe3a00007).unwrap();
        uc.emu_start(0x1000, 0x1800, 0, 0).unwrap();
        // Generating code through another VA must re-arm the alias as well.
        uc.emu_start(0x100100, 0x1800, 0, 0).unwrap();
        assert_eq!(uc.reg_read(RegisterARM::R0).unwrap(), 7);
        // A write elsewhere on this page must not hide the remaining code.
        uc.reg_write(RegisterARM::R1, 0x300300).unwrap();
        uc.emu_start(0x1000, 0x1800, 0, 0).unwrap();
        uc.reg_write(RegisterARM::R1, 0x300100).unwrap();
        uc.reg_write(RegisterARM::R3, 0xe3a00009).unwrap();
        uc.emu_start(0x1000, 0x1800, 0, 0).unwrap();
        uc.emu_start(0x100100, 0x1800, 0, 0).unwrap();
        assert_eq!(uc.reg_read(RegisterARM::R0).unwrap(), 9);
    }

    #[test]
    fn executable_data_fast_store_policy_preserves_memory_write_hooks() {
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.map_region(0x100000, 0x1000, Prot::ALL).unwrap();
        let code: [u32; 4] = [0xe5813000, 0xe2500001, 0x1afffffc, 0xea0001fb];
        let bytes: Vec<_> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
        cpu.write_mem(0x1000, &bytes).unwrap();
        cpu.add_code_hook(0x1800).unwrap();
        let writes = Rc::new(std::cell::Cell::new(0u32));
        let sink = writes.clone();
        cpu.uc
            .add_mem_hook(
                ::unicorn_engine::unicorn_const::HookType::MEM_WRITE,
                0x100000,
                0x100fff,
                move |_, _, _, _, _| {
                    sink.set(sink.get() + 1);
                    true
                },
            )
            .unwrap();
        cpu.write_reg(ArmReg::R0, 8).unwrap();
        cpu.write_reg(ArmReg::R1, 0x100000).unwrap();
        cpu.write_reg(ArmReg::R3, 123).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1000, 100).unwrap(),
            StopReason::Hook(0x1800)
        );
        assert_eq!(writes.get(), 8);
        assert_eq!(cpu.read_mem(0x100000, 4).unwrap(), 123u32.to_le_bytes());
    }
    #[test]
    fn inline_arithmetic_callbacks_share_one_backend_run_and_can_be_reinstalled() {
        use crate::arithmetic64::Arithmetic64;
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        // Save the return, call the ARM helper twice, and return to the API hook.
        let words = [
            0xe52de004u32,
            0xe1a0e00f,
            0xe12fff14,
            0xe1a0e00f,
            0xe12fff14,
            0xe49df004,
        ];
        let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        cpu.write_mem(0x1000, &bytes).unwrap();
        cpu.write_mem(0x1200, &[0x1e, 0xff, 0x2f, 0xe1, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        cpu.install_inline_arithmetic64(0x1200, Arithmetic64::SignedRemainder)
            .unwrap();
        cpu.install_inline_arithmetic64(0x1200, Arithmetic64::UnsignedDivide)
            .unwrap();
        assert_eq!(cpu.code_hooks.len(), 1);
        let budget = crate::image_pages::tests::Budget::new(1);
        // A rejected overlapping mapping must not discard the active helper.
        assert!(cpu
            .map_image_region(0x1000, 0x1000, Prot::ALL, &[], budget)
            .is_err());
        assert_eq!(cpu.inline_arithmetic.len(), 1);
        cpu.add_code_hook(0x1100).unwrap();
        cpu.write_reg(ArmReg::R0, 100).unwrap();
        cpu.write_reg(ArmReg::R1, 0).unwrap();
        cpu.write_reg(ArmReg::R2, 5).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_reg(ArmReg::R4, 0x1200).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x1f00).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1100).unwrap();
        let before = cpu.backend_runs;
        assert_eq!(
            cpu.run_until_hook(0x1000, 0).unwrap(),
            StopReason::Hook(0x1100)
        );
        assert_eq!(cpu.backend_runs - before, 1);
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 4);
        cpu.unmap_region(0x1000, 0x1000).unwrap();
        assert!(cpu.inline_arithmetic.is_empty());
    }

    #[test]
    fn inline_arithmetic_published_result_resumes_at_return_without_recomputing() {
        use crate::arithmetic64::Arithmetic64;
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1200, &[0x1e, 0xff, 0x2f, 0xe1, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        cpu.install_inline_arithmetic64(0x1200, Arithmetic64::UnsignedDivide)
            .unwrap();
        cpu.add_code_hook(0x1204).unwrap();
        cpu.write_reg(ArmReg::R0, 100).unwrap();
        cpu.write_reg(ArmReg::R1, 0).unwrap();
        cpu.write_reg(ArmReg::R2, 5).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1100).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1200, 0).unwrap(),
            StopReason::Hook(0x1204)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 20);
        let (_, _, id, _) = cpu.code_hooks.pop().unwrap();
        cpu.uc.remove_hook(id).unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x1204, 0).unwrap(),
            StopReason::Hook(0x1100)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 20);
    }
    #[test]
    fn inline_single_square_root_preserves_the_guest_registers_and_fpscr() {
        use crate::arithmetic64::Arithmetic64;
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1200, &[0x1e, 0xff, 0x2f, 0xe1, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        assert!(cpu
            .install_inline_arithmetic64(0x1200, Arithmetic64::SingleSquareRoot)
            .unwrap());
        for input in [
            0,
            0x8000_0000,
            1,
            0x4080_0000,
            0x7f80_0000,
            0xbf80_0000,
            0x7f80_0001,
        ] {
            for thumb in [false, true] {
                cpu.write_reg(ArmReg::R0, input).unwrap();
                cpu.write_reg(ArmReg::R1, 0x8765_4321).unwrap();
                cpu.write_reg(ArmReg::Lr, 0x1100 | u32::from(thumb))
                    .unwrap();
                let fpscr = 0x03c0_001f;
                cpu.write_fpscr(fpscr).unwrap();
                assert_eq!(
                    cpu.run_until_hook(0x1200, 0).unwrap(),
                    StopReason::Hook(0x1100)
                );
                let actual = f32::from_bits(cpu.read_reg(ArmReg::R0).unwrap());
                let expected = f32::from_bits(input).sqrt();
                if expected.is_nan() {
                    assert!(actual.is_nan());
                } else {
                    assert_eq!(actual.to_bits(), expected.to_bits());
                }
                assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 0x8765_4321);
                assert_eq!(cpu.read_fpscr().unwrap(), fpscr);
                assert_eq!(cpu.read_reg(ArmReg::Cpsr).unwrap() & 0x20 != 0, thumb);
            }
        }
    }

    #[test]
    fn inline_numeric_callbacks_preserve_guest_rounding_and_exception_state() {
        use crate::arithmetic64::Arithmetic64;
        let mut cpu = UnicornCpu::new_for_arch(Arch::Arm).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1200, &[0x1e, 0xff, 0x2f, 0xe1, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        let values = [
            0,
            1,
            u64::MAX,
            i64::MIN as u64,
            (1u64 << 53) + 1,
            f64::NAN.to_bits(),
            f64::INFINITY.to_bits(),
            f64::NEG_INFINITY.to_bits(),
            (-1.5f64).to_bits(),
            1.5f64.to_bits(),
            (-0.0f64).to_bits(),
            f64::MIN_POSITIVE.to_bits(),
            4.0f64.to_bits(),
            f64::MAX.to_bits(),
            std::f64::consts::FRAC_PI_2.to_bits(),
            0x7ff0_0000_0000_0001, // signalling NaN
        ];
        for operation in [
            Arithmetic64::DoubleSquareRoot,
            Arithmetic64::DoubleSine,
            Arithmetic64::DoubleCosine,
            Arithmetic64::SignedToDouble,
            Arithmetic64::UnsignedToDouble,
            Arithmetic64::DoubleToSigned,
            Arithmetic64::DoubleToUnsigned,
        ] {
            cpu.install_inline_arithmetic64(0x1200, operation).unwrap();
            for rounding in [0, 0x00400000, 0x00800000, 0x00c00000] {
                for value in values {
                    for thumb in [false, true] {
                        cpu.write_reg(ArmReg::R0, value as u32).unwrap();
                        cpu.write_reg(ArmReg::R1, (value >> 32) as u32).unwrap();
                        cpu.write_reg(ArmReg::R2, 0x12345678).unwrap();
                        cpu.write_reg(ArmReg::R3, 0xabcdef01).unwrap();
                        cpu.write_reg(ArmReg::Lr, 0x1100 | u32::from(thumb))
                            .unwrap();
                        let fpscr = 0x0200001f | rounding;
                        cpu.write_fpscr(fpscr).unwrap();
                        assert_eq!(
                            cpu.run_until_hook(0x1200, 0).unwrap(),
                            StopReason::Hook(0x1100)
                        );
                        let actual = u64::from(cpu.read_reg(ArmReg::R0).unwrap())
                            | (u64::from(cpu.read_reg(ArmReg::R1).unwrap()) << 32);
                        let arg = f64::from_bits(value);
                        let expected = match operation {
                            Arithmetic64::DoubleSquareRoot => Some(arg.sqrt()),
                            Arithmetic64::DoubleSine => Some(arg.sin()),
                            Arithmetic64::DoubleCosine => Some(arg.cos()),
                            _ => None,
                        };
                        if let Some(expected) = expected {
                            if expected.is_nan() {
                                assert!(f64::from_bits(actual).is_nan());
                            } else {
                                assert_eq!(actual, expected.to_bits());
                            }
                        } else {
                            assert_eq!(actual, operation.evaluate(value, 0));
                        }
                        assert_eq!(cpu.read_fpscr().unwrap(), fpscr);
                        assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 0x12345678);
                        assert_eq!(cpu.read_reg(ArmReg::R3).unwrap(), 0xabcdef01);
                        assert_eq!(cpu.read_reg(ArmReg::Cpsr).unwrap() & 0x20 != 0, thumb);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod deferred_memory_tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };
    #[derive(Debug)]
    struct Source {
        bytes: Vec<u8>,
        reads: AtomicUsize,
        fail: AtomicBool,
    }
    impl crate::DeferredMemorySource for Source {
        fn materialize(&self) -> Result<Vec<u8>, String> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            if self.fail.load(Ordering::Relaxed) {
                Err("test unavailable".into())
            } else {
                Ok(self.bytes.clone())
            }
        }
    }
    fn source(value: u8, size: usize) -> Arc<Source> {
        Arc::new(Source {
            bytes: vec![value; size],
            reads: AtomicUsize::new(0),
            fail: AtomicBool::new(false),
        })
    }
    fn cpu() -> UnicornCpu {
        let mut c = UnicornCpu::new().unwrap();
        c.map_region(0x1000, 4096, Prot::ALL).unwrap();
        c.map_region(0x8000, 8192, Prot::READ | Prot::WRITE)
            .unwrap();
        c.add_code_hook(0x1100).unwrap();
        c
    }
    fn execute(c: &mut UnicornCpu, store: bool) -> Result<StopReason, CpuError> {
        let op = if store { 0xe5801004u32 } else { 0xe5901000u32 };
        c.write_mem(
            0x1000,
            &[op.to_le_bytes(), 0xe12fff1eu32.to_le_bytes()].concat(),
        )
        .unwrap();
        c.write_reg(ArmReg::R0, 0x8000).unwrap();
        c.write_reg(ArmReg::Lr, 0x1100).unwrap();
        c.run_until_hook(0x1000, 100)
    }
    #[test]
    fn guest_read_materializes_once_and_republication_invalidates_cached_tlb() {
        let mut c = cpu();
        let first = source(0x12, 4096);
        assert!(c.defer_memory(0x8000, 4096, first.clone()).unwrap());
        assert_eq!(first.reads.load(Ordering::Relaxed), 0);
        assert_eq!(execute(&mut c, false).unwrap(), StopReason::Hook(0x1100));
        assert_eq!(c.read_reg(ArmReg::R1).unwrap(), 0x12121212);
        assert!(!c.deferred_memory_pending(0x8000));
        let second = source(0x34, 4096);
        assert!(c.defer_memory(0x8000, 4096, second.clone()).unwrap());
        execute(&mut c, false).unwrap();
        assert_eq!(c.read_reg(ArmReg::R1).unwrap(), 0x34343434);
        assert_eq!(first.reads.load(Ordering::Relaxed), 1);
        assert_eq!(second.reads.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn failed_guest_fault_can_retry_same_instruction_with_same_publication() {
        let mut c = cpu();
        let image = source(0x23, 4096);
        image.fail.store(true, Ordering::Relaxed);
        c.defer_memory(0x8000, 4096, image.clone()).unwrap();
        assert!(execute(&mut c, false).is_err());
        assert!(c.deferred_memory_pending(0x8000));
        image.fail.store(false, Ordering::Relaxed);
        execute(&mut c, false).unwrap();
        assert_eq!(c.read_reg(ArmReg::R1).unwrap(), 0x23232323);
        assert_eq!(image.reads.load(Ordering::Relaxed), 2);
    }
    #[test]
    fn guest_partial_write_preserves_unmodified_snapshot_bytes() {
        let mut c = cpu();
        let image = source(0x56, 4096);
        c.defer_memory(0x8000, 4096, image.clone()).unwrap();
        c.write_reg(ArmReg::R1, 0x12345678).unwrap();
        execute(&mut c, true).unwrap();
        assert_eq!(
            c.read_mem(0x8000, 12).unwrap(),
            [0x56, 0x56, 0x56, 0x56, 0x78, 0x56, 0x34, 0x12, 0x56, 0x56, 0x56, 0x56]
        );
        assert_eq!(image.reads.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn hle_reads_and_partial_writes_use_same_boundary() {
        let mut c = cpu();
        let image = source(0x78, 4096);
        c.defer_memory(0x8000, 4096, image.clone()).unwrap();
        c.write_mem(0x8001, &[1, 2]).unwrap();
        let mut bytes = [0; 4];
        c.read_mem_into(0x8000, &mut bytes).unwrap();
        assert_eq!(bytes, [0x78, 1, 2, 0x78]);
        assert_eq!(image.reads.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn replacement_and_full_unmap_release_without_reading_old_publication() {
        let mut c = cpu();
        let old = source(1, 4096);
        let new = source(2, 4096);
        c.defer_memory(0x8000, 4096, old.clone()).unwrap();
        c.defer_memory(0x8000, 4096, new.clone()).unwrap();
        assert_eq!(Arc::strong_count(&old), 1);
        c.unmap_region(0x8000, 4096).unwrap();
        assert_eq!(old.reads.load(Ordering::Relaxed), 0);
        assert_eq!(new.reads.load(Ordering::Relaxed), 0);
        assert!(!c.deferred_memory_pending(0x8000));
    }
    #[test]
    fn failed_or_malformed_read_keeps_publication_retryable() {
        let mut c = cpu();
        let image = source(3, 4096);
        image.fail.store(true, Ordering::Relaxed);
        c.defer_memory(0x8000, 4096, image.clone()).unwrap();
        assert!(c.read_mem(0x8000, 4).is_err());
        assert!(c.deferred_memory_pending(0x8000));
        image.fail.store(false, Ordering::Relaxed);
        assert_eq!(c.read_mem(0x8000, 4).unwrap(), [3; 4]);
        assert_eq!(image.reads.load(Ordering::Relaxed), 2);
        c.defer_memory(0x8000, 4096, source(4, 16)).unwrap();
        assert!(c.read_mem(0x8000, 4).is_err());
        assert!(c.deferred_memory_pending(0x8000));
        c.discard_deferred_memory(0x8000, 4096).unwrap();
        assert_eq!(c.read_mem(0x8000, 4).unwrap(), [3; 4]);
    }
    #[test]
    fn protected_guest_access_does_not_fetch_deferred_pixels() {
        let mut c = cpu();
        let image = source(5, 4096);
        c.defer_memory(0x8000, 4096, image.clone()).unwrap();
        c.protect_region(0x8000, 4096, Prot::empty()).unwrap();
        assert!(execute(&mut c, false).is_err());
        assert_eq!(image.reads.load(Ordering::Relaxed), 0);
        assert!(c.deferred_memory_pending(0x8000));
        c.protect_region(0x8000, 4096, Prot::READ | Prot::WRITE)
            .unwrap();
        execute(&mut c, false).unwrap();
        assert_eq!(c.read_reg(ArmReg::R1).unwrap(), 0x05050505);
    }
    #[test]
    fn partial_unmap_preserves_remaining_bytes_and_overlap_is_rejected() {
        let mut c = cpu();
        let image = source(6, 8192);
        c.defer_memory(0x8000, 8192, image.clone()).unwrap();
        assert!(c.defer_memory(0x9000, 4096, source(7, 4096)).is_err());
        c.unmap_region(0x8000, 4096).unwrap();
        assert_eq!(c.read_mem(0x9000, 4).unwrap(), [6; 4]);
        assert_eq!(image.reads.load(Ordering::Relaxed), 1);
        let mut stub = crate::stub::StubCpu::new();
        assert!(!stub.defer_memory(0x8000, 4096, source(8, 4096)).unwrap());
    }
}
