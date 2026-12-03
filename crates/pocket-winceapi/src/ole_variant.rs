//! Shared Automation variant lifetime; DOM and native components use one ABI.
use crate::{guest_memory::access, native_com as com, CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};
const POINTER: u32 = 0x80004003;
fn ret(code: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(code))
}
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for dll in ["oleaut32.dll", "coredll.dll"] {
        d.register_handler(dll, "VariantInit", init);
        d.register_handler(dll, "VariantClear", clear);
    }
}
fn init(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if access(ctx, pointer, 16, Prot::WRITE)? {
        ctx.cpu.write_mem(pointer, &[0; 16])?;
    }
    ret(0)
}
fn clear(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if com::active(ctx)? {
        let frame = com::enter(ctx)?;
        return com::finish(ctx, frame, 0);
    }
    let pointer = ctx.arg_u32(0)?;
    if !access(ctx, pointer, 16, Prot::READ | Prot::WRITE)? {
        return ret(POINTER);
    }
    let vt = ctx.cpu.read_u16_le(pointer)?;
    let base = vt & 0x0fff;
    let byref = vt & 0x4000 != 0;
    let array = vt & 0x2000 != 0;
    let scalar = matches!(base, 0..=14 | 16..=23);
    if vt & 0x9000 != 0
        || !scalar
        || (base == 12 && !byref && !array)
        || (byref && matches!(base, 0 | 1))
    {
        return ret(0x80020008); // DISP_E_BADVARTYPE
    }
    if array && !byref {
        return ret(0x80004001); // SAFEARRAY ownership is not implemented.
    }
    if !byref && base == 8 {
        let string = ctx.cpu.read_u32_le(pointer + 8)?;
        crate::msxml::free_bstr(ctx, string)?;
    } else if !byref && matches!(base, 9 | 13) {
        let object = ctx.cpu.read_u32_le(pointer + 8)?;
        if object != 0 {
            if com::method(ctx, object, 2)?.is_none() {
                return ret(POINTER);
            }
            let Some((frame, _)) = com::begin(ctx, 20)? else {
                return ret(0x8007000e);
            };
            com::own(ctx, &frame, object)?;
            // Transfer the owned reference before entering reentrant guest
            // Release. The shared continuation/exception path retires it once.
            ctx.cpu.write_mem(pointer, &[0; 16])?;
            return com::release_one(ctx, &frame, 0, 1);
        }
    }
    // BYREF pointees remain the caller's property, including BSTR/interfaces.
    ctx.cpu.write_mem(pointer, &[0; 16])?;
    ret(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bluetooth::tests::call,
        mfc::tests::{drive_with, framework_setup},
    };
    use pocket_cpu::{regs::ArmReg, Cpu};
    use pocket_kernel::Dispatcher;
    use pocket_snapshot::fields::FieldSet;
    #[test]
    fn scalar_and_borrowed_variants_clear_without_touching_the_pointee() {
        let (mut cpu, mut kernel, mut d) = framework_setup();
        for vt in [
            0u16, 1, 2, 3, 4, 5, 6, 7, 10, 11, 14, 16, 17, 18, 19, 20, 21, 22, 23, 0x4008, 0x4009,
            0x400c, 0x400d, 0x6003,
        ] {
            let mut raw = [0xa5; 16];
            raw[..2].copy_from_slice(&vt.to_le_bytes());
            cpu.write_mem(0x1400, &raw).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut d,
                    "oleaut32.dll",
                    "VariantClear",
                    &[0x1400]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_mem(0x1400, 16).unwrap(), [0; 16]);
        }
        for (vt, error) in [
            (0x2003u16, 0x80004001u32),
            (0xffff, 0x80020008),
            (12, 0x80020008),
        ] {
            let mut raw = [0xa5; 16];
            raw[..2].copy_from_slice(&vt.to_le_bytes());
            cpu.write_mem(0x1400, &raw).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut d,
                    "coredll.dll",
                    "VariantClear",
                    &[0x1400]
                ),
                DispatchOutcome::ReturnedR0(error)
            );
            assert_eq!(cpu.read_mem(0x1400, 16).unwrap(), raw);
        }
    }
    #[test]
    fn interface_variant_releases_once_across_a_checkpoint_and_reentrant_clear() {
        for vt in [9u16, 13] {
            let (mut cpu, mut kernel, mut d) = framework_setup();
            cpu.map_region(0x6000, 0x1000, Prot::ALL).unwrap();
            cpu.write_mem(0x1100, &0x1200u32.to_le_bytes()).unwrap();
            cpu.write_mem(0x1208, &0x6020u32.to_le_bytes()).unwrap();
            cpu.write_mem(0x1400, &[0; 16]).unwrap();
            cpu.write_mem(0x1400, &vt.to_le_bytes()).unwrap();
            cpu.write_mem(0x1408, &0x1100u32.to_le_bytes()).unwrap();
            cpu.write_reg(ArmReg::R0, 0x1400).unwrap();
            let before = kernel.heap.free_bytes();
            let mut releases = 0;
            let thunk = pocket_kernel::Thunk {
                thunk_va: 0x70001000,
                iat_va: 0,
                dll: "oleaut32.dll".into(),
                binding: pocket_pe::ImportBinding::Name("VariantClear".into()),
                friendly_name: None,
            };
            let result = drive_with(
                &mut cpu,
                &mut kernel,
                &mut d,
                thunk,
                128,
                |pc, cpu, k, d| {
                    assert_eq!(pc, 0x6020);
                    assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0x1100);
                    releases += 1;
                    assert_eq!(cpu.read_mem(0x1400, 16).unwrap(), [0; 16]);
                    // The normal native COM frame, not a variant-specific host stack,
                    // owns the suspended call and its protected temporary storage.
                    let saved = k.capture_snapshot().unwrap();
                    let mut bytes = Vec::new();
                    pocket_snapshot::fields::Plan::new(&saved)
                        .unwrap()
                        .write(&mut bytes)
                        .unwrap();
                    pocket_kernel::KernelSnapshot::read_archive(&mut bytes.as_slice())
                        .unwrap()
                        .restore(k)
                        .unwrap();
                    let sp = cpu.read_reg(ArmReg::Sp).unwrap();
                    cpu.write_reg(ArmReg::Sp, sp - 0x100).unwrap();
                    cpu.write_reg(ArmReg::R0, 0x1400).unwrap();
                    let nested = pocket_kernel::Thunk {
                        thunk_va: 0x70002000,
                        iat_va: 0,
                        dll: "oleaut32.dll".into(),
                        binding: pocket_pe::ImportBinding::Name("VariantClear".into()),
                        friendly_name: None,
                    };
                    assert_eq!(
                        d.dispatch(cpu, &nested, k).unwrap(),
                        DispatchOutcome::ReturnedR0(0)
                    );
                    cpu.write_reg(ArmReg::Sp, sp).unwrap();
                    0
                },
            );
            assert_eq!(result, 0);
            assert_eq!(releases, 1);
            assert!(kernel.com.native.scopes.is_empty());
            assert_eq!(kernel.heap.free_bytes(), before);
        }
    }
}
