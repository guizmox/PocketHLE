//! Typed guest probes preserve lazy-image out-of-memory errors.
use crate::CallCtx;
use pocket_cpu::Prot;
use pocket_kernel::KernelError;
pub(crate) fn access(
    ctx: &mut CallCtx<'_>,
    p: u32,
    n: u32,
    prot: Prot,
) -> Result<bool, KernelError> {
    if p == 0 || p.checked_add(n).is_none() {
        return Ok(false);
    }
    match ctx.cpu.check_guest_access(p, n, prot) {
        Ok(()) => Ok(true),
        Err(e @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => Err(e.into()),
        Err(_) => Ok(false),
    }
}

pub(crate) fn wide(
    ctx: &mut CallCtx<'_>,
    p: u32,
    max: u32,
) -> Result<Option<Vec<u16>>, KernelError> {
    let mut units = Vec::new();
    for i in 0..max {
        let Some(at) = i.checked_mul(2).and_then(|n| p.checked_add(n)) else {
            return Ok(None);
        };
        if !access(ctx, at, 2, Prot::READ)? {
            return Ok(None);
        }
        let unit = u16::from_le_bytes(ctx.cpu.read_mem(at, 2)?.try_into().expect("UTF-16 unit"));
        if unit == 0 {
            return Ok(Some(units));
        }
        units.push(unit);
    }
    Ok(None)
}
pub(crate) fn text(ctx: &mut CallCtx<'_>, p: u32, max: u32) -> Result<Option<String>, KernelError> {
    Ok(wide(ctx, p, max)?.and_then(|u| String::from_utf16(&u).ok()))
}
