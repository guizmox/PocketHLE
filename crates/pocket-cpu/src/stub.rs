//! In-process software-only CPU stub.
//!
//! It does not interpret any instructions. Memory and registers are
//! tracked so that loader / kernel layers can be unit-tested without
//! pulling in `unicorn-engine`.

use std::collections::BTreeMap;

use crate::{regs::ArmReg, Arch, Cpu, CpuError, Prot, StopReason};

/// Per-page state. A page is `0x1000` bytes.
#[derive(Debug, Default, Clone)]
struct Page {
    bytes: Vec<u8>,
    shared: Option<(std::sync::Arc<crate::shared_memory::SharedRegion>, u32)>,
    prot: Prot,
}

const PAGE_SIZE: u32 = 0x1000;

#[derive(Default)]
pub struct StubCpu {
    pages: BTreeMap<u32, Page>,
    images: crate::image_pages::ImagePages,
    regs: [u32; 17],
    fpscr: u32,
    nonvolatile_vfp: [u64; 8],
    hooks: Vec<u32>,
    /// Inclusive stop-on-execute ranges from [`Cpu::add_code_hook_range`].
    /// The stub never interprets instructions, so these are only
    /// recorded so loader tests can assert that the thunk pool was
    /// covered.
    hook_ranges: Vec<(u32, u32)>,
    stop_requested: bool,
}

impl StubCpu {
    fn page_in(&mut self, va: u32, len: u32) -> Result<(), CpuError> {
        for address in crate::image_pages::ImagePages::range(va, len)? {
            if let Some(image) = self.images.pages.get_mut(&address) {
                if image.resident {
                    continue;
                }
                if !image.budget.acquire() {
                    return Err(CpuError::ImageOutOfMemory { va: address });
                }
                let mut bytes = vec![0; 4096];
                bytes[..image.bytes.len()].copy_from_slice(&image.bytes);
                self.pages.insert(
                    address,
                    Page {
                        bytes,
                        shared: None,
                        prot: image.prot,
                    },
                );
                image.resident = true;
                image.bytes = Vec::new();
            }
        }
        Ok(())
    }

    pub fn new() -> Self {
        Self::default()
    }
}

impl Cpu for StubCpu {
    fn read_fpscr(&mut self) -> Result<u32, CpuError> {
        Ok(self.fpscr)
    }
    fn read_nonvolatile_vfp(&mut self) -> Result<[u64; 8], CpuError> {
        Ok(self.nonvolatile_vfp)
    }
    fn write_nonvolatile_vfp(&mut self, values: &[u64; 8]) -> Result<(), CpuError> {
        self.nonvolatile_vfp = *values;
        Ok(())
    }
    fn write_fpscr(&mut self, value: u32) -> Result<(), CpuError> {
        self.fpscr = value;
        Ok(())
    }
    fn arch(&self) -> Arch {
        Arch::Arm
    }

    fn supports_image_paging(&self) -> bool {
        true
    }

    fn map_image_region(
        &mut self,
        va: u32,
        size: u32,
        prot: Prot,
        bytes: &[u8],
        budget: std::sync::Arc<dyn crate::image_pages::ImagePageBudget>,
    ) -> Result<bool, CpuError> {
        let end = va
            .checked_add(size)
            .ok_or(CpuError::BadMemory { va, size })?;
        if (va..end)
            .step_by(4096)
            .any(|page| self.pages.contains_key(&page))
        {
            return Err(CpuError::BadMemory { va, size });
        }
        self.images.reserve(va, size, prot, bytes, budget)?;
        Ok(true)
    }
    fn map_region(&mut self, va: u32, size: u32, prot: Prot) -> Result<(), CpuError> {
        if self
            .images
            .pages
            .range(va..va.saturating_add(size))
            .next()
            .is_some()
        {
            return Err(CpuError::BadMemory { va, size });
        }
        let mut p = va & !(PAGE_SIZE - 1);
        let end = va.saturating_add(size);
        while p < end {
            self.pages.entry(p).or_insert_with(|| Page {
                bytes: vec![0; PAGE_SIZE as usize],
                shared: None,
                prot,
            });
            p = p.saturating_add(PAGE_SIZE);
            if p == 0 {
                break; // wraparound
            }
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
        if (va..va + size)
            .step_by(4096)
            .any(|p| self.pages.contains_key(&p) || self.images.pages.contains_key(&p))
        {
            return Err(CpuError::BadMemory { va, size });
        }
        for p in (va..va + size).step_by(4096) {
            self.pages.insert(
                p,
                Page {
                    bytes: Vec::new(),
                    prot,
                    shared: Some((region.clone(), offset + p - va)),
                },
            );
        }
        Ok(())
    }
    fn unmap_region(&mut self, va: u32, size: u32) -> Result<(), CpuError> {
        let end = va
            .checked_add(size)
            .ok_or(CpuError::BadMemory { va, size })?;
        if size == 0
            || !va.is_multiple_of(PAGE_SIZE)
            || !size.is_multiple_of(PAGE_SIZE)
            || (va..end)
                .step_by(PAGE_SIZE as usize)
                .any(|p| !self.pages.contains_key(&p) && !self.images.pages.contains_key(&p))
        {
            return Err(CpuError::BadMemory { va, size });
        }
        for page in (va..end).step_by(PAGE_SIZE as usize) {
            self.pages.remove(&page);
            self.images.pages.remove(&page);
        }
        self.hooks.retain(|&address| address < va || address >= end);
        self.hook_ranges.retain(|&(lo, hi)| lo < va || hi >= end);
        Ok(())
    }
    fn protect_region(&mut self, va: u32, size: u32, prot: Prot) -> Result<(), CpuError> {
        if prot.contains(Prot::WRITE)
            && self
                .pages
                .range((va & !4095)..va.saturating_add(size))
                .any(|(_, p)| p.shared.as_ref().is_some_and(|(r, _)| !r.memory.writable()))
        {
            return Err(CpuError::BadMemory { va, size });
        }

        self.page_in(va, size)?;
        let end = va
            .checked_add(size)
            .ok_or(CpuError::BadMemory { va, size })?;
        if !va.is_multiple_of(PAGE_SIZE) || !size.is_multiple_of(PAGE_SIZE) {
            return Err(CpuError::BadMemory { va, size });
        }
        for page in (va..end).step_by(PAGE_SIZE as usize) {
            if !self.pages.contains_key(&page) {
                return Err(CpuError::BadMemory { va, size });
            }
        }
        for page in (va..end).step_by(PAGE_SIZE as usize) {
            self.pages.get_mut(&page).unwrap().prot = prot;
        }
        Ok(())
    }

    fn check_guest_access(&self, va: u32, len: u32, required: Prot) -> Result<(), CpuError> {
        for address in crate::image_pages::ImagePages::range(va, len)? {
            let prot = self
                .pages
                .get(&address)
                .map(|p| p.prot)
                .or_else(|| self.images.pages.get(&address).map(|p| p.prot));
            if !prot.is_some_and(|p| p.contains(required)) {
                return Err(CpuError::BadMemory { va, size: len });
            }
        }
        Ok(())
    }
    fn prepare_guest_write(&mut self, va: u32, len: u32) -> Result<(), CpuError> {
        self.check_guest_access(va, len, Prot::WRITE)?;
        self.page_in(va, len)
    }
    fn write_mem(&mut self, va: u32, data: &[u8]) -> Result<(), CpuError> {
        let size =
            u32::try_from(data.len()).map_err(|_| CpuError::BadMemory { va, size: u32::MAX })?;
        // Host writes bypass guest permissions, but cannot cross a hole or
        // write through a read-only host mapping, even after a valid prefix.
        self.check_guest_access(va, size, Prot::empty())?;
        for address in crate::image_pages::ImagePages::range(va, size)? {
            if let Some((region, _)) = self.pages.get(&address).and_then(|p| p.shared.as_ref()) {
                if !region.memory.writable() {
                    return Err(CpuError::BadMemory { va, size });
                }
            }
        }
        self.page_in(va, size)?;
        let mut cur = va;
        for byte in data {
            let page_va = cur & !(PAGE_SIZE - 1);
            let page = self
                .pages
                .get_mut(&page_va)
                .ok_or(CpuError::BadMemory { va: cur, size: 1 })?;
            let off = (cur - page_va) as usize;
            if let Some((region, offset)) = &page.shared {
                unsafe {
                    region.memory.write(*offset + off as u32, &[*byte])?;
                }
            } else {
                page.bytes[off] = *byte;
            }
            cur = cur.wrapping_add(1);
        }
        Ok(())
    }

    fn read_mem(&mut self, va: u32, len: u32) -> Result<Vec<u8>, CpuError> {
        self.check_guest_access(va, len, Prot::empty())?;
        self.page_in(va, len)?;
        let mut out = Vec::with_capacity(len as usize);
        for i in 0..len {
            let cur = va.wrapping_add(i);
            let page_va = cur & !(PAGE_SIZE - 1);
            let page = self
                .pages
                .get(&page_va)
                .ok_or(CpuError::BadMemory { va: cur, size: 1 })?;
            if let Some((region, offset)) = &page.shared {
                let mut byte = [0];
                unsafe {
                    region.memory.read(*offset + (cur - page_va), &mut byte)?;
                }
                out.push(byte[0]);
            } else {
                out.push(page.bytes[(cur - page_va) as usize]);
            }
        }
        Ok(out)
    }

    fn read_reg(&mut self, reg: ArmReg) -> Result<u32, CpuError> {
        Ok(self.regs[reg as usize])
    }

    fn write_reg(&mut self, reg: ArmReg, value: u32) -> Result<(), CpuError> {
        self.regs[reg as usize] = value;
        Ok(())
    }

    fn add_code_hook(&mut self, va: u32) -> Result<(), CpuError> {
        self.hooks.push(va);
        Ok(())
    }

    fn add_code_hook_range(&mut self, lo: u32, hi: u32) -> Result<(), CpuError> {
        self.hook_ranges.push((lo, hi));
        Ok(())
    }
    fn add_instruction_hook(&mut self, va: u32) -> Result<(), CpuError> {
        self.add_code_hook(va)
    }

    fn run_until_hook(
        &mut self,
        start_va: u32,
        _max_instructions: u64,
    ) -> Result<StopReason, CpuError> {
        // The stub doesn't interpret instructions; instead it pretends
        // we executed straight to the first registered hook (if any)
        // so that loader-level integration tests can still flow.
        self.regs[ArmReg::Pc as usize] = start_va;
        // A ranged hook stands for every slot inside it, so its low
        // bound is the first hook of that range. Ranges and single
        // addresses are both registered by the loader, so pick
        // whichever came first to keep the pre-range behaviour.
        let first = self
            .hooks
            .first()
            .copied()
            .into_iter()
            .chain(self.hook_ranges.first().map(|&(lo, _)| lo))
            .min();
        if let Some(h) = first {
            self.regs[ArmReg::Pc as usize] = h;
            return Ok(StopReason::Hook(h));
        }
        Ok(StopReason::InstructionLimit)
    }

    fn request_stop(&mut self) {
        self.stop_requested = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_six_argument_reader_uses_only_the_required_stack_words() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x4000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::Sp, 0x4ff8).unwrap();
        for index in 0..4 {
            cpu.write_arg(index, u32::from(index) + 1).unwrap();
        }
        cpu.write_mem(0x4ff8, &[5, 0, 0, 0, 6, 0, 0, 0]).unwrap();
        assert_eq!(cpu.read_args6().unwrap(), [1, 2, 3, 4, 5, 6]);
        cpu.write_reg(ArmReg::Sp, 0x4ffc).unwrap();
        assert!(cpu.read_args6().is_err());
    }

    #[test]
    fn unmapping_is_atomic_and_reuse_drops_old_code_hooks() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x2000, Prot::ALL).unwrap();
        cpu.write_mem(0x1000, &[7]).unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        assert!(cpu.unmap_region(0x1000, 0x3000).is_err());
        assert_eq!(cpu.read_mem(0x1000, 1).unwrap(), vec![7]);
        cpu.unmap_region(0x1000, 0x1000).unwrap();
        assert!(cpu.read_mem(0x1000, 1).is_err());
        assert!(cpu.read_mem(0x2000, 1).is_ok());
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        assert_eq!(cpu.read_mem(0x1000, 1).unwrap(), vec![0]);
        assert_eq!(
            cpu.run_until_hook(0x1000, 1).unwrap(),
            StopReason::InstructionLimit
        );
    }

    #[test]
    fn missing_page_does_not_change_the_mapped_prefix() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, PAGE_SIZE, Prot::READ).unwrap();
        cpu.write_mem(0x1fff, &[7]).unwrap();
        assert!(cpu.write_mem(0x1fff, &[8, 9]).is_err());
        assert_eq!(cpu.read_mem(0x1fff, 1).unwrap(), [7]);
        let mut scratch = Vec::new();
        assert!(cpu.fill_mem(0x1fff, 0, 0x40000, &mut scratch).is_err());
        assert!(scratch.is_empty());
        assert_eq!(cpu.read_mem(0x1fff, 1).unwrap(), [7]);
    }

    #[test]
    fn map_write_read() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1234, &[1, 2, 3]).unwrap();
        let v = cpu.read_mem(0x1234, 3).unwrap();
        assert_eq!(v, vec![1, 2, 3]);
    }

    #[test]
    fn registers_round_trip() {
        let mut cpu = StubCpu::new();
        cpu.write_reg(ArmReg::R0, 0xdead_beef).unwrap();
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0xdead_beef);
    }
}
