//! Guest CRT memory operations.

use super::*;

// ---------- mem / string CRT ----------
pub(super) fn fill_memset_scratch(scratch: &mut Vec<u8>, len: usize, value: u8) {
    if scratch.len() < len {
        scratch.resize(len, 0);
    }
    scratch[..len].fill(value);
}

pub(super) fn memset(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let val = ctx.arg_u32(1)? as u8;
    let len = ctx.arg_u32(2)? as usize;
    // Reuse the kernel-wide scratch buffer instead of allocating a
    // fresh `vec![val; len]` per call, but overwrite the whole requested
    // range after every resize so stale bytes cannot leak into the guest.
    let scratch = &mut ctx.kernel.mem_op_scratch;
    fill_memset_scratch(scratch, len, val);
    ctx.cpu.write_mem(dst, &scratch[..len])?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn ce_safe_copy_memory(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dest = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    if len == 0 {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if !crate::guest_memory::access(ctx, source, len, Prot::READ)?
        || !crate::guest_memory::access(ctx, dest, len, Prot::WRITE)?
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let backward = dest > source && dest - source < len;
    let mut buffer = [0u8; 4096];
    let mut copied = 0;
    while copied < len {
        let chunk = (len - copied).min(buffer.len() as u32);
        let offset = if backward {
            len - copied - chunk
        } else {
            copied
        };
        let bytes = &mut buffer[..chunk as usize];
        ctx.cpu.read_mem_into(source + offset, bytes)?;
        ctx.cpu.write_mem(dest + offset, bytes)?;
        copied += chunk;
    }
    sync_direct_framebuffer_write(ctx, dest, len as usize)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn memcpy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)? as usize;
    // The dominant Derby case is a per-scanline 480-byte copy
    // (240 px × 2 B) called ~25k times per frame. Going through
    // `read_mem` allocated a fresh 480-byte `Vec` per call, which
    // showed up as the top per-frame cost in `perf`. Funnel the
    // copy through a reusable scratch instead.
    let scratch = &mut ctx.kernel.mem_op_scratch;
    if scratch.len() < len {
        scratch.resize(len, 0);
    }
    ctx.cpu.read_mem_into(src, &mut scratch[..len])?;
    // GXMark retains its GAPI pointer and presents complete offscreen copies.
    // Pace this atomic transfer before writing, never scanlines or individual
    // drawing operations. Reentry rereads the source after workers have run.
    if complete_gapi_transfer(ctx, dst, len)
        && ctx.kernel.framebuffer.directdraw.primary_locks.is_empty()
        && ctx.kernel.framebuffer.directdraw.frame_rate_limit.is_some()
        && gapi_transfer_changes(ctx, len)?
    {
        if let Some(outcome) = crate::ddraw::wait_display(ctx, None)? {
            return Ok(outcome);
        }
    }
    ctx.cpu.write_mem(dst, &ctx.kernel.mem_op_scratch[..len])?;
    sync_direct_framebuffer_write(ctx, dst, len)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn memchr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let value = ctx.arg_u32(1)? as u8;
    let len = ctx.arg_u32(2)? as usize;
    if len == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let scratch = &mut ctx.kernel.mem_op_scratch;
    if scratch.len() < len {
        scratch.resize(len, 0);
    }
    ctx.cpu.read_mem_into(ptr, &mut scratch[..len])?;
    let result = scratch[..len]
        .iter()
        .position(|byte| *byte == value)
        .map(|offset| ptr.wrapping_add(offset as u32))
        .unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(result))
}

pub(super) fn memcmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    compare_memory(ctx, false)
}

pub(super) fn memicmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    compare_memory(ctx, true)
}

fn compare_memory(
    ctx: &mut CallCtx<'_>,
    ignore_case: bool,
) -> Result<DispatchOutcome, KernelError> {
    let a = ctx.arg_u32(0)?;
    let b = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)? as usize;
    if len == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // Pull both sides through the kernel scratch buffers so we
    // skip the per-call `Vec` alloc on each side.
    let (lhs, rhs) = (
        &mut ctx.kernel.mem_op_scratch,
        &mut ctx.kernel.mem_op_scratch_b,
    );
    if lhs.len() < len {
        lhs.resize(len, 0);
    }
    if rhs.len() < len {
        rhs.resize(len, 0);
    }
    ctx.cpu.read_mem_into(a, &mut lhs[..len])?;
    ctx.cpu.read_mem_into(b, &mut rhs[..len])?;
    let order = if ignore_case {
        lhs[..len]
            .iter()
            .map(u8::to_ascii_lowercase)
            .cmp(rhs[..len].iter().map(u8::to_ascii_lowercase))
    } else {
        lhs[..len].cmp(&rhs[..len])
    };
    Ok(DispatchOutcome::ReturnedR0(cmp_to_int(order) as u32))
}
