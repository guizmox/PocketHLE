//! Guest heap allocation, virtual mappings and memory access queries.

use super::*;

/// BOOL GetSystemMemoryDivision(LPDWORD storePages, LPDWORD ramPages,
///                              LPDWORD pageSize).
/// Reports the device's current partition, not host RAM or virtual heap capacity.
pub(super) fn get_system_memory_division(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let pointers = [ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?];
    let Some(division) = ctx.kernel.memory_division.as_ref() else {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let snapshot = division.snapshot();
    let values = [
        snapshot.store_pages,
        snapshot.ram_pages(),
        division.page_size(),
    ];
    // Validate each output before publishing any result. Writing its original
    // bytes back also detects a readable but non-writable output mapping.
    for pointer in pointers {
        if pointer == 0 {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let original = match ctx.cpu.read_mem(pointer, 4) {
            Ok(bytes) => bytes,
            Err(_) => {
                set_thread_error(ctx, ERROR_INVALID_PARAMETER);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        };
        if ctx.cpu.write_mem(pointer, &original).is_err() {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    for (pointer, value) in pointers.into_iter().zip(values) {
        if ctx.cpu.write_mem(pointer, &value.to_le_bytes()).is_err() {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// Redistribute only free pages; all allocators share the same device.
pub(super) fn set_system_memory_division(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::memory_division::{ResizeError, SYSMEM_CHANGED, SYSMEM_FAILED};
    let store_pages = ctx.arg_u32(0)?;
    let Some(division) = ctx.kernel.memory_division.as_ref() else {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(SYSMEM_FAILED));
    };
    match division.resize(store_pages) {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(SYSMEM_CHANGED)),
        Err(error) => {
            set_thread_error(
                ctx,
                match error {
                    ResizeError::InvalidSize => ERROR_INVALID_PARAMETER,
                    ResizeError::InUse => 8,
                },
            ); // ERROR_NOT_ENOUGH_MEMORY
            Ok(DispatchOutcome::ReturnedR0(SYSMEM_FAILED))
        }
    }
}

pub(super) fn global_memory_status(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let status = ctx.arg_u32(0)?;
    if status == 0 {
        if ctx.kernel.memory_division.is_some() {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        }
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if let Some(division) = &ctx.kernel.memory_division {
        let snapshot = division.snapshot();
        let total = snapshot.ram_pages() * division.page_size();
        let available = snapshot.program_free() * division.page_size();
        let load = ((snapshot.program_used as u64 * 100) / snapshot.ram_pages() as u64) as u32;
        // No swap file exists in this CE device. Virtual fields describe the
        // private 32 MiB CE slot, excluding the shared overflow arena.
        let values = [
            32,
            load,
            total,
            available,
            0,
            0,
            0x0200_0000,
            ctx.kernel.heap.private_virtual_free(),
        ];
        let mut data = [0u8; 32];
        for (i, value) in values.into_iter().enumerate() {
            data[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        if ctx.cpu.write_mem(status, &data).is_err() {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        }
        return Ok(DispatchOutcome::ReturnedR0(0)); // VOID
    }
    // The unpartitioned PocketPC profile allocates from host-backed mapped
    // arenas. Report that actual capacity, not a fixed 24 MiB free estimate.
    // Quota-managed profiles above retain their separate device accounting.
    let total = ctx.kernel.heap.capacity_bytes();
    let available = ctx.kernel.heap.physical_free_bytes().min(total);
    let load = if total == 0 {
        0
    } else {
        (u64::from(total - available) * 100 / u64::from(total)) as u32
    };
    let private_free = ctx.kernel.heap.private_virtual_free();
    let (virtual_total, virtual_free) = if ctx.kernel.heap.has_private_arena() {
        (0x0200_0000, private_free)
    } else {
        (total, available)
    };
    let values = [
        32,
        load,
        total,
        available,
        0,
        0,
        virtual_total,
        virtual_free,
    ];
    let mut data = [0u8; 32];
    for (i, value) in values.into_iter().enumerate() {
        data[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    ctx.cpu.write_mem(status, &data)?;
    Ok(DispatchOutcome::ReturnedR0(0)) // VOID
}

// ---------- heap ----------
pub(crate) const FAKE_PROCESS_HEAP: u32 = 0x4242_4242;

pub(super) fn local_alloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // LMEM_ZEROINIT flag = 0x0040
    let flags = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    let _ = flags; // we always zero-fill, so LMEM_ZEROINIT is implied
    do_alloc(ctx, size)
}

// CE COREDLL arrays use LocalAlloc for both the header and its item buffer.
// Keep the layout in guest memory so snapshots need no separate handle table.
const DSA_BYTES: u32 = 20;

pub(super) fn dsa_create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let item_size = ctx.arg_u32(0)?;
    let grow = ctx.arg_u32(1)?.max(1);
    let allocation = do_alloc(ctx, DSA_BYTES)?;
    if let DispatchOutcome::ReturnedR0(handle) = allocation {
        if handle != 0 {
            let mut fields = [0; 8];
            fields[..4].copy_from_slice(&item_size.to_le_bytes());
            fields[4..].copy_from_slice(&grow.to_le_bytes());
            if let Err(error) = ctx.cpu.write_mem(handle + 12, &fields) {
                do_free(ctx, handle);
                return Err(error.into());
            }
        }
    }
    Ok(allocation)
}

pub(super) fn dsa_destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if handle == 0 {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let owned = |kernel: &pocket_kernel::KernelState, ptr| {
        kernel.heap.owns_global_block(ptr) && !kernel.owns_system_block(ptr)
    };
    let valid = if owned(ctx.kernel, handle)
        && ctx.kernel.heap.msize(handle) == Some(DSA_BYTES)
        && crate::guest_memory::access(ctx, handle, DSA_BYTES, Prot::READ)?
    {
        ctx.cpu.read_mem(handle, DSA_BYTES).ok().and_then(|bytes| {
            let field = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            let (len, data, capacity, item_size, grow) =
                (field(0), field(4), field(8), field(12), field(16));
            let size = capacity.checked_mul(item_size)?;
            (len <= capacity
                && grow != 0
                && (if data == 0 {
                    capacity == 0
                } else {
                    data != handle
                        && owned(ctx.kernel, data)
                        && ctx.kernel.heap.msize(data)? >= size
                }))
            .then_some(data)
        })
    } else {
        None
    };
    let Some(data) = valid else {
        set_thread_error(ctx, 6);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if data != 0 {
        do_free(ctx, data);
    }
    do_free(ctx, handle);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn local_free(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p != 0 {
        if ctx.kernel.heap.msize(p).is_none() || ctx.kernel.owns_system_block(p) {
            set_thread_error(ctx, 6); // ERROR_INVALID_HANDLE
            return Ok(DispatchOutcome::ReturnedR0(p));
        }
        do_free(ctx, p);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn local_realloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    do_realloc(ctx, p, size)
}

/// `LocalSize(HLOCAL hMem)` — return the size of the block, or 0 for
/// an unknown pointer. Doubles as the C runtime `_msize`.
pub(super) fn local_size(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let sz = match ctx.kernel.heap.msize(p) {
        Some(size) => size,
        None => {
            set_thread_error(ctx, 6);
            0
        }
    };
    Ok(DispatchOutcome::ReturnedR0(sz))
}

pub(super) fn heap_create(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(FAKE_PROCESS_HEAP))
}

pub(super) fn heap_alloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // HeapAlloc(HANDLE hHeap, DWORD flags, SIZE_T size); HEAP_ZERO_MEMORY = 0x8
    let flags = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    let _ = flags; // we always zero-fill, so HEAP_ZERO_MEMORY is implied
    do_alloc(ctx, size)
}

pub(super) fn heap_free(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(2)?;
    if p != 0 {
        if ctx.kernel.heap.msize(p).is_none() || ctx.kernel.owns_system_block(p) {
            set_thread_error(ctx, 87); // ERROR_INVALID_PARAMETER
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        do_free(ctx, p);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn heap_realloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(2)?;
    let size = ctx.arg_u32(3)?;
    do_realloc(ctx, p, size)
}

pub(super) fn heap_size(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // SIZE_T HeapSize(HANDLE hHeap, DWORD flags, LPCVOID lpMem)
    // Win32 returns (SIZE_T)-1 on failure. PocketHLE has a single backing
    // heap, so the heap handle/flags do not affect the lookup.
    let p = ctx.arg_u32(2)?;
    let size = match ctx.kernel.heap.msize(p) {
        Some(size) => size,
        None => {
            set_thread_error(ctx, 87);
            u32::MAX
        }
    };
    Ok(DispatchOutcome::ReturnedR0(size))
}

pub(super) fn get_process_heap(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(FAKE_PROCESS_HEAP))
}

/// Merge newly committed pages only. Previously committed pages must retain
/// their contents and protection when the guest commits an overlapping range.
fn virtual_commit_ranges(pages: impl IntoIterator<Item = u32>) -> Vec<(u32, u32)> {
    let mut pages: Vec<u32> = pages.into_iter().collect();
    pages.sort_unstable();
    pages.dedup();
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for page in pages {
        let address = page * 4096;
        if let Some((start, size)) = ranges.last_mut() {
            if *start as u64 + *size as u64 == address as u64 {
                *size += 4096;
                continue;
            }
        }
        ranges.push((address, 4096));
    }
    ranges
}

#[test]
fn memory_division_virtual_commit_ranges() {
    // Toy Golf's 9 MiB startup allocation is one CPU protection operation.
    assert_eq!(
        virtual_commit_ranges(0x200..0xb00),
        vec![(0x200000, 0x900000)]
    );
    assert_eq!(
        virtual_commit_ranges([7, 4, 5, 7, 9]),
        vec![(0x4000, 0x2000), (0x7000, 0x1000), (0x9000, 0x1000)]
    );
    assert!(virtual_commit_ranges(std::iter::empty::<u32>()).is_empty());
    // An existing committed page remains outside the new ranges.
    let committed: std::collections::HashSet<u32> = [4, 5, 6].into_iter().collect();
    let old: std::collections::HashSet<u32> = [5].into_iter().collect();
    assert_eq!(
        virtual_commit_ranges(committed.difference(&old).copied()),
        vec![(0x4000, 0x1000), (0x6000, 0x1000)]
    );
}

fn virtual_page_permissions(protect: u32) -> Option<Prot> {
    Some(match protect {
        1 => Prot::NONE,
        2 => Prot::READ,
        4 => Prot::READ | Prot::WRITE,
        0x10 => Prot::EXEC,
        0x20 => Prot::EXEC | Prot::READ,
        0x40 => Prot::EXEC | Prot::READ | Prot::WRITE,
        _ => return None,
    })
}

pub(super) fn virtual_alloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // VirtualAlloc(LPVOID addr, SIZE_T size, DWORD type, DWORD protect)
    let addr = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;

    let kind = ctx.arg_u32(2)?;
    let protect = ctx.arg_u32(3)?;
    let Some(prot) = virtual_page_permissions(protect) else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    allocate_virtual_memory(ctx, addr, size, kind, protect, prot)
}

pub(super) fn virtual_copy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const PAGE_READWRITE: u32 = 4;
    const PAGE_NOCACHE: u32 = 0x200;
    const ERROR_INVALID_ADDRESS: u32 = 487;
    let destination = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    let protection = ctx.arg_u32(3)?;

    // Experimental zero-filled backing for page-aligned uncached mappings
    // of CE 2.11 images. This does not model a physical device.
    if !matches!(ctx.kernel.ce_version, Some((2, 11, _)))
        || source == 0
        || source & 0xfff != 0
        || size == 0
        || size & 0xfff != 0
        || protection != PAGE_READWRITE | PAGE_NOCACHE
    {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let valid_destination = ctx.kernel.heap.virtual_block(destination).is_some_and(
        |(base, reserved_size, committed)| {
            destination & 0xfff == 0
                && destination >= base
                && destination.checked_add(size).is_some_and(|end| {
                    end - base <= reserved_size
                        && (destination / 4096..end / 4096).all(|page| !committed.contains(&page))
                })
        },
    );
    if !valid_destination {
        set_thread_error(ctx, ERROR_INVALID_ADDRESS);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    match allocate_virtual_memory(
        ctx,
        destination,
        size,
        0x1000,
        protection,
        Prot::READ | Prot::WRITE,
    )? {
        DispatchOutcome::ReturnedR0(address) => {
            Ok(DispatchOutcome::ReturnedR0(u32::from(address != 0)))
        }
        outcome => Ok(outcome),
    }
}

fn allocate_virtual_memory(
    ctx: &mut CallCtx<'_>,
    addr: u32,
    size: u32,
    kind: u32,
    protect: u32,
    prot: Prot,
) -> Result<DispatchOutcome, KernelError> {
    if kind & !0x3000 != 0 || kind & 0x3000 == 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let old_block = ctx.kernel.heap.virtual_block(addr);
    let old = old_block.as_ref().map(|b| b.2.clone()).unwrap_or_default();
    let commit = kind & 0x1000 != 0;
    let nearby = if addr == 0
        && prot.contains(Prot::EXEC)
        && ctx.cpu.arch() == pocket_cpu::Arch::Arm
        && ctx.cpu.read_reg(ArmReg::Lr)? < 0x0200_0000
    {
        ctx.kernel.heap.virtual_alloc_in_private_slot(size, commit)
    } else {
        None
    };
    let Some(base) = nearby.or_else(|| {
        ctx.kernel
            .heap
            .virtual_alloc(addr, size, kind & 0x2000 != 0, commit)
    }) else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let (block_base, block_size, committed) = ctx.kernel.heap.virtual_block(base).unwrap();
    let new_reservation = old_block.is_none();
    let new_ranges = virtual_commit_ranges(committed.difference(&old).copied());
    const ZEROES: [u8; 16 * 1024] = [0; 16 * 1024];
    let external = new_reservation && ctx.kernel.heap.external_virtual_block(base);
    let mut mapped_new = false;
    let result = (|| -> Result<(), pocket_cpu::CpuError> {
        if new_reservation {
            if external {
                ctx.cpu.map_region(block_base, block_size, Prot::NONE)?;
                mapped_new = true;
            } else {
                ctx.cpu.protect_region(block_base, block_size, Prot::NONE)?;
            }
        }
        for &(start, bytes) in &new_ranges {
            for offset in (0..bytes).step_by(ZEROES.len()) {
                let count = (bytes - offset).min(ZEROES.len() as u32) as usize;
                ctx.cpu.write_mem(start + offset, &ZEROES[..count])?;
            }
            // One protection change per contiguous commit range.
            ctx.cpu.protect_region(start, bytes, prot)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut rollback_error = None;
        if new_reservation {
            let restored = if external {
                if mapped_new {
                    ctx.cpu.unmap_region(block_base, block_size)
                } else {
                    Ok(())
                }
            } else {
                ctx.cpu.protect_region(block_base, block_size, Prot::ALL)
            };
            match restored {
                Ok(()) => {
                    ctx.kernel.heap.virtual_free(block_base, 0, true);
                }
                Err(error) => rollback_error = Some(error),
            }
        } else {
            for &(start, bytes) in &new_ranges {
                match ctx.cpu.protect_region(start, bytes, Prot::NONE) {
                    Ok(()) => {
                        ctx.kernel.heap.virtual_free(start, bytes, false);
                    }
                    Err(error) => {
                        rollback_error.get_or_insert(error);
                    }
                }
            }
        }
        if let Some(rollback) = rollback_error {
            // Unrepaired regions stay owned until process teardown. Returning
            // them to the free list could reuse addresses with stale protection.
            log::error!("VirtualAlloc failed: {error}; rollback failed: {rollback}");
            return Err(KernelError::SharedState("VirtualAlloc rollback"));
        }
        if matches!(error, pocket_cpu::CpuError::ImageOutOfMemory { .. }) {
            return Err(error.into());
        }
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if new_reservation {
        ctx.kernel
            .heap
            .set_virtual_allocation_protect(block_base, protect);
    }
    for &(start, bytes) in &new_ranges {
        ctx.kernel
            .heap
            .set_virtual_page_protect(start, bytes, protect);
    }
    log::debug!(
        "VirtualAlloc addr=0x{addr:08x} size=0x{size:x} type=0x{kind:x} protect=0x{protect:x} -> 0x{base:08x}, reservation=0x{block_base:08x}+0x{block_size:x}, committed_pages={}",
        committed.len()
    );
    Ok(DispatchOutcome::ReturnedR0(base))
}

pub(super) fn virtual_protect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const PAGE_NOCACHE: u32 = 0x200;
    const ERROR_INVALID_ADDRESS: u32 = 487;
    let address = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    let protect = ctx.arg_u32(2)?;
    let old_protect_out = ctx.arg_u32(3)?;
    // PAGE_NOCACHE is a guest cache policy hint. Retain it for VirtualQuery
    // and subsequent VirtualProtect calls; the CPU backend needs only R/W/X.
    let Some(prot) = virtual_page_permissions(protect & !PAGE_NOCACHE)
        .filter(|&p| p != Prot::NONE || protect & PAGE_NOCACHE == 0)
    else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if size == 0
        || old_protect_out == 0
        || ctx
            .cpu
            .check_guest_access(old_protect_out, 4, Prot::WRITE)
            .is_err()
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    let start = address & !4095;
    let Some(end) = address
        .checked_add(size)
        .and_then(|end| end.checked_add(4095))
        .map(|end| end & !4095)
    else {
        set_thread_error(ctx, ERROR_INVALID_ADDRESS);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };

    // Check the full range before changing any page. The heap tracks
    // commitment separately from CPU mappings, which include reserved pages.
    let mut old_ranges = Vec::new();
    let mut allocation = None;
    let mut page = start;
    while page < end {
        let Some([_, base, _, bytes, 0x1000, old, _]) = ctx.kernel.heap.query_virtual(page) else {
            set_thread_error(ctx, ERROR_INVALID_ADDRESS);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        if allocation.is_some_and(|previous| previous != base) {
            set_thread_error(ctx, ERROR_INVALID_ADDRESS);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        allocation = Some(base);
        let len = bytes.min(end - page);
        old_ranges.push((page, len, old));
        page += len;
    }

    if ctx.cpu.protect_region(start, end - start, prot).is_err() {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // Check the output's original writability above, even when it resides
    // inside the protected range. A host write can still fail on page-in.
    if let Err(error) = ctx
        .cpu
        .write_mem(old_protect_out, &old_ranges[0].2.to_le_bytes())
    {
        for (base, len, old) in old_ranges {
            let old = virtual_page_permissions(old & !PAGE_NOCACHE)
                .expect("committed virtual pages have supported protection");
            ctx.cpu.protect_region(base, len, old)?;
        }
        return Err(error.into());
    }
    ctx.kernel
        .heap
        .set_virtual_page_protect(start, end - start, protect);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn virtual_free(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let address = ctx.arg_u32(0)?;
    if ctx.kernel.mapped_views.containing(address).is_some() {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let size = ctx.arg_u32(1)?;
    let kind = ctx.arg_u32(2)?;
    let Some((base, block_size, _)) = ctx.kernel.heap.virtual_block(address) else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let range = match kind {
        0x8000 if address == base && size == 0 => Some((base, block_size, Prot::ALL)),
        0x4000 if size == 0 && address == base => Some((base, block_size, Prot::NONE)),
        0x4000 if size != 0 => address
            .checked_add(size)
            .and_then(|end| end.checked_add(4095))
            .map(|end| end & !0xfff)
            .filter(|end| *end <= base + block_size)
            .map(|end| (address & !0xfff, end - (address & !0xfff), Prot::NONE)),
        _ => None,
    };
    let Some((start, bytes, prot)) = range else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if kind == 0x8000 && ctx.kernel.heap.external_virtual_block(address) {
        ctx.cpu.unmap_region(start, bytes)?;
    } else {
        ctx.cpu.protect_region(start, bytes, prot)?;
    }
    if !ctx.kernel.heap.virtual_free(address, size, kind == 0x8000) {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    log::debug!(
        "VirtualFree addr=0x{address:08x} size=0x{size:x} type=0x{kind:x} -> success, affected=0x{start:08x}+0x{bytes:x}"
    );
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn malloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let size = ctx.arg_u32(0)?;
    do_alloc(ctx, size)
}

pub(crate) fn operator_new(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let size = ctx.arg_u32(0)?;
    do_alloc_cpp(ctx, size)
}

pub(crate) fn operator_delete(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if ctx.kernel.owns_system_block(pointer) {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    do_free(ctx, pointer);
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn calloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let nmemb = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    do_alloc(ctx, nmemb.saturating_mul(size))
}

pub(super) fn free(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if ctx.kernel.owns_system_block(p) {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // A stale CRT free can otherwise reclaim an unrelated C++ object when
    // the common heap reuses a block (Shift's audio plug-in does this).
    ctx.kernel.heap.free_crt(p);
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn realloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    do_realloc(ctx, p, size)
}

/// Shared allocation path for every alloc-shaped API. The host-side
/// [`pocket_kernel::Heap`] tracks the requested size out of band, so
/// `LocalSize` / `_msize` / `do_free` / `do_realloc` can recover it
/// later without trusting guest memory.
pub(crate) fn do_alloc(ctx: &mut CallCtx<'_>, size: u32) -> Result<DispatchOutcome, KernelError> {
    allocate_zeroed(ctx, size, pocket_kernel::Heap::alloc)
}

/// C++ factories share operator new's mapping/zeroing and ownership policy.
pub(crate) fn do_alloc_cpp(
    ctx: &mut CallCtx<'_>,
    size: u32,
) -> Result<DispatchOutcome, KernelError> {
    allocate_zeroed(ctx, size, pocket_kernel::Heap::alloc_cpp)
}

fn allocate_zeroed(
    ctx: &mut CallCtx<'_>,
    size: u32,
    allocate: fn(&mut pocket_kernel::Heap, u32) -> Option<u32>,
) -> Result<DispatchOutcome, KernelError> {
    let user_ptr = match allocate(&mut ctx.kernel.heap, size) {
        Some(p) => p,
        None => {
            log::warn!("heap exhausted; alloc({size}) failed");
            set_thread_error(ctx, 8);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    // Every allocation is handed back zero-filled, including the ones
    // whose Win32/CRT contract does not promise it (`malloc`,
    // `operator new`, `LocalAlloc` without `LMEM_ZEROINIT`).
    //
    // On a real device the CRT heap grows by committing fresh pages from
    // the kernel, and those pages are zero. A lot of Pocket PC game code
    // quietly depends on that: it allocates a multi-hundred-KB state
    // struct, fills in the fields it cares about, and treats every
    // pointer slot it never touched as NULL. Asphalt 2 3D is one of
    // these - its track loader walks `objects[i]` and calls the
    // destructor plus `operator delete` on every non-NULL entry, so one
    // stale word becomes a wild-pointer free the instant a race starts
    // loading (READ_UNMAPPED at 0xffffffff). Zeroing here is cheaper and
    // more faithful than reproducing WinCE's heap reuse pattern.
    if size > 0 {
        let zeros = vec![0u8; size as usize];
        if let Err(error) = ctx.cpu.write_mem(user_ptr, &zeros) {
            ctx.kernel.heap.free(user_ptr);
            return Err(error.into());
        }
    }
    Ok(DispatchOutcome::ReturnedR0(user_ptr))
}

pub(crate) fn do_free(ctx: &mut CallCtx<'_>, user_ptr: u32) {
    ctx.kernel.heap.free(user_ptr);
}

pub(crate) fn do_realloc(
    ctx: &mut CallCtx<'_>,
    p: u32,
    new_size: u32,
) -> Result<DispatchOutcome, KernelError> {
    if p == 0 {
        return do_alloc(ctx, new_size);
    }
    if ctx.kernel.owns_system_block(p) {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let old_size = match ctx.kernel.heap.msize(p) {
        Some(size) => size,
        None => {
            set_thread_error(ctx, 87);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    if new_size == 0 {
        do_free(ctx, p);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let new_p = match ctx.kernel.heap.alloc(new_size) {
        Some(np) => np,
        None => {
            set_thread_error(ctx, 8);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    let copy_result = (|| {
        // Match the zero-filled allocation policy, including a reused tail.
        ctx.cpu.write_mem(new_p, &vec![0; new_size as usize])?;
        let to_copy = old_size.min(new_size);
        if to_copy > 0 {
            let bytes = ctx.cpu.read_mem(p, to_copy)?;
            ctx.cpu.write_mem(new_p, &bytes)?;
        }
        Ok::<(), pocket_cpu::CpuError>(())
    })();
    if let Err(error) = copy_result {
        do_free(ctx, new_p);
        return Err(error.into());
    }
    do_free(ctx, p);
    Ok(DispatchOutcome::ReturnedR0(new_p))
}

pub(super) fn virtual_query(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let address = ctx.arg_u32(0)?;
    let info = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    if info == 0 || size < 16 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if let Some(words) = ctx.kernel.heap.query_virtual(address) {
        if size < 28 || ctx.cpu.check_guest_access(info, 28, Prot::WRITE).is_err() {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        ctx.cpu.write_mem(info, &bytes)?;
        return Ok(DispatchOutcome::ReturnedR0(28));
    }
    if let Some((base, view)) = ctx.kernel.mapped_views.containing(address) {
        if size < 28 || ctx.cpu.check_guest_access(info, 28, Prot::WRITE).is_err() {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let page = address & !4095;
        let protect: u32 = if view.prot.contains(Prot::WRITE) {
            4
        } else {
            2
        };
        let allocation_protect: u32 = if view.object.writable { 4 } else { 2 };
        let words = [
            page,
            base,
            allocation_protect,
            base + view.mapped_len - page,
            0x1000,
            protect,
            0x40000,
        ];
        let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        ctx.cpu.write_mem(info, &bytes)?;
        return Ok(DispatchOutcome::ReturnedR0(28));
    }
    let (base, region_size, state, protect, kind): (u32, u32, u32, u32, u32) =
        if address < 0x0001_0000 {
            (0, 0x0001_0000, 0x0001_0000, 0, 0)
        } else if address < 0x0010_0000 {
            (0x0001_0000, 0x000f_0000, 0x0000_1000, 0x20, 0x0002_0000)
        } else {
            (address & !0x000f_ffff, 0x0010_0000, 0x0001_0000, 0, 0)
        };
    let mut buf = vec![0u8; size.min(48) as usize];
    buf[0..4].copy_from_slice(&base.to_le_bytes());
    buf[4..8].copy_from_slice(&base.to_le_bytes());
    buf[8..12].copy_from_slice(&protect.to_le_bytes());
    buf[12..16].copy_from_slice(&region_size.to_le_bytes());
    if buf.len() >= 20 {
        buf[16..20].copy_from_slice(&state.to_le_bytes());
    }
    if buf.len() >= 24 {
        buf[20..24].copy_from_slice(&protect.to_le_bytes());
    }
    if buf.len() >= 28 {
        buf[24..28].copy_from_slice(&kind.to_le_bytes());
    }
    ctx.cpu.write_mem(info, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(buf.len() as u32))
}

pub(super) fn crt_set_new_mode(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let next = ctx.arg_u32(0)?;
    if next > 1 {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let previous = std::mem::replace(&mut ctx.kernel.crt_new_mode, next);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn crt_set_new_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let next = ctx.arg_u32(0)?;
    let previous = std::mem::replace(&mut ctx.kernel.crt_new_handler, next);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn cpp_set_new_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let next = ctx.arg_u32(0)?;
    let previous = std::mem::replace(&mut ctx.kernel.cpp_new_handler, next);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn crt_query_new_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(ctx.kernel.crt_new_handler))
}

pub(super) fn is_bad_read_ptr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    is_bad_pointer(ctx, Prot::READ)
}

pub(super) fn is_bad_write_ptr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    is_bad_pointer(ctx, Prot::WRITE)
}

fn is_bad_pointer(ctx: &mut CallCtx<'_>, access: Prot) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    Ok(DispatchOutcome::ReturnedR0(u32::from(
        size != 0 && !crate::guest_memory::access(ctx, p, size, access)?,
    )))
}
