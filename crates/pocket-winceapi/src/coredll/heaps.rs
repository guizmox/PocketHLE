//! WinCE heap handles. The process handle remains stable for existing saves.
use super::*;

pub(crate) const FAKE_PROCESS_HEAP: u32 = 0x4242_4242;
const IN_PLACE_ONLY: u32 = 0x10;

fn failure(ctx: &mut CallCtx<'_>, error: u32, value: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(value))
}

pub(super) fn get_process_heap(_: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(FAKE_PROCESS_HEAP))
}

pub(super) fn heap_create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let initial = ctx.arg_u32(1)?;
    let limit = ctx.arg_u32(2)?;
    if limit != 0 && initial > limit {
        return failure(ctx, 87, 0);
    }
    match ctx.kernel.heap.create_private_heap(initial, limit) {
        Some(handle) => Ok(DispatchOutcome::ReturnedR0(handle)),
        None => failure(ctx, 8, 0),
    }
}

pub(super) fn heap_destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if !ctx.kernel.heap.destroy_private_heap(handle) {
        return failure(ctx, 6, 0);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn valid(ctx: &CallCtx<'_>, handle: u32) -> bool {
    handle == FAKE_PROCESS_HEAP || ctx.kernel.heap.has_private_heap(handle)
}

fn size_of_block(ctx: &CallCtx<'_>, handle: u32, p: u32) -> Option<u32> {
    if handle == FAKE_PROCESS_HEAP {
        ctx.kernel.heap.msize(p)
    } else {
        ctx.kernel.heap.private_size(handle, p)
    }
}

pub(super) fn heap_size(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(2)?;
    match size_of_block(ctx, handle, p) {
        Some(size) => Ok(DispatchOutcome::ReturnedR0(size)),
        None => failure(ctx, 87, u32::MAX),
    }
}

pub(super) fn heap_validate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(2)?;
    if !valid(ctx, handle) || (p != 0 && size_of_block(ctx, handle, p).is_none()) {
        return failure(ctx, 87, 0);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn heap_free(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(2)?;
    if !valid(ctx, handle) {
        return failure(ctx, 87, 0);
    }
    if p != 0 {
        if handle == FAKE_PROCESS_HEAP {
            if ctx.kernel.heap.msize(p).is_none() || ctx.kernel.owns_system_block(p) {
                return failure(ctx, 87, 0);
            }
            do_free(ctx, p);
        } else if !ctx.kernel.heap.free_private(handle, p) {
            return failure(ctx, 87, 0);
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn heap_alloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(2)?;
    if handle == FAKE_PROCESS_HEAP {
        return do_alloc(ctx, size);
    }
    private_resize(ctx, handle, None, size, false)
}

pub(super) fn heap_realloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    let p = ctx.arg_u32(2)?;
    let size = ctx.arg_u32(3)?;
    if handle == FAKE_PROCESS_HEAP {
        // Preserve the established CRT/null/zero-size paths. A nonzero
        // in-place request must never fall back to allocate/copy/free.
        if flags & IN_PLACE_ONLY == 0 || p == 0 || size == 0 {
            return do_realloc(ctx, p, size);
        }
        if ctx.kernel.owns_system_block(p) || ctx.kernel.heap.msize(p).is_none() {
            return failure(ctx, 87, 0);
        }
        let cpu = &mut *ctx.cpu;
        let result = ctx
            .kernel
            .heap
            .resize_process_in_place(p, size, |ptr, previous| {
                zero_tail(cpu, ptr, previous, size)
            })?;
        return match result {
            Some(ptr) => Ok(DispatchOutcome::ReturnedR0(ptr)),
            None => failure(ctx, 8, 0),
        };
    }
    private_resize(ctx, handle, Some(p), size, flags & IN_PLACE_ONLY != 0)
}

const CHUNK: u32 = 4096;

pub(super) fn zero_tail(
    cpu: &mut dyn pocket_cpu::Cpu,
    p: u32,
    start: u32,
    size: u32,
) -> Result<(), pocket_cpu::CpuError> {
    for at in (start..size).step_by(CHUNK as usize) {
        let count = (size - at).min(CHUNK) as usize;
        cpu.write_mem(p + at, &[0; CHUNK as usize][..count])?;
    }
    Ok(())
}

// The allocator keeps the old block live until all writes succeed.
pub(super) fn initialize_block(
    cpu: &mut dyn pocket_cpu::Cpu,
    p: u32,
    old: Option<u32>,
    previous: u32,
    size: u32,
) -> Result<(), pocket_cpu::CpuError> {
    let copied = previous.min(size);
    if let Some(from) = old.filter(|&from| from != p) {
        let mut buffer = [0; CHUNK as usize];
        for at in (0..copied).step_by(CHUNK as usize) {
            let bytes = &mut buffer[..(copied - at).min(CHUNK) as usize];
            cpu.read_mem_into(from + at, bytes)?;
            cpu.write_mem(p + at, bytes)?;
        }
    }
    zero_tail(cpu, p, copied, size)
}

fn private_resize(
    ctx: &mut CallCtx<'_>,
    handle: u32,
    old: Option<u32>,
    size: u32,
    in_place: bool,
) -> Result<DispatchOutcome, KernelError> {
    if !ctx.kernel.heap.has_private_heap(handle)
        || old.is_some_and(|p| ctx.kernel.heap.private_size(handle, p).is_none())
    {
        return failure(ctx, 87, 0);
    }
    let cpu = &mut *ctx.cpu;
    let result = ctx
        .kernel
        .heap
        .resize_private(handle, old, size, in_place, |p, previous| {
            initialize_block(cpu, p, old, previous, size)
        })?;
    match result {
        Some(p) => Ok(DispatchOutcome::ReturnedR0(p)),
        None => failure(ctx, 8, 0),
    }
}

#[cfg(test)]
mod tests {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::{Cpu, Prot};
    use pocket_kernel::DispatchOutcome;

    #[test]
    fn process_realloc_in_place_preserves_the_original_on_failure() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.map_region(k.heap.base(), 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        macro_rules! invoke {
            ($name:literal,$args:expr) => {{
                let DispatchOutcome::ReturnedR0(v) =
                    call(&mut cpu, &mut k, &mut d, "coredll.dll", $name, &$args)
                else {
                    panic!("unexpected handler outcome")
                };
                v
            }};
        }
        let h = invoke!("GetProcessHeap", []);
        let p = invoke!("HeapAlloc", [h, 0, 16]);
        let guard = invoke!("HeapAlloc", [h, 0, 32]);
        assert_ne!(p, 0);
        assert_ne!(guard, 0);
        cpu.write_mem(p, &[0x5a; 16]).unwrap();
        cpu.write_mem(guard, &[0xbb; 32]).unwrap();
        let free = k.heap.free_bytes();
        assert_eq!(invoke!("HeapReAlloc", [h, 0x10, p, 128]), 0);
        assert_eq!(k.last_error(), 8);
        assert_eq!(k.heap.free_bytes(), free);
        assert_eq!(invoke!("HeapSize", [h, 0, p]), 16);
        assert_eq!(cpu.read_mem(p, 16).unwrap(), [0x5a; 16]);
        assert_eq!(cpu.read_mem(guard, 32).unwrap(), [0xbb; 32]);
        assert_eq!(invoke!("HeapFree", [h, 0, guard]), 1);
        assert_eq!(invoke!("HeapReAlloc", [h, 0x18, p, 8192]), p);
        assert_eq!(cpu.read_mem(p, 16).unwrap(), [0x5a; 16]);
        assert!(cpu.read_mem(p + 16, 8176).unwrap().iter().all(|&b| b == 0));
        assert_eq!(invoke!("HeapReAlloc", [h, 0x10, p, 8]), p);
        assert_eq!(invoke!("HeapSize", [h, 0, p]), 8);
        assert_eq!(invoke!("HeapFree", [h, 0, p]), 1);
    }

    #[test]
    fn private_heap_dispatch_rejects_foreign_and_destroyed_handles() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(kernel.heap.base(), 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        macro_rules! invoke {
            ($name:literal,$($arg:expr),*) => {{
                let DispatchOutcome::ReturnedR0(v)=call(&mut cpu,&mut kernel,&mut dispatcher,"coredll.dll",$name,&[$($arg),*]) else {panic!("unexpected handler outcome")};
                v
            }};
        }
        let free = kernel.heap.free_bytes();
        let process = invoke!("GetProcessHeap",);
        let a = invoke!("HeapCreate", 0, 0, 8192);
        let b = invoke!("HeapCreate", 0, 0, 0);
        assert_ne!(a, process);
        assert_ne!(a, b);
        assert_eq!(invoke!("HeapCreate", 0, 10, 9), 0);
        let p = invoke!("HeapAlloc", a, 8, 16);
        assert_ne!(p, 0);
        cpu.write_mem(p, &[0x5a; 16]).unwrap();
        let q = invoke!("HeapAlloc", b, 0, 32);
        assert_eq!(invoke!("HeapReAlloc", a, 0x10, p, 64), 0);
        assert_eq!(invoke!("HeapReAlloc", a, 0, p, 8193), 0);
        assert_eq!(invoke!("HeapSize", a, 0, p), 16);
        for foreign in [b, process, 0x1234] {
            assert_eq!(invoke!("HeapFree", foreign, 0, p), 0);
            assert_eq!(invoke!("HeapSize", foreign, 0, p), u32::MAX);
            assert_eq!(invoke!("HeapReAlloc", foreign, 0, p, 4), 0);
            assert_eq!(invoke!("HeapValidate", foreign, 0, p), 0);
        }
        assert_eq!(invoke!("LocalFree", p), p);
        assert_eq!(invoke!("HeapValidate", a, 0, p), 1);
        let moved = invoke!("HeapReAlloc", a, 8, p, 8192);
        assert_ne!(moved, 0);
        assert_ne!(moved, p);
        assert_eq!(cpu.read_mem(moved, 16).unwrap(), [0x5a; 16]);
        assert!(cpu
            .read_mem(moved + 16, 8192 - 16)
            .unwrap()
            .iter()
            .all(|&v| v == 0));
        assert_eq!(invoke!("HeapDestroy", process), 0);
        assert_eq!(invoke!("HeapDestroy", a), 1);
        assert_eq!(invoke!("HeapDestroy", a), 0);
        assert_eq!(invoke!("HeapAlloc", a, 0, 1), 0);
        assert_eq!(invoke!("HeapValidate", a, 0, 0), 0);
        assert_eq!(invoke!("HeapSize", b, 0, q), 32);
        assert_eq!(invoke!("HeapFree", b, 0, q), 1);
        assert_eq!(invoke!("HeapFree", b, 0, q), 0);
        assert_eq!(invoke!("HeapDestroy", b), 1);
        assert_eq!(kernel.heap.free_bytes(), free);
    }
}
