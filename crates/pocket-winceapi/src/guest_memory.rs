//! Typed guest probes preserve lazy-image out-of-memory errors.
use crate::CallCtx;
use pocket_cpu::Prot;
use pocket_kernel::KernelError;
/// Keep the API's invalid-pointer fallback without hiding an exhausted image budget.
pub(crate) fn optional<T>(
    result: Result<T, pocket_cpu::CpuError>,
) -> Result<Option<T>, KernelError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => Err(e.into()),
        Err(_) => Ok(None),
    }
}

pub(crate) fn access(
    ctx: &mut CallCtx<'_>,
    p: u32,
    n: u32,
    prot: Prot,
) -> Result<bool, KernelError> {
    if p == 0 || p.checked_add(n).is_none() {
        return Ok(false);
    }
    Ok(optional(ctx.cpu.check_guest_access(p, n, prot))?.is_some())
}

/// Bounded UTF-16 scan. The second result says whether a NUL was read.
/// An inaccessible unit discards the entire partial string.
pub(crate) fn wide_prefix(
    ctx: &mut CallCtx<'_>,
    p: u32,
    max: u32,
) -> Result<Option<(Vec<u16>, bool)>, KernelError> {
    let mut units = Vec::new();
    let mut bytes = [0; 128];
    let mut offset = 0u32;
    while offset < max {
        let Some(address) = offset
            .checked_mul(2)
            .and_then(|offset| p.checked_add(offset))
        else {
            return Ok(None);
        };
        let page_units = ((4096 - address % 4096) / 2).max(1);
        let mut count = (max - offset).min(page_units).min(bytes.len() as u32 / 2);
        if !access(ctx, address, count * 2, Prot::READ)? {
            count = 1;
            if !access(ctx, address, 2, Prot::READ)? {
                return Ok(None);
            }
        }
        let bytes = &mut bytes[..count as usize * 2];
        ctx.cpu.read_mem_into(address, bytes)?;
        for pair in bytes.chunks_exact(2) {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if unit == 0 {
                return Ok(Some((units, true)));
            }
            units.push(unit);
        }
        offset += count;
    }
    Ok(Some((units, false)))
}

pub(crate) fn wide(
    ctx: &mut CallCtx<'_>,
    p: u32,
    max: u32,
) -> Result<Option<Vec<u16>>, KernelError> {
    Ok(wide_prefix(ctx, p, max)?.and_then(|(units, terminated)| terminated.then_some(units)))
}
pub(crate) fn text(ctx: &mut CallCtx<'_>, p: u32, max: u32) -> Result<Option<String>, KernelError> {
    Ok(wide(ctx, p, max)?.and_then(|u| String::from_utf16(&u).ok()))
}

#[cfg(test)]
pub(crate) fn map_unfunded_page(cpu: &mut dyn pocket_cpu::Cpu, address: u32) {
    struct NoRam;
    impl pocket_cpu::image_pages::ImagePageBudget for NoRam {
        fn acquire(&self) -> bool {
            false
        }
        fn release(&self) {
            panic!("no page was acquired")
        }
    }
    cpu.map_image_region(
        address,
        4096,
        Prot::READ | Prot::WRITE,
        &[0; 64],
        std::sync::Arc::new(NoRam),
    )
    .unwrap();
}
