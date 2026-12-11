//! Shared guest-memory string and scalar codecs.

use super::*;

pub(super) fn write_wide_str(
    cpu: &mut dyn pocket_cpu::Cpu,
    dst: u32,
    cap: u32,
    s: &str,
) -> Result<u32, KernelError> {
    if dst == 0 || cap == 0 {
        return Ok(0);
    }
    let mut out = Vec::with_capacity(s.len() * 2 + 2);
    let copy_n = (cap as usize).saturating_sub(1);
    for (i, ch) in s.encode_utf16().enumerate() {
        if i >= copy_n {
            break;
        }
        out.extend_from_slice(&ch.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    cpu.write_mem(dst, &out)?;
    Ok((out.len() as u32 / 2).saturating_sub(1))
}

/// How far ahead to read when scanning for a NUL terminator. The
/// previous implementation issued one `read_mem` (and thus one
/// `Vec<u8>` heap allocation + one Unicorn FFI call) per scanned
/// byte. Profiling Derby on a single frame showed millions of those
/// 1-byte reads dominating CPU time. Reading a chunk at a time and
/// scanning it in-process turns the loop into one syscall per ~64
/// bytes with zero per-byte allocation.
const STR_CHUNK: usize = 64;

pub(super) fn read_cstr(ctx: &mut CallCtx<'_>, p: u32, max: u32) -> Result<Vec<u8>, KernelError> {
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; STR_CHUNK];
    let mut off: u32 = 0;
    let max = max as u64;
    while (off as u64) < max {
        let remaining = max - off as u64;
        let want = remaining.min(STR_CHUNK as u64) as usize;
        // Try the bulk read first. If it fails (most likely because
        // we'd cross into an unmapped page), fall back to the
        // byte-at-a-time path so we still find the terminator
        // somewhere inside the mapped tail.
        let chunk_ok = ctx.cpu.read_mem_into(p + off, &mut buf[..want]).is_ok();
        if chunk_ok {
            for (i, &b) in buf[..want].iter().enumerate() {
                if b == 0 {
                    return Ok(out);
                }
                out.push(b);
                if (off as u64) + i as u64 + 1 >= max {
                    return Ok(out);
                }
            }
            off += want as u32;
            continue;
        }
        // Slow path: walk byte-by-byte until we hit either the
        // terminator, the cap, or another bad-memory error.
        for i in 0..want as u32 {
            let b = match ctx.cpu.read_u8(p + off + i) {
                Ok(b) => b,
                Err(_) => return Ok(out),
            };
            if b == 0 {
                return Ok(out);
            }
            out.push(b);
        }
        off += want as u32;
    }
    Ok(out)
}

pub(crate) fn read_wstr(ctx: &mut CallCtx<'_>, p: u32, max: u32) -> Result<Vec<u16>, KernelError> {
    if p == 0 {
        return Ok(Vec::new());
    }
    crate::guest_memory::wide_prefix(ctx, p, max)?
        .map(|(units, _)| units)
        .ok_or_else(|| pocket_cpu::CpuError::BadMemory { va: p, size: 2 }.into())
}

// Unbounded CRT strings may contain an entire Base64 map response. Do not
// silently stop at 64 KiB: strstr would miss the closing XML/CDATA markers.
// The scanner stops at NUL or the first inaccessible byte; also prevent an
// address wrap at the end of the guest's 32-bit address space.
pub(crate) fn read_crt_cstr(ctx: &mut CallCtx<'_>, p: u32) -> Result<Vec<u8>, KernelError> {
    read_cstr(ctx, p, u32::MAX.saturating_sub(p))
}

pub(crate) fn wide_to_bytes(s: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for c in s {
        out.extend_from_slice(&c.to_le_bytes());
    }
    out
}

// ---------- C-runtime file I/O ----------
pub(super) fn read_cstr_string(
    ctx: &mut CallCtx<'_>,
    p: u32,
    max: u32,
) -> Result<String, KernelError> {
    if p == 0 {
        return Ok(String::new());
    }
    let bytes = read_cstr(ctx, p, max)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Read a NUL-terminated UTF-16 guest string as a `String`.
pub(crate) fn read_guest_wstr_lossy(
    ctx: &mut CallCtx<'_>,
    p: u32,
    max: u32,
) -> Result<String, KernelError> {
    Ok(String::from_utf16_lossy(&read_wstr(ctx, p, max)?))
}

/// Current geometry of the emulated panel.
///
/// Everything that reports "how big is the screen" has to agree with
/// the live framebuffer, because a game may rotate the display at any
/// point (see [`change_display_settings_ex`]).
/// Read a little-endian `DWORD` out of guest memory.
pub(super) fn read_u32(ctx: &mut CallCtx<'_>, addr: u32) -> Result<u32, KernelError> {
    let raw = ctx.cpu.read_mem(addr, 4)?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}
