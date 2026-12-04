//! Cooperative execution contexts. Fiber identity and stacks belong to the
//! process; TLS, handles, and scheduling continue to belong to the running thread.
use crate::{Heap, HeapSnapshot, KernelError, ScheduleSnapshot};
use pocket_cpu::{Cpu, Prot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const IDENTITY_BYTES: u32 = 8;
pub const LIMIT: usize = 4096;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Context {
    pub registers: [u32; 17],
    pub fpscr: u32,
    pub nonvolatile_vfp: [u64; 8],
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum Stack {
    Arena { base: u32, size: u32 },
    Mapping { base: u32, size: u32 },
    Allocation { pointer: u32, size: u32 },
}
impl Stack {
    pub fn bounds(self) -> (u32, u32) {
        match self {
            Self::Arena { base, size } | Self::Mapping { base, size } => (base, size),
            Self::Allocation { pointer, size } => (pointer, size),
        }
    }
    pub fn release(self, heap: &mut Heap, cpu: &mut dyn Cpu) -> Result<(), KernelError> {
        match self {
            Self::Arena { base, size } => heap.release_arena_region(base, size),
            Self::Mapping { base, size } => {
                cpu.unmap_region(base, size)?;
                heap.release_resident(base, size);
            }
            Self::Allocation { pointer, .. } => heap.free(pointer),
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fiber {
    pub parameter: u32,
    pub context: Option<Context>,
    pub stack: Option<Stack>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    /// Executable's selected stack reservation, set by the shared PE loader.
    pub default_stack_size: u32,
    pub objects: BTreeMap<u32, Fiber>,
    pub active: BTreeMap<usize, u32>,
}
impl State {
    pub fn delete(
        &mut self,
        heap: &mut Heap,
        cpu: &mut dyn Cpu,
        identity: u32,
    ) -> Result<(), KernelError> {
        if let Some(fiber) = self.objects.get(&identity) {
            if let Some(stack) = fiber.stack {
                stack.release(heap, cpu)?;
            }
            heap.free(identity);
            self.objects.remove(&identity);
        }
        Ok(())
    }
    /// Thread termination retires its selected fiber. Inactive fibers remain
    /// process-owned and can still be selected by another surviving thread.
    pub fn retire(
        &mut self,
        heap: &mut Heap,
        cpu: &mut dyn Cpu,
        finished: impl Fn(usize) -> bool,
        process_finished: bool,
    ) -> Result<(), KernelError> {
        let doomed: BTreeSet<_> = if process_finished {
            self.objects.keys().copied().collect()
        } else {
            self.active
                .iter()
                .filter_map(|(&thread, &fiber)| finished(thread).then_some(fiber))
                .collect()
        };
        for fiber in doomed {
            self.delete(heap, cpu, fiber)?;
            self.active.retain(|_, value| *value != fiber);
        }
        Ok(())
    }
    pub fn validate(&self, heap: &HeapSnapshot, schedule: &ScheduleSnapshot) -> Result<(), String> {
        let invalid = || "Invalid saved fiber ownership or context".to_string();
        if self.objects.len() > LIMIT || self.default_stack_size > 64 * 1024 * 1024 {
            return Err(invalid());
        }
        let mut selected = BTreeSet::new();
        for (&thread, &pointer) in &self.active {
            if !schedule.contains_thread(thread)
                || !self.objects.contains_key(&pointer)
                || !selected.insert(pointer)
            {
                return Err(invalid());
            }
        }
        let mut stacks = Vec::new();
        for (&pointer, fiber) in &self.objects {
            if !heap.has_allocation(pointer, IDENTITY_BYTES)
                || selected.contains(&pointer) == fiber.context.is_some()
            {
                return Err(invalid());
            }
            if let Some(stack) = fiber.stack {
                let (base, size) = stack.bounds();
                if size == 0 || base.checked_add(size).is_none() {
                    return Err(invalid());
                }
                match stack {
                    Stack::Allocation { .. } if !heap.has_allocation(base, size) => {
                        return Err(invalid())
                    }
                    Stack::Arena { .. } if !heap.has_resident_region(base, size) => {
                        return Err(invalid())
                    }
                    Stack::Mapping { .. } if base & 0xfff != 0 || size & 0xfff != 0 => {
                        return Err(invalid())
                    }
                    _ => (),
                }
                if let Some(context) = &fiber.context {
                    if context.registers[13] < base || context.registers[13] > base + size {
                        return Err(invalid());
                    }
                }
                stacks.push((base, size));
            }
            if let Some(context) = &fiber.context {
                if context.registers[15] == 0 || context.registers[13] & 3 != 0 {
                    return Err(invalid());
                }
            }
        }
        stacks.sort_unstable();
        if stacks
            .windows(2)
            .any(|pair| pair[0].0 + pair[0].1 > pair[1].0)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

/// Prefer the same slot-zero arena used by thread stacks. The ordinary heap
/// supplies a bounded, accounted fallback without a second virtual allocator.
pub fn allocate_stack(
    heap: &mut Heap,
    cpu: &mut dyn Cpu,
    requested: u32,
) -> Result<Option<Stack>, KernelError> {
    let size = if requested == 0 {
        crate::DEFAULT_STACK_SIZE
    } else {
        requested
    };
    let Some(size) = size
        .checked_add(4095)
        .map(|size| size & !4095)
        .and_then(|size| size.checked_add(0x2000))
    else {
        return Ok(None);
    };
    if size > 64 * 1024 * 1024 {
        return Ok(None);
    }
    let stack = if let Some(base) = heap.reserve_stack(size) {
        Stack::Arena { base, size }
    } else if let Some(pointer) = heap.alloc(size) {
        Stack::Allocation { pointer, size }
    } else {
        return Ok(None);
    };
    let (base, size) = stack.bounds();
    if let Err(error) = cpu
        .check_guest_access(base, size, Prot::READ | Prot::WRITE)
        .and_then(|_| cpu.write_mem(base, &vec![0; size as usize]))
    {
        stack.release(heap, cpu)?;
        return Err(error.into());
    }
    Ok(Some(stack))
}
