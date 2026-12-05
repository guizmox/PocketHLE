use crate::{guest_memory, CallCtx, DispatchOutcome, KernelError, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::ce_runtime::ProbeCallerBuffer;

const ARG_IN: u32 = 4;
const ARG_OUT: u32 = 8;
const MARSHAL_FORCE_ALIAS: u32 = 0x8000_0000;
const INVALID_ARG: u32 = 0x8007_0057;
const ACCESS_DENIED: u32 = 0x8007_0005;
const OUT_OF_MEMORY: u32 = 0x8007_000e;

pub(super) fn register(dispatch: &mut WinCeDispatcher) {
    dispatch.register_handler("coredll.dll", "CeAllocDuplicateBuffer", allocate_duplicate);
    dispatch.register_handler("coredll.dll", "CeFreeDuplicateBuffer", free_duplicate);
    dispatch.register_handler("coredll.dll", "CeAllocAsynchronousBuffer", allocate_async);
    dispatch.register_handler("coredll.dll", "CeFreeAsynchronousBuffer", free_async);
}

fn allocate(ctx: &mut CallCtx<'_>, asynchronous: bool) -> Result<DispatchOutcome, KernelError> {
    let output = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    let alias = asynchronous && flags & MARSHAL_FORCE_ALIAS != 0;
    let direction = if alias {
        flags & !MARSHAL_FORCE_ALIAS
    } else {
        flags
    };
    if output == 0 || source == 0 || size == 0 || !matches!(direction, 4 | 8 | 12) {
        return Ok(DispatchOutcome::ReturnedR0(INVALID_ARG));
    }
    let mut protection = Prot::empty();
    if flags & ARG_IN != 0 {
        protection |= Prot::READ;
    }
    if flags & ARG_OUT != 0 {
        protection |= Prot::WRITE;
    }
    if !guest_memory::access(ctx, output, 4, Prot::WRITE)?
        || !guest_memory::access(ctx, source, size, protection)?
    {
        return Ok(DispatchOutcome::ReturnedR0(ACCESS_DENIED));
    }
    if alias {
        // The CE6 provider and client execute in the same guest address space.
        // Preserve immediate visibility for a forced alias instead of copying
        // the buffer back on release.
        let aliases = &mut ctx.kernel.ce_runtime.probe_caller_aliases;
        let key = (source, size, flags);
        let Some(count) = aliases
            .get(&key)
            .copied()
            .unwrap_or_default()
            .checked_add(1)
        else {
            return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
        };
        ctx.cpu.write_mem(output, &source.to_le_bytes())?;
        aliases.insert(key, count);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // A mapped asynchronous buffer retains its contents independently of
    // direction. The probe uses owned storage and preserves those bytes.
    let preserve =
        flags & ARG_IN != 0 || asynchronous && guest_memory::access(ctx, source, size, Prot::READ)?;
    let Some(address) = ctx.kernel.heap.alloc(size) else {
        return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
    };
    let copy = (|| -> Result<(), KernelError> {
        transfer(ctx, address, preserve.then_some(source), size)?;
        ctx.cpu.write_mem(output, &address.to_le_bytes())?;
        Ok(())
    })();
    if let Err(error) = copy {
        ctx.kernel.heap.free(address);
        return Err(error);
    }
    let record = ProbeCallerBuffer {
        source,
        size,
        flags,
        asynchronous,
    };
    ctx.kernel
        .ce_runtime
        .probe_caller_buffers
        .insert(address, record);
    log::debug!("Caller buffer mapped {source:#x} -> {address:#x}, {size} bytes, flags={flags}");
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn free(ctx: &mut CallCtx<'_>, asynchronous: bool) -> Result<DispatchOutcome, KernelError> {
    let address = ctx.arg_u32(0)?;
    let request = ProbeCallerBuffer {
        source: ctx.arg_u32(1)?,
        size: ctx.arg_u32(2)?,
        flags: ctx.arg_u32(3)?,
        asynchronous,
    };
    if asynchronous && request.flags & MARSHAL_FORCE_ALIAS != 0 {
        // The CE6 alias release identifies the mapping by its returned
        // address. The caller pointer must be non-null, but it may be a
        // sentinel since no data is copied back for an alias.
        if request.source == 0 {
            return Ok(DispatchOutcome::ReturnedR0(INVALID_ARG));
        }
        let aliases = &mut ctx.kernel.ce_runtime.probe_caller_aliases;
        let key = (address, request.size, request.flags);
        let Some(count) = aliases.get(&key).copied() else {
            return Ok(DispatchOutcome::ReturnedR0(INVALID_ARG));
        };
        if count == 1 {
            aliases.remove(&key);
        } else {
            aliases.insert(key, count - 1);
        }
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if ctx.kernel.ce_runtime.probe_caller_buffers.get(&address) != Some(&request) {
        return Ok(DispatchOutcome::ReturnedR0(INVALID_ARG));
    }
    let writeback = if request.flags & ARG_OUT == 0 {
        Ok(true)
    } else {
        (|| -> Result<bool, KernelError> {
            if !guest_memory::access(ctx, request.source, request.size, Prot::WRITE)? {
                return Ok(false);
            }
            transfer(ctx, request.source, Some(address), request.size)?;
            Ok(true)
        })()
    };
    ctx.kernel.ce_runtime.probe_caller_buffers.remove(&address);
    ctx.kernel.heap.free(address);
    Ok(DispatchOutcome::ReturnedR0(if writeback? {
        0
    } else {
        ACCESS_DENIED
    }))
}

fn transfer(
    ctx: &mut CallCtx<'_>,
    destination: u32,
    source: Option<u32>,
    size: u32,
) -> Result<(), KernelError> {
    let mut buffer = [0; 4096];
    let mut offset = 0u32;
    while offset < size {
        let count = (size - offset).min(buffer.len() as u32);
        let chunk = &mut buffer[..count as usize];
        if let Some(base) = source {
            ctx.cpu.read_mem_into(base + offset, chunk)?;
        }
        ctx.cpu.write_mem(destination + offset, chunk)?;
        offset += count;
    }
    Ok(())
}

fn allocate_duplicate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    allocate(ctx, false)
}

fn allocate_async(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    allocate(ctx, true)
}

fn free_duplicate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    free(ctx, false)
}

fn free_async(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    free(ctx, true)
}
