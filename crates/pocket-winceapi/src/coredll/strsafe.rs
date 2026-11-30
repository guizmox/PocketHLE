//! Bounded narrow-string APIs. Existing wide-string handlers remain authoritative.
//! Narrow bytes stay in the guest ANSI encoding; this layer never uses host paths.
use super::*;

const INVALID: u32 = 0x8007_0057;
const TOO_SMALL: u32 = 0x8007_007a;
const MAX_CCH: u32 = 0x7fff_ffff;

pub(super) fn register(dispatcher: &mut WinCeDispatcher, dll: &str) {
    for (name, handler) in [
        ("StringCchCopyA", ansi_copy as crate::Handler),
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
    match ctx.cpu.check_guest_access(pointer, size, prot) {
        Ok(()) => Ok(true),
        Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => Err(error.into()),
        Err(_) => Ok(false),
    }
}

fn ansi_read(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    maximum: u32,
) -> Result<Option<Vec<u8>>, KernelError> {
    let mut bytes = Vec::new();
    let mut byte = [0];
    for index in 0..maximum {
        let Some(address) = pointer.checked_add(index) else {
            return Ok(None);
        };
        if !accessible(ctx, address, 1, Prot::READ)? {
            return Ok(None);
        }
        ctx.cpu.read_mem_into(address, &mut byte)?;
        if byte[0] == 0 {
            break;
        }
        bytes.push(byte[0]);
    }
    Ok(Some(bytes))
}
fn ansi_copy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ansi_copy_cat(ctx, false, None)
}
fn ansi_copy_n(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let maximum = ctx.arg_u32(3)?;
    ansi_copy_cat(ctx, false, Some(maximum))
}
fn ansi_cat(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ansi_copy_cat(ctx, true, None)
}
fn ansi_cat_n(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let maximum = ctx.arg_u32(3)?;
    ansi_copy_cat(ctx, true, Some(maximum))
}
fn ansi_copy_cat(
    ctx: &mut CallCtx<'_>,
    append: bool,
    maximum: Option<u32>,
) -> Result<DispatchOutcome, KernelError> {
    let (dst, capacity, src) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    if dst == 0
        || src == 0
        || capacity == 0
        || capacity > MAX_CCH
        || maximum.is_some_and(|n| n > MAX_CCH)
    {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let mut bytes = if append {
        let Some(bytes) = ansi_read(ctx, dst, capacity)? else {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        };
        if bytes.len() as u32 == capacity {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        }
        bytes
    } else {
        Vec::new()
    };
    let remaining = capacity - bytes.len() as u32;
    let Some(source) = ansi_read(ctx, src, maximum.unwrap_or(remaining).min(remaining))? else {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    };
    let truncated = source.len() as u32 >= remaining;
    bytes.extend(source.into_iter().take(remaining as usize - 1));
    bytes.push(0);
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
    let (src, maximum, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    if out != 0 && !accessible(ctx, out, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let length = if src != 0 && maximum != 0 && maximum <= MAX_CCH {
        ansi_read(ctx, src, maximum)?
            .filter(|bytes| bytes.len() < maximum as usize)
            .map(|bytes| bytes.len() as u32)
    } else {
        None
    };
    if out != 0 {
        ctx.cpu.write_mem(out, &length.unwrap_or(0).to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(if length.is_some() {
        0
    } else {
        INVALID
    }))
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
