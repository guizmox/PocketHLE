//! Guest CRT memory operations.

use super::*;

// ---------- mem / string CRT ----------
pub(super) fn memset(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let val = ctx.arg_u32(1)? as u8;
    let len = ctx.arg_u32(2)?;
    ctx.cpu
        .fill_mem(dst, val, len, &mut ctx.kernel.mem_op_scratch)?;
    ctx.cpu
        .account_transfer(pocket_cpu::MemoryTransfer::Fill, len);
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
    ctx.cpu
        .account_transfer(pocket_cpu::MemoryTransfer::Copy, len);
    sync_direct_framebuffer_write(ctx, dest, len as usize)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn memcpy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)? as usize;
    // Check large ranges before growing the reusable transfer buffer.
    // Host transfers may target read-only guest mappings.
    if len >= 256 * 1024 {
        ctx.cpu.check_guest_access(src, len as u32, Prot::empty())?;
        ctx.cpu.check_guest_access(dst, len as u32, Prot::empty())?;
    }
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
    ctx.cpu
        .account_transfer(pocket_cpu::MemoryTransfer::Copy, len as u32);
    sync_direct_framebuffer_write(ctx, dst, len)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

// A match or difference on this page must not fault in the next one.
fn scan_chunk(base: u32, offset: u32, len: u32) -> Result<(u32, u32), KernelError> {
    let ptr = base
        .checked_add(offset)
        .ok_or(pocket_cpu::CpuError::BadMemory {
            va: base,
            size: len,
        })?;
    Ok((ptr, (len - offset).min(4096 - ptr % 4096)))
}

pub(super) fn memchr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let value = ctx.arg_u32(1)? as u8;
    let len = ctx.arg_u32(2)?;
    let scratch = &mut ctx.kernel.mem_op_scratch;
    let mut offset = 0;
    while offset < len {
        let (address, count) = scan_chunk(ptr, offset, len)?;
        if scratch.len() < count as usize {
            scratch.resize(count as usize, 0);
        }
        let bytes = &mut scratch[..count as usize];
        ctx.cpu.read_mem_into(address, bytes)?;
        if let Some(index) = bytes.iter().position(|&b| b == value) {
            return Ok(DispatchOutcome::ReturnedR0(address + index as u32));
        }
        offset += count;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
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
    let len = ctx.arg_u32(2)?;
    let (lhs, rhs) = (
        &mut ctx.kernel.mem_op_scratch,
        &mut ctx.kernel.mem_op_scratch_b,
    );
    let mut offset = 0;
    while offset < len {
        let (left, n) = scan_chunk(a, offset, len)?;
        let (right, m) = scan_chunk(b, offset, len)?;
        let count = n.min(m) as usize;
        if lhs.len() < count {
            lhs.resize(count, 0);
        }
        if rhs.len() < count {
            rhs.resize(count, 0);
        }
        ctx.cpu.read_mem_into(left, &mut lhs[..count])?;
        ctx.cpu.read_mem_into(right, &mut rhs[..count])?;
        let order = if ignore_case {
            lhs[..count]
                .iter()
                .map(u8::to_ascii_lowercase)
                .cmp(rhs[..count].iter().map(u8::to_ascii_lowercase))
        } else {
            lhs[..count].cmp(&rhs[..count])
        };
        if !order.is_eq() {
            return Ok(DispatchOutcome::ReturnedR0(cmp_to_int(order) as u32));
        }
        offset += count as u32;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}
