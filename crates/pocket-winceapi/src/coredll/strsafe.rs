//! Bounded ANSI/UTF-16 operations share units, ownership and permission checks.
//! Narrow bytes stay in the guest ANSI encoding; this layer never uses host paths.
use super::*;

const INVALID: u32 = 0x8007_0057;
const TOO_SMALL: u32 = 0x8007_007a;
const MAX_CCH: u32 = 0x7fff_ffff;

pub(super) fn register(dispatcher: &mut WinCeDispatcher, dll: &str) {
    for (name, handler) in [
        ("CharNextW", char_next as crate::Handler),
        ("CharPrevW", char_prev),
        ("StringCchCopyExW", copy_ex),
        ("StringCchCopyNExW", copy_n_ex),
        ("StringCchCatExW", cat_ex),
        ("StringCchCatNExW", cat_n_ex),
        ("StringCbCopyExW", cb_copy_ex),
        ("StringCbCopyNExW", cb_copy_n_ex),
        ("StringCbCatExW", cb_cat_ex),
        ("StringCbCatNExW", cb_cat_n_ex),
        ("StringCchPrintfExW", printf_ex),
        ("StringCchVPrintfExW", vprintf_ex),
        ("StringCbPrintfExW", cb_printf_ex),
        ("StringCbVPrintfExW", cb_vprintf_ex),
    ] {
        dispatcher.register_handler(dll, name, handler);
    }
    for (name, handler) in [
        ("StringCchCopyW", wide_copy as crate::Handler),
        ("StringCbCopyW", cb_copy),
        ("StringCbCatW", cb_cat),
        ("StringCbCopyNW", cb_copy_n),
        ("StringCbCatNW", cb_cat_n),
        ("StringCbLengthW", cb_length),
        ("StringCchCatW", wide_cat),
        ("StringCchLengthW", wide_length),
        ("StringCchCopyNW", wide_copy_n),
        ("StringCchCatNW", wide_cat_n),
        ("StringCchCopyA", ansi_copy),
        ("StringCbCopyA", ansi_copy),
        ("StringCchCopyNA", ansi_copy_n),
        ("StringCbCopyNA", ansi_copy_n),
        ("StringCchCatA", ansi_cat),
        ("StringCbCatA", ansi_cat),
        ("StringCchCatNA", ansi_cat_n),
        ("StringCbCatNA", ansi_cat_n),
        ("StringCchLengthA", ansi_length),
        ("StringCbLengthA", ansi_length),
    ] {
        dispatcher.register_handler(dll, name, handler);
    }
}

fn accessible(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    size: u32,
    prot: Prot,
) -> Result<bool, KernelError> {
    crate::guest_memory::access(ctx, pointer, size, prot)
}

fn units_read<const UNIT: usize>(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    maximum: u32,
) -> Result<Option<Vec<u8>>, KernelError> {
    let mut bytes = Vec::new();
    let mut byte = [0; UNIT];
    for index in 0..maximum {
        let Some(address) = index
            .checked_mul(UNIT as u32)
            .and_then(|offset| pointer.checked_add(offset))
        else {
            return Ok(None);
        };
        if !accessible(ctx, address, UNIT as u32, Prot::READ)? {
            return Ok(None);
        }
        ctx.cpu.read_mem_into(address, &mut byte)?;
        if byte.iter().all(|b| *b == 0) {
            break;
        }
        bytes.extend_from_slice(&byte);
    }
    Ok(Some(bytes))
}
fn ansi_copy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    copy_cat::<1>(ctx, false, None, false)
}
fn ansi_copy_n(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let maximum = ctx.arg_u32(3)?;
    copy_cat::<1>(ctx, false, Some(maximum), false)
}
fn ansi_cat(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    copy_cat::<1>(ctx, true, None, false)
}
fn ansi_cat_n(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let maximum = ctx.arg_u32(3)?;
    copy_cat::<1>(ctx, true, Some(maximum), false)
}
fn copy_cat<const UNIT: usize>(
    ctx: &mut CallCtx<'_>,
    append: bool,
    maximum: Option<u32>,
    byte_counted: bool,
) -> Result<DispatchOutcome, KernelError> {
    let (dst, capacity, src) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let capacity = if byte_counted {
        capacity / UNIT as u32
    } else {
        capacity
    };
    if dst == 0
        || src == 0
        || capacity == 0
        || capacity > MAX_CCH
        || maximum.is_some_and(|n| n > MAX_CCH)
    {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let mut bytes = if append {
        let Some(bytes) = units_read::<UNIT>(ctx, dst, capacity)? else {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        };
        if bytes.len() as u32 / UNIT as u32 == capacity {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        }
        bytes
    } else {
        Vec::new()
    };
    let remaining = capacity - bytes.len() as u32 / UNIT as u32;
    let Some(source) = units_read::<UNIT>(ctx, src, maximum.unwrap_or(remaining).min(remaining))?
    else {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    };
    let truncated = source.len() as u32 / UNIT as u32 >= remaining;
    bytes.extend(source.into_iter().take((remaining as usize - 1) * UNIT));
    bytes.extend([0; UNIT]);
    if !accessible(ctx, dst, bytes.len() as u32, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(if truncated {
        TOO_SMALL
    } else {
        0
    }))
}
fn ansi_length(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    length::<1>(ctx, false)
}
fn length<const UNIT: usize>(
    ctx: &mut CallCtx<'_>,
    byte_counted: bool,
) -> Result<DispatchOutcome, KernelError> {
    let (src, maximum, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let maximum = if byte_counted {
        maximum / UNIT as u32
    } else {
        maximum
    };
    if out != 0 && !accessible(ctx, out, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let length = if src != 0 && maximum != 0 && maximum <= MAX_CCH {
        units_read::<UNIT>(ctx, src, maximum)?
            .filter(|bytes| bytes.len() / UNIT < maximum as usize)
            .map(|bytes| (bytes.len() / UNIT) as u32)
    } else {
        None
    };
    if out != 0 {
        let count = length.unwrap_or(0) * if byte_counted { UNIT as u32 } else { 1 };
        ctx.cpu.write_mem(out, &count.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(if length.is_some() {
        0
    } else {
        INVALID
    }))
}

fn wide_copy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    copy_cat::<2>(ctx, false, None, false)
}
fn cb_copy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    copy_cat::<2>(ctx, false, None, true)
}
fn cb_cat(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    copy_cat::<2>(ctx, true, None, true)
}
fn cb_copy_n(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(3)? / 2;
    copy_cat::<2>(ctx, false, Some(n), true)
}
fn cb_cat_n(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(3)? / 2;
    copy_cat::<2>(ctx, true, Some(n), true)
}
fn cb_length(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    length::<2>(ctx, true)
}

fn wide_cat(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    copy_cat::<2>(ctx, true, None, false)
}
fn wide_copy_n(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(3)?;
    copy_cat::<2>(ctx, false, Some(n), false)
}
fn wide_cat_n(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(3)?;
    copy_cat::<2>(ctx, true, Some(n), false)
}
fn wide_length(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    length::<2>(ctx, false)
}

#[cfg(test)]
mod ansi_tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn ansi_paths_are_copied_as_bytes_with_a_terminator_and_a_truncation_result() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.write_mem(0x1100, b"folder\0").unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "StringCchCopyA",
                &[0x1200, 8, 0x1100]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1200, 7).unwrap(), b"folder\0");
        cpu.write_mem(0x1300, &[0xa5; 5]).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "StringCchCopyA",
                &[0x1300, 4, 0x1100]
            ),
            DispatchOutcome::ReturnedR0(TOO_SMALL)
        );
        assert_eq!(
            cpu.read_mem(0x1300, 5).unwrap(),
            [b'f', b'o', b'l', 0, 0xa5]
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "StringCchLengthA",
                &[0x1200, 8, 0x1400]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 6);
    }

    #[test]
    fn bounded_ansi_copy_stops_at_its_component_and_does_not_read_the_next_page() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.write_mem(0x4fff, &[0xe9]).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "StringCchCopyNA",
                &[0x1200, 8, 0x4fff, 1]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1200, 2).unwrap(), [0xe9, 0]);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "StringCchCopyA",
                &[0x1300, 1, 0x4fff]
            ),
            DispatchOutcome::ReturnedR0(TOO_SMALL)
        );
        assert_eq!(cpu.read_mem(0x1300, 1).unwrap(), [0]);
        cpu.write_mem(0x1300, &[0xa5; 8]).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "StringCchCopyA",
                &[0x1300, 8, 0x5000]
            ),
            DispatchOutcome::ReturnedR0(INVALID)
        );
        assert_eq!(cpu.read_mem(0x1300, 8).unwrap(), [0xa5; 8]);
    }

    #[test]
    fn append_and_length_aliases_preserve_bytes_and_honor_bounded_sources() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.write_mem(0x1100, &[0xe9, b'c', b'd', b'e', 0]).unwrap();
        for (name, count, status, expected) in [
            (
                "StringCchCatA",
                0,
                TOO_SMALL,
                &[b'a', b'b', 0xe9, b'c', 0][..],
            ),
            (
                "StringCbCatA",
                0,
                TOO_SMALL,
                &[b'a', b'b', 0xe9, b'c', 0][..],
            ),
            ("StringCchCatNA", 1, 0, &[b'a', b'b', 0xe9, 0, 0xa5][..]),
            ("StringCbCatNA", 1, 0, &[b'a', b'b', 0xe9, 0, 0xa5][..]),
        ] {
            cpu.write_mem(0x1200, &[b'a', b'b', 0, 0xa5, 0xa5, 0xa5])
                .unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    name,
                    &[0x1200, 5, 0x1100, count]
                ),
                DispatchOutcome::ReturnedR0(status)
            );
            assert_eq!(cpu.read_mem(0x1200, 5).unwrap(), expected);
            assert_eq!(cpu.read_mem(0x1205, 1).unwrap(), [0xa5]);
        }
        for name in ["StringCchLengthA", "StringCbLengthA"] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    name,
                    &[0x1100, 5, 0x1300]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 4);
        }
        cpu.write_mem(0x1200, b"abcde").unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "StringCchCatA",
                &[0x1200, 5, 0x1100]
            ),
            DispatchOutcome::ReturnedR0(INVALID)
        );
        assert_eq!(cpu.read_mem(0x1200, 5).unwrap(), b"abcde");
        assert_eq!(kernel.framebuffer.frame_counter, 0);
    }

    #[test]
    fn image_ram_exhaustion_is_not_disguised_as_a_bad_string_parameter() {
        let (mut cpu, mut kernel, _) = setup();
        let ram = pocket_kernel::memory_division::MemoryDivision::new(4096, 0).unwrap();
        assert!(kernel.heap.attach_ram(Some(ram)));
        let held = kernel.heap.alloc(16).unwrap();
        assert!(cpu
            .map_image_region(
                0x6000,
                4096,
                Prot::READ,
                vec![b'x', 0],
                kernel.heap.image_page_budget()
            )
            .unwrap());
        cpu.write_mem(0x1200, &[0xa5; 8]).unwrap();
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2]
            .into_iter()
            .zip([0x1200, 8, 0x6000])
        {
            cpu.write_reg(reg, value).unwrap();
        }
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert!(matches!(
            ansi_copy(&mut ctx),
            Err(KernelError::Cpu(pocket_cpu::CpuError::ImageOutOfMemory {
                va: 0x6000
            }))
        ));
        assert_eq!(ctx.cpu.read_mem(0x1200, 8).unwrap(), [0xa5; 8]);
        ctx.kernel.heap.free(held);
        assert!(ctx.kernel.heap.msize(held).is_none());
    }
}

fn printf_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    printf_ex_impl(ctx, false, false)
}
fn vprintf_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    printf_ex_impl(ctx, true, false)
}
fn cb_printf_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    printf_ex_impl(ctx, false, true)
}
fn cb_vprintf_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    printf_ex_impl(ctx, true, true)
}
fn printf_ex_impl(
    ctx: &mut CallCtx<'_>,
    va_list: bool,
    byte_counted: bool,
) -> Result<DispatchOutcome, KernelError> {
    // CE 6 strsafe.h puts the format after five fixed arguments. Explorer
    // uses this ABI for folder captions and its file-backed settings paths.
    let (dst, raw_capacity, end, remaining, flags, format) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
        ctx.arg_u32(4)?,
        ctx.arg_u32(5)?,
    );
    let (capacity, tail) = count(raw_capacity, byte_counted);
    if capacity > MAX_CCH || !outputs_accessible(ctx, end, remaining)? {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    if capacity != 0
        && (dst == 0
            || dst.checked_add(capacity * 2 - 1).is_none()
            || !accessible(ctx, dst, capacity * 2 + tail, Prot::WRITE)?)
    {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let ignore_nulls = flags & 0x100 != 0;
    let mut status = if flags & !0x1fff != 0 || format == 0 && !ignore_nulls {
        INVALID
    } else {
        0
    };
    let mut used = 0;
    if status == 0 {
        let fmt = if format == 0 {
            Some(String::new())
        } else {
            wide_read(ctx, format, 0x4000)?
                .and_then(|units| (units.len() < 0x4000).then(|| String::from_utf16_lossy(&units)))
        };
        if let Some(fmt) = fmt {
            if capacity == 0 {
                // The SDK tests the format itself and does not consume varargs
                // when no destination space exists, even for an empty %s.
                if !fmt.is_empty() {
                    status = if dst == 0 { INVALID } else { TOO_SMALL };
                }
            } else {
                let text = if va_list {
                    let va = ctx.arg_u32(6)?;
                    render_printf_va(ctx, &fmt, true, va)?
                } else {
                    render_printf(ctx, &fmt, true, 6)?
                };
                let units: Vec<_> = text.encode_utf16().collect();
                used = (units.len() as u32).min(capacity - 1);
                status = write(ctx, dst, &units, capacity)?;
                if status == 0 && flags & 0x200 != 0 && (capacity - used > 1 || tail != 0) {
                    let size = (capacity - used - 1) * 2 + tail;
                    if !accessible(ctx, dst + (used + 1) * 2, size, Prot::WRITE)? {
                        return Ok(DispatchOutcome::ReturnedR0(INVALID));
                    }
                    fill(ctx, dst + (used + 1) * 2, size, flags as u8)?;
                }
            }
        } else {
            status = INVALID;
        }
    }
    if status != 0 && dst != 0 && capacity != 0 {
        if flags & 0x400 != 0 {
            let size = capacity * 2 + tail;
            if !accessible(ctx, dst, size, Prot::WRITE)? {
                return Ok(DispatchOutcome::ReturnedR0(INVALID));
            }
            fill(ctx, dst, size, flags as u8)?;
            used = if flags as u8 == 0 { 0 } else { capacity - 1 };
            ctx.cpu.write_mem(dst + used * 2, &[0, 0])?;
        }
        if flags & (0x800 | 0x1000) != 0 {
            used = 0;
            ctx.cpu.write_mem(dst, &[0, 0])?;
        }
    }
    if status == 0 || status == TOO_SMALL {
        if end != 0 {
            ctx.cpu.write_mem(end, &(dst + used * 2).to_le_bytes())?;
        }
        if remaining != 0 {
            ctx.cpu.write_mem(
                remaining,
                &remaining_count(capacity - used, tail, byte_counted).to_le_bytes(),
            )?;
        }
    }
    Ok(DispatchOutcome::ReturnedR0(status))
}

fn count(value: u32, bytes: bool) -> (u32, u32) {
    if bytes {
        (value / 2, value % 2)
    } else {
        (value, 0)
    }
}
fn remaining_count(characters: u32, tail: u32, bytes: bool) -> u32 {
    if bytes {
        characters * 2 + tail
    } else {
        characters
    }
}
pub(super) fn write(
    ctx: &mut CallCtx<'_>,
    dst: u32,
    units: &[u16],
    capacity: u32,
) -> Result<u32, KernelError> {
    if dst == 0 || capacity == 0 || capacity > MAX_CCH {
        return Ok(INVALID);
    }
    let room = capacity as usize - 1;
    let count = units.len().min(room);
    let mut bytes: Vec<_> = units[..count]
        .iter()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    bytes.extend_from_slice(&[0, 0]);
    if !accessible(ctx, dst, bytes.len() as u32, Prot::WRITE)? {
        return Ok(INVALID);
    }
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(if units.len() > room { TOO_SMALL } else { 0 })
}

fn copy_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ex_impl(ctx, false, false, false)
}
fn cat_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ex_impl(ctx, true, false, false)
}
fn cb_copy_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ex_impl(ctx, false, true, false)
}
fn cb_cat_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ex_impl(ctx, true, true, false)
}
fn copy_n_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ex_impl(ctx, false, false, true)
}
fn cat_n_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ex_impl(ctx, true, false, true)
}
fn cb_copy_n_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ex_impl(ctx, false, true, true)
}
fn cb_cat_n_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ex_impl(ctx, true, true, true)
}
fn ex_impl(
    ctx: &mut CallCtx<'_>,
    append: bool,
    byte_counted: bool,
    limited: bool,
) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let (capacity, tail) = count(ctx.arg_u32(1)?, byte_counted);
    let src = ctx.arg_u32(2)?;
    // Original CE6 ceshell.dll imports CopyNEx for bounded path components.
    // Its extra source count shifts all three output/flags arguments.
    let maximum = if limited {
        Some(count(ctx.arg_u32(3)?, byte_counted).0)
    } else {
        None
    };
    let first_output = if limited { 4 } else { 3 };
    let end = ctx.arg_u32(first_output)?;
    let remaining = ctx.arg_u32(first_output + 1)?;
    let flags = ctx.arg_u32(first_output + 2)?;
    if !outputs_accessible(ctx, end, remaining)? {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let ignore_nulls = flags & 0x100 != 0;
    if capacity > MAX_CCH
        || maximum.is_some_and(|n| n > MAX_CCH)
        || (dst == 0 && capacity != 0)
        || (capacity == 0 && !ignore_nulls)
    {
        if dst != 0 && capacity != 0 && accessible(ctx, dst, 2, Prot::WRITE)? {
            ctx.cpu.write_mem(dst, &[0, 0])?;
        }
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    if capacity != 0 && !accessible(ctx, dst, capacity * 2 + tail, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let mut units = if append && capacity != 0 {
        let Some(units) = wide_read(ctx, dst, capacity)? else {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        };
        units
    } else {
        Vec::new()
    };
    if units.len() >= capacity as usize && capacity != 0 {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let original = units.len() as u32;
    let status;
    let mut count = original;
    if flags & !0x1fff != 0 || src == 0 && !ignore_nulls {
        status = INVALID;
        if capacity != 0 {
            ctx.cpu.write_mem(dst, &[0, 0])?;
            count = 0;
        }
    } else {
        let source = if src == 0 {
            Vec::new()
        } else {
            let available = (capacity - original).max(1);
            let Some(units) = wide_read(ctx, src, maximum.unwrap_or(available).min(available))?
            else {
                return Ok(DispatchOutcome::ReturnedR0(INVALID));
            };
            units
        };
        if capacity == 0 {
            status = if source.is_empty() {
                0
            } else if dst == 0 {
                INVALID
            } else {
                TOO_SMALL
            };
        } else {
            units.extend(source);
            count = (units.len() as u32).min(capacity - 1);
            status = write(ctx, dst, &units, capacity)?;
        }
    }
    if status == 0
        && capacity != 0
        && flags & 0x200 != 0
        && (capacity.saturating_sub(count) > 1 || tail != 0)
    {
        let start = dst
            .checked_add((count + 1) * 2)
            .ok_or(KernelError::Loader("strsafe destination overflow".into()))?;
        let size = (capacity - count - 1) * 2 + tail;
        if !accessible(ctx, start, size, Prot::WRITE)? {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        }
        fill(ctx, start, size, flags as u8)?;
    }
    if status != 0 && capacity != 0 {
        if flags & 0x1000 != 0 {
            count = original;
            ctx.cpu.write_mem(dst + count * 2, &[0, 0])?;
        }
        if flags & 0x400 != 0 {
            let size = capacity * 2 + tail;
            if !accessible(ctx, dst, size, Prot::WRITE)? {
                return Ok(DispatchOutcome::ReturnedR0(INVALID));
            }
            fill(ctx, dst, size, flags as u8)?;
            count = if flags as u8 == 0 { 0 } else { capacity - 1 };
            ctx.cpu.write_mem(dst + count * 2, &[0, 0])?;
        }
        if flags & 0x800 != 0 {
            count = 0;
            ctx.cpu.write_mem(dst, &[0, 0])?;
        }
    }
    if status == 0 || status == TOO_SMALL {
        let Some(pointer) = dst.checked_add(count * 2) else {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        };
        if end != 0 {
            ctx.cpu.write_mem(end, &pointer.to_le_bytes())?;
        }
        if remaining != 0 {
            ctx.cpu.write_mem(
                remaining,
                &remaining_count(capacity - count, tail, byte_counted).to_le_bytes(),
            )?;
        }
    }
    Ok(DispatchOutcome::ReturnedR0(status))
}

/// Filling a guest buffer must not allocate its declared size on the host.
fn fill(
    ctx: &mut CallCtx<'_>,
    mut destination: u32,
    mut count: u32,
    value: u8,
) -> Result<(), KernelError> {
    let chunk = [value; 4096];
    while count != 0 {
        let size = count.min(chunk.len() as u32);
        ctx.cpu.write_mem(destination, &chunk[..size as usize])?;
        count -= size;
        if count != 0 {
            destination = destination
                .checked_add(size)
                .ok_or_else(|| KernelError::Dispatch("strsafe destination overflow".into()))?;
        }
    }
    Ok(())
}

fn outputs_accessible(
    ctx: &mut CallCtx<'_>,
    end: u32,
    remaining: u32,
) -> Result<bool, KernelError> {
    for p in [end, remaining] {
        if p != 0 && !accessible(ctx, p, 4, Prot::WRITE)? {
            return Ok(false);
        }
    }
    Ok(true)
}
fn wide_read(ctx: &mut CallCtx<'_>, p: u32, limit: u32) -> Result<Option<Vec<u16>>, KernelError> {
    Ok(units_read::<2>(ctx, p, limit)?.map(|b| {
        b.chunks_exact(2)
            .map(|w| u16::from_le_bytes([w[0], w[1]]))
            .collect()
    }))
}
fn char_next(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.check_guest_access(p, 2, Prot::READ)?;
    let unit = ctx.cpu.read_mem(p, 2)?;
    let next = if unit == [0, 0] {
        p
    } else {
        p.checked_add(2)
            .ok_or_else(|| KernelError::Dispatch("CharNextW pointer overflow".into()))?
    };
    Ok(DispatchOutcome::ReturnedR0(next))
}
fn char_prev(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let start = ctx.arg_u32(0)?;
    let current = ctx.arg_u32(1)?;
    Ok(DispatchOutcome::ReturnedR0(if current > start {
        current.saturating_sub(2).max(start)
    } else {
        current
    }))
}

#[cfg(test)]
mod wide_tests {
    use super::*;
    use pocket_cpu::{stub::StubCpu, Cpu};

    #[test]
    fn bounded_ex_reads_only_the_requested_source_and_uses_seven_argument_abi() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut state = super::super::tests::fresh_kernel();
        let thunk = super::super::tests::dummy_thunk();
        cpu.map_region(0x6000, 0x1000, Prot::READ).unwrap();
        // One character at the last readable address, deliberately no NUL.
        cpu.write_mem(0x6ffe, &u16::from(b'Q').to_le_bytes())
            .unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut state,
            thunk: &thunk,
        };
        for (handler, append, bytes) in [
            (copy_n_ex as crate::Handler, false, false),
            (cat_n_ex, true, false),
            (cb_copy_n_ex, false, true),
            (cb_cat_n_ex, true, true),
        ] {
            ctx.cpu.write_mem(0x1200, &[0xcc; 12]).unwrap();
            ctx.cpu.write_mem(0x1200, &[b'A', 0, 0, 0]).unwrap();
            let capacity = if bytes { 9 } else { 4 };
            let limit = if bytes { 3 } else { 1 };
            arguments(
                &mut ctx,
                &[0x1200, capacity, 0x6ffe, limit, 0x1800, 0x1804, 0x2a5],
            );
            assert_eq!(handler(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
            let expected = if append { "AQ\0" } else { "Q\0" };
            let expected: Vec<_> = expected.encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert_eq!(
                ctx.cpu.read_mem(0x1200, expected.len() as u32).unwrap(),
                expected
            );
            let used = if append { 2 } else { 1 };
            assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0x1200 + used * 2);
            assert_eq!(
                ctx.cpu.read_u32_le(0x1804).unwrap(),
                if bytes { 9 - used * 2 } else { 4 - used }
            );
            let end = if bytes { 9 } else { 8 };
            assert_eq!(
                ctx.cpu.read_mem(0x1200 + end, 12 - end).unwrap(),
                vec![0xcc; (12 - end) as usize]
            );
            assert_eq!(
                ctx.cpu
                    .read_mem(0x1200 + (used + 1) * 2, end - (used + 1) * 2)
                    .unwrap(),
                vec![0xa5; (end - (used + 1) * 2) as usize]
            );
        }
        // A zero source count does not require any source bytes.
        arguments(&mut ctx, &[0x1200, 4, 0xffff0000, 0, 0x1800, 0x1804, 0]);
        assert_eq!(copy_n_ex(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.cpu.read_mem(0x1200, 2).unwrap(), vec![0, 0]);
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0x1200);
        assert_eq!(ctx.cpu.read_u32_le(0x1804).unwrap(), 4);
    }

    #[test]
    fn byte_counted_formatting_preserves_odd_byte_bounds_and_reports_byte_lengths() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut state = super::super::tests::fresh_kernel();
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut state,
            thunk: &thunk,
        };
        ctx.cpu
            .write_mem(
                0x1100,
                &"%s\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        ctx.cpu
            .write_mem(
                0x1500,
                &"CE\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        ctx.cpu.write_mem(0x1200, &[0xcc; 12]).unwrap();
        arguments(
            &mut ctx,
            &[0x1200, 9, 0x1800, 0x1804, 0x2a5, 0x1100, 0x1500],
        );
        assert_eq!(
            cb_printf_ex(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            ctx.cpu.read_mem(0x1200, 6).unwrap(),
            "CE\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            ctx.cpu.read_mem(0x1206, 6).unwrap(),
            vec![0xa5, 0xa5, 0xa5, 0xcc, 0xcc, 0xcc]
        );
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0x1204);
        assert_eq!(ctx.cpu.read_u32_le(0x1804).unwrap(), 5);
        arguments(&mut ctx, &[0x1200, 9, 0x1804]);
        assert_eq!(cb_length(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.cpu.read_u32_le(0x1804).unwrap(), 4);
        arguments(&mut ctx, &[0x1200, 9, 0x1500, 3]);
        assert_eq!(cb_copy_n(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(
            ctx.cpu.read_mem(0x1200, 4).unwrap(),
            "C\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
    }

    fn arguments(ctx: &mut CallCtx<'_>, values: &[u32]) {
        for (index, &value) in values.iter().enumerate() {
            if index < 4 {
                ctx.cpu.write_arg(index as u8, value).unwrap();
            } else {
                let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
                ctx.cpu
                    .write_mem(sp + (index as u32 - 4) * 4, &value.to_le_bytes())
                    .unwrap();
            }
        }
    }

    #[test]
    fn formatted_ex_uses_the_ce_stack_arguments_and_reports_end_and_remaining() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut state = super::super::tests::fresh_kernel();
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut state,
            thunk: &thunk,
        };
        ctx.cpu
            .write_mem(
                0x1100,
                &"%s %u\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        ctx.cpu
            .write_mem(
                0x1500,
                &"CE\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        ctx.cpu.write_mem(0x1200, &[0xcc; 20]).unwrap();
        arguments(
            &mut ctx,
            &[0x1200, 8, 0x1800, 0x1804, 0x2a5, 0x1100, 0x1500, 6],
        );
        assert_eq!(printf_ex(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(
            ctx.cpu.read_mem(0x1200, 10).unwrap(),
            "CE 6\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(ctx.cpu.read_mem(0x120a, 6).unwrap(), vec![0xa5; 6]);
        assert_eq!(ctx.cpu.read_mem(0x1210, 4).unwrap(), vec![0xcc; 4]);
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0x1208);
        assert_eq!(ctx.cpu.read_u32_le(0x1804).unwrap(), 4);
        ctx.cpu
            .write_mem(
                0x1600,
                &[0x1500u32, 6]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        arguments(&mut ctx, &[0x1200, 8, 0x1800, 0x1804, 0, 0x1100, 0x1600]);
        assert_eq!(
            vprintf_ex(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        arguments(
            &mut ctx,
            &[0x1200, 4, 0x1800, 0x1804, 0x1401, 0x1100, 0x1500, 6],
        );
        assert_eq!(
            printf_ex(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(TOO_SMALL)
        );
        assert_eq!(
            ctx.cpu.read_mem(0x1200, 8).unwrap(),
            vec![0, 0, 1, 1, 1, 1, 0, 0]
        );
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0x1200);
        assert_eq!(ctx.cpu.read_u32_le(0x1804).unwrap(), 4);
    }

    #[test]
    fn formatted_ex_zero_capacity_and_invalid_outputs_do_not_consume_or_modify_buffers() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut state = super::super::tests::fresh_kernel();
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut state,
            thunk: &thunk,
        };
        arguments(&mut ctx, &[0, 0, 0x1800, 0x1804, 0x100, 0]);
        assert_eq!(printf_ex(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0);
        assert_eq!(ctx.cpu.read_u32_le(0x1804).unwrap(), 0);
        ctx.cpu
            .write_mem(
                0x1100,
                &"%s\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        ctx.cpu.write_mem(0x1200, &[0xcc; 16]).unwrap();
        arguments(&mut ctx, &[0x1200, 0, 0x1800, 0x1804, 0, 0x1100, u32::MAX]);
        assert_eq!(
            printf_ex(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(TOO_SMALL)
        );
        ctx.cpu.map_region(0x6000, 0x1000, Prot::READ).unwrap();
        arguments(&mut ctx, &[0x1200, 8, 0x6000, 0, 0, 0x1100, u32::MAX]);
        assert_eq!(
            printf_ex(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(INVALID)
        );
        arguments(&mut ctx, &[0x1200, MAX_CCH + 1, 0, 0, 0x400, 0x1100]);
        assert_eq!(
            printf_ex(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(INVALID)
        );
        assert_eq!(ctx.cpu.read_mem(0x1200, 16).unwrap(), vec![0xcc; 16]);
    }
    #[test]
    fn character_capacity_truncates_terminates_and_reports_utf16_length() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        let mut state = super::super::tests::fresh_kernel();
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut state,
            thunk: &thunk,
        };
        ctx.cpu
            .write_mem(
                0x1100,
                &"A😀B\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        ctx.cpu.write_mem(0x1200, &[0xa5; 16]).unwrap();
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2]
            .into_iter()
            .zip([0x1200, 4, 0x1100])
        {
            ctx.cpu.write_reg(reg, value).unwrap();
        }
        assert_eq!(
            wide_copy(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(TOO_SMALL)
        );
        assert_eq!(
            ctx.cpu.read_mem(0x1200, 8).unwrap(),
            "A😀\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(ctx.cpu.read_mem(0x1208, 2).unwrap(), vec![0xa5; 2]);
        ctx.cpu.write_reg(ArmReg::R0, 0x1200).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 4).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, 0x1300).unwrap();
        assert_eq!(
            wide_length(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(ctx.cpu.read_u32_le(0x1300).unwrap(), 3);
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert_eq!(
            wide_length(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(INVALID)
        );
        assert_eq!(ctx.cpu.read_u32_le(0x1300).unwrap(), 0);
    }
    #[test]
    fn protected_destinations_never_receive_error_cleanup_or_fill_writes() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut state = super::super::tests::fresh_kernel();
        let thunk = super::super::tests::dummy_thunk();
        cpu.map_region(0xa000, 0x1000, Prot::READ).unwrap();
        cpu.write_mem(0xa000, &[0x5a; 16]).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut state,
            thunk: &thunk,
        };
        for flags in [0x400, 0x800, 0x1000, 0x80000000] {
            arguments(&mut ctx, &[0xa000, 8, 0, 0x1800, 0x1804, flags]);
            assert_eq!(
                copy_ex(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(INVALID)
            );
            assert_eq!(ctx.cpu.read_mem(0xa000, 16).unwrap(), [0x5a; 16]);
        }
    }
}
