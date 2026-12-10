//! Metadata-driven Automation calls into real guest vtables. No host closure,
//! second stack or application/member-specific dispatcher survives a yield.
use super::*;
use crate::native_com as com;
const TYPE_MISMATCH: u32 = 0x80020005;
const BAD_COUNT: u32 = 0x8002000e;
fn base(lib: &Library, ty: &TypeDesc, depth: usize) -> Option<TypeDesc> {
    if depth > 16 {
        return None;
    }
    if ty.vt != 29 {
        return Some(ty.clone());
    }
    let i = lib.type_offsets.iter().position(|v| *v == ty.value)?;
    let t = lib.types.get(i)?;
    if t.kind == 0 {
        return Some(TypeDesc {
            vt: 3,
            value: 0,
            child: None,
        });
    }
    base(lib, t.alias.as_ref()?, depth + 1)
}
pub(crate) fn size(vt: u16) -> Option<u32> {
    Some(match vt {
        16 | 17 => 1,
        2 | 11 | 18 => 2,
        3 | 4 | 8 | 9 | 10 | 13 | 19 | 22 | 23 => 4,
        5 | 6 | 7 | 20 | 21 => 8,
        12 => 16,
        _ => return None,
    })
}
fn word(ctx: &mut CallCtx<'_>, p: u32) -> Result<u32, KernelError> {
    ctx.cpu.read_u32_le(p).map_err(Into::into)
}
pub(crate) fn variant(
    ctx: &mut CallCtx<'_>,
    p: u32,
    expected: u16,
) -> Result<Option<Vec<u32>>, KernelError> {
    if !access(ctx, p, 16, Prot::READ)? {
        return Ok(None);
    }
    let raw = ctx.cpu.read_mem(p, 16)?;
    let vt = u16::from_le_bytes(raw[..2].try_into().unwrap());
    if vt & 0xb000 != 0 {
        return Ok(None);
    }
    if expected == 12 {
        let payload = if vt == 0x400c {
            let at = u32::from_le_bytes(raw[8..12].try_into().unwrap());
            if !access(ctx, at, 16, Prot::READ)? {
                return Ok(None);
            }
            ctx.cpu.read_mem(at, 16)?
        } else {
            raw.clone()
        };
        return Ok(Some(
            payload
                .chunks_exact(4)
                .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
                .collect(),
        ));
    }
    let source = vt & 0x0fff;
    let count = match size(source) {
        Some(n) => n,
        None if source == 0 => 4,
        None => return Ok(None),
    };
    let bytes = if vt & 0x4000 != 0 {
        let at = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        if !access(ctx, at, count, Prot::READ)? {
            return Ok(None);
        }
        ctx.cpu.read_mem(at, count)?
    } else {
        raw[8..8 + count.min(8) as usize].to_vec()
    };
    if source == expected {
        let mut b = [0u8; 8];
        b[..bytes.len()].copy_from_slice(&bytes);
        if source == 16 {
            return Ok(Some(vec![b[0] as i8 as i32 as u32]));
        }
        if matches!(source, 2 | 11) {
            let v = i16::from_le_bytes(b[..2].try_into().unwrap()) as i32;
            return Ok(Some(vec![v as u32]));
        }
        return Ok(Some(
            b[..size(expected).unwrap().max(4) as usize]
                .chunks_exact(4)
                .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
                .collect(),
        ));
    }
    let integer = match source {
        0 => Some(0i64),
        2 | 11 => Some(i16::from_le_bytes(bytes[..2].try_into().unwrap()) as i64),
        3 | 10 | 22 => Some(i32::from_le_bytes(bytes[..4].try_into().unwrap()) as i64),
        16 => Some(bytes[0] as i8 as i64),
        17 => Some(i64::from(bytes[0])),
        18 => Some(i64::from(u16::from_le_bytes(
            bytes[..2].try_into().unwrap(),
        ))),
        19 | 23 => Some(i64::from(u32::from_le_bytes(
            bytes[..4].try_into().unwrap(),
        ))),
        _ => None,
    };
    let Some(value) = integer else {
        return Ok(None);
    };
    let result = match expected {
        2 => i16::try_from(value).ok().map(|n| vec![n as i32 as u32]),
        3 | 10 | 22 => i32::try_from(value).ok().map(|n| vec![n as u32]),
        11 => Some(vec![if value == 0 { 0 } else { u32::MAX }]),
        19 | 23 => u32::try_from(value).ok().map(|n| vec![n]),
        4 => Some(vec![(value as f32).to_bits()]),
        5 => {
            let b = (value as f64).to_bits();
            Some(vec![b as u32, (b >> 32) as u32])
        }
        _ => None,
    };
    Ok(result)
}
fn finish(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = com::enter(ctx)?;
    if f.phase(ctx)? == 2 {
        let result = f.get(ctx, 4)?;
        let cleanup = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::R0)?;
        return com::finish(
            ctx,
            f,
            if result == 0 && cleanup & 0x80000000 != 0 {
                cleanup
            } else {
                result
            },
        );
    }
    let status = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::R0)?;
    let temp = com::scope(ctx, &f)?.temporary;
    let result = f.get(ctx, 0)?;
    let vt = f.get(ctx, 1)? as u16;
    let mut code = 0;
    if status & 0x80000000 != 0 {
        code = 0x80020009;
        let out = f.get(ctx, 3)?;
        if out != 0 {
            if access(ctx, out, 32, Prot::WRITE)? {
                let mut raw = [0; 32];
                raw[28..].copy_from_slice(&status.to_le_bytes());
                ctx.cpu.write_mem(out, &raw)?;
            } else {
                code = POINTER;
            }
        }
    } else if result != 0 && vt != 0 {
        // Guest callbacks may have unmapped the caller's initially valid
        // output. Keep ownership in the temporary until publication succeeds.
        if access(ctx, result, 16, Prot::WRITE)? {
            let raw = ctx.cpu.read_mem(temp + 64, 16)?;
            ctx.cpu.write_mem(result, &raw)?;
            ctx.cpu.write_mem(temp + 64, &[0; 16])?;
        } else {
            code = POINTER;
        }
    }
    if result == 0 || code != 0 {
        f.set(ctx, 4, code)?;
        return f.call_service(ctx, 2, "VariantClear", &[temp + 64]);
    }
    com::finish(ctx, f, code)
}
pub(super) fn invoke(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if com::active(ctx)? {
        return finish(ctx);
    }
    let disp = crate::import_name(ctx.thunk) == "DispInvoke";
    let ti = ctx.arg_u32(u8::from(disp))?;
    let instance = ctx.arg_u32(u8::from(!disp))?;
    let id = ctx.arg_u32(2)? as i32;
    let flags = ctx.arg_u32(3)?;
    let params = ctx.arg_u32(4)?;
    let result = ctx.arg_u32(5)?;
    let exception = ctx.arg_u32(6)?;
    let argerr = ctx.arg_u32(7)?;
    let Some(object) = ctx.kernel.com.automation.objects.get(&ti).cloned() else {
        return ret(INVALID);
    };
    let Kind::TypeInfo { index, .. } = object.kind else {
        return ret(INVALID);
    };
    for (p, n) in [(result, 16), (exception, 32), (argerr, 4)] {
        if p != 0 && !access(ctx, p, n, Prot::WRITE)? {
            return ret(POINTER);
        }
    }
    if !access(ctx, params, 16, Prot::READ)? {
        return ret(POINTER);
    }
    if result != 0 {
        ctx.cpu.write_mem(result, &[0; 16])?;
    }
    if exception != 0 {
        ctx.cpu.write_mem(exception, &[0; 32])?;
    }
    let lib = &object.metadata;
    let Some(func) = find_function(lib, index, &|f| f.id == id && f.invoke & flags != 0, 0) else {
        return ret(0x80020003);
    };
    if !matches!(func.kind, 0 | 1)
        || func.callconv != 4
        || func.result.vt != 25
        || func.vtable_offset % 4 != 0
    {
        return ret(0x80004001);
    }
    let Some(target) = com::method(ctx, instance, u32::from(func.vtable_offset / 4))? else {
        return ret(POINTER);
    };
    let values = word(ctx, params)?;
    let names = word(ctx, params + 4)?;
    let count = word(ctx, params + 8)?;
    let named = word(ctx, params + 12)?;
    if count > 32
        || named > count
        || count != 0 && !access(ctx, values, count * 16, Prot::READ)?
        || named != 0 && !access(ctx, names, named * 4, Prot::READ)?
    {
        return ret(BAD_COUNT);
    }
    let inputs: Vec<_> = func
        .parameters
        .iter()
        .enumerate()
        .filter(|(_, p)| p.flags & 0x0c == 0)
        .map(|(i, _)| i)
        .collect();
    if count as usize != inputs.len() {
        return ret(BAD_COUNT);
    }
    let mut mapped = vec![None; func.parameters.len()];
    for n in 0..named {
        let name = word(ctx, names + n * 4)? as i32;
        let formal = if name == -3 && flags & 12 != 0 {
            inputs.last().copied()
        } else {
            usize::try_from(name).ok().filter(|i| inputs.contains(i))
        };
        let Some(formal) = formal else {
            return ret(0x80020004);
        };
        if mapped[formal].replace(n).is_some() {
            return ret(0x80020004);
        }
    }
    let mut remaining = (named..count).rev();
    for &i in &inputs {
        if mapped[i].is_none() {
            mapped[i] = remaining.next();
        }
    }
    let mut arguments = vec![instance];
    let mut retval = 0u16;
    let mut output_index = None;
    for (i, p) in func.parameters.iter().enumerate() {
        let Some(ty) = base(lib, &p.ty, 0) else {
            return ret(0x80004001);
        };
        if p.flags & 8 != 0 {
            let Some(child) = ty.child.as_ref().and_then(|t| base(lib, t, 0)) else {
                return ret(0x80004001);
            };
            if ty.vt != 26 || size(child.vt).is_none() || retval != 0 {
                return ret(0x80004001);
            }
            retval = child.vt;
            output_index = Some(arguments.len());
            arguments.push(0);
            continue;
        }
        if p.flags & 4 != 0 {
            arguments.push(lib.lcid);
            continue;
        }
        let n = mapped[i].unwrap();
        let at = values + n * 16;
        if ty.vt == 26 {
            let raw = ctx.cpu.read_mem(at, 16)?;
            let vt = u16::from_le_bytes(raw[..2].try_into().unwrap());
            let Some(child) = ty.child.as_ref().and_then(|t| base(lib, t, 0)) else {
                return ret(0x80004001);
            };
            let Some(len) = size(child.vt) else {
                return ret(0x80004001);
            };
            let pointer = u32::from_le_bytes(raw[8..12].try_into().unwrap());
            if vt != child.vt | 0x4000
                || !access(
                    ctx,
                    pointer,
                    len,
                    if p.flags & 2 != 0 {
                        Prot::READ | Prot::WRITE
                    } else {
                        Prot::READ
                    },
                )?
            {
                if argerr != 0 {
                    ctx.cpu.write_mem(argerr, &n.to_le_bytes())?;
                }
                return ret(TYPE_MISMATCH);
            }
            arguments.push(pointer);
        } else {
            let Some(words) = variant(ctx, at, ty.vt)? else {
                if argerr != 0 {
                    ctx.cpu.write_mem(argerr, &n.to_le_bytes())?;
                }
                return ret(TYPE_MISMATCH);
            };
            // The CE ARM COM ABI packs double words consecutively after
            // this (r1/r2), unlike the newer AAPCS even-register alignment.
            arguments.extend(words);
        }
    }
    if arguments.len() > 12 {
        return ret(BAD_COUNT);
    }
    let Some((frame, temp)) = com::begin(ctx, 128)? else {
        return ret(NO_MEMORY);
    };
    ctx.cpu.write_mem(temp + 64, &[0; 16])?;
    ctx.cpu.write_mem(temp + 64, &retval.to_le_bytes())?;
    if let Some(i) = output_index {
        arguments[i] = if retval == 12 { temp + 64 } else { temp + 72 };
    }
    frame.set(ctx, 0, result)?;
    frame.set(ctx, 1, u32::from(retval))?;
    frame.set(ctx, 3, exception)?;
    frame.call_args(ctx, 1, target, &arguments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mfc::tests::{drive_with, framework_setup};
    use pocket_cpu::{regs::ArmReg, Cpu};
    use pocket_snapshot::fields::FieldSet;
    #[test]
    fn native_getter_transfers_or_releases_bstr_and_restores_mid_invoke_after_metadata_release() {
        for published in [0, 1, 2] {
            for status in [0u32, 0x80070005] {
                let (mut cpu, mut k, mut d) = framework_setup();
                cpu.map_region(0x6000, 4096, Prot::ALL).unwrap();
                cpu.map_region(0x8000, 4096, Prot::READ | Prot::WRITE)
                    .unwrap();
                cpu.write_mem(0x1100, &0x1200u32.to_le_bytes()).unwrap();
                cpu.write_mem(0x121c, &0x6020u32.to_le_bytes()).unwrap();
                k.dynamic_exports.insert(
                    pocket_kernel::OLE32_MODULE_HANDLE,
                    LIB_METHODS
                        .iter()
                        .chain(INFO_METHODS.iter())
                        .enumerate()
                        .map(|(i, n)| (n.to_string(), 0x70040000 + i as u32 * 32))
                        .collect(),
                );
                let initial = k.heap.free_bytes();
                let mut metadata = (*super::super::tests::fixture()).clone();
                metadata.types[0].functions[0].kind = 1;
                let metadata = Arc::new(metadata);
                let thunk = pocket_kernel::Thunk {
                    thunk_va: 0x70001000,
                    iat_va: 0,
                    dll: "ole32.dll".into(),
                    binding: pocket_pe::ImportBinding::Name("automation_invoke".into()),
                    friendly_name: None,
                };
                let (lib, ti) = {
                    let mut ctx = CallCtx {
                        cpu: &mut cpu,
                        kernel: &mut k,
                        thunk: &thunk,
                    };
                    let lib =
                        new_object(&mut ctx, "fixture".into(), metadata.clone(), Kind::Library)
                            .unwrap();
                    let ti = new_object(
                        &mut ctx,
                        "fixture".into(),
                        metadata,
                        Kind::TypeInfo {
                            parent: lib,
                            index: 0,
                        },
                    )
                    .unwrap();
                    (lib, ti)
                };
                cpu.write_mem(0x1500, &[0; 16]).unwrap();
                cpu.write_mem(0x8000, &[0xcc; 16]).unwrap();
                let result = if published != 0 { 0x8000u32 } else { 0 };
                let sp = cpu.read_reg(ArmReg::Sp).unwrap();
                for (i, p) in [0x1500u32, result, 0x1600, 0x1700].iter().enumerate() {
                    cpu.write_mem(sp + i as u32 * 4, &p.to_le_bytes()).unwrap();
                }
                for (reg, arg) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                    .into_iter()
                    .zip([ti, 0x1100, 42, 2])
                {
                    cpu.write_reg(reg, arg).unwrap();
                }
                let mut returned = 0;
                let value = drive_with(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    thunk.clone(),
                    128,
                    |pc, cpu, k, _| {
                        assert_eq!(pc, 0x6020);
                        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0x1100);
                        let out = cpu.read_reg(ArmReg::R1).unwrap();
                        let block = k.heap.alloc(10).unwrap();
                        returned = block + 4;
                        cpu.write_mem(block, &2u32.to_le_bytes()).unwrap();
                        cpu.write_mem(returned, &[b'K', 0, 0, 0]).unwrap();
                        cpu.write_mem(out, &returned.to_le_bytes()).unwrap();
                        let mut ctx = CallCtx {
                            cpu,
                            kernel: k,
                            thunk: &thunk,
                        };
                        // Reentrant destruction cannot invalidate the active call plan.
                        assert_eq!(release(&mut ctx, ti), 0);
                        assert_eq!(release(&mut ctx, lib), 0);
                        let saved = ctx.kernel.capture_snapshot().unwrap();
                        let mut archive = Vec::new();
                        pocket_snapshot::fields::Plan::new(&saved)
                            .unwrap()
                            .write(&mut archive)
                            .unwrap();
                        pocket_kernel::KernelSnapshot::read_archive(&mut archive.as_slice())
                            .unwrap()
                            .restore(ctx.kernel)
                            .unwrap();
                        if published == 2 {
                            ctx.cpu.protect_region(0x8000, 4096, Prot::READ).unwrap();
                        }
                        status
                    },
                );
                assert_eq!(
                    value,
                    if status != 0 {
                        0x80020009
                    } else if published == 2 {
                        POINTER
                    } else {
                        0
                    }
                );
                if status != 0 {
                    assert_eq!(cpu.read_u32_le(0x161c).unwrap(), status);
                }
                if published == 1 && status == 0 {
                    assert_eq!(cpu.read_u16_le(0x8000).unwrap(), 8);
                    assert_eq!(cpu.read_u32_le(0x8008).unwrap(), returned);
                    let mut ctx = CallCtx {
                        cpu: &mut cpu,
                        kernel: &mut k,
                        thunk: &thunk,
                    };
                    crate::msxml::free_bstr(&mut ctx, returned).unwrap();
                } else {
                    assert!(k.heap.msize(returned - 4).is_none());
                }
                assert!(k.com.native.scopes.is_empty());
                assert_eq!(k.heap.free_bytes(), initial);
            }
        }
    }
    #[test]
    fn named_double_property_uses_ce_packed_abi_and_rejects_bad_variants_before_callback() {
        let (mut cpu, mut k, mut d) = framework_setup();
        cpu.map_region(0x6000, 4096, Prot::ALL).unwrap();
        cpu.write_mem(0x1100, &0x1200u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x121c, &0x6020u32.to_le_bytes()).unwrap();
        k.dynamic_exports.insert(
            pocket_kernel::OLE32_MODULE_HANDLE,
            LIB_METHODS
                .iter()
                .chain(INFO_METHODS.iter())
                .enumerate()
                .map(|(i, n)| (n.to_string(), 0x70040000 + i as u32 * 32))
                .collect(),
        );
        let mut metadata = (*super::super::tests::fixture()).clone();
        let f = &mut metadata.types[0].functions[0];
        f.kind = 1;
        f.invoke = 4;
        f.parameters[0].flags = 1;
        f.parameters[0].ty = TypeDesc {
            vt: 5,
            value: 0,
            child: None,
        };
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0x70001000,
            iat_va: 0,
            dll: "ole32.dll".into(),
            binding: pocket_pe::ImportBinding::Name("automation_invoke".into()),
            friendly_name: None,
        };
        let metadata = Arc::new(metadata);
        let (lib, ti) = {
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut k,
                thunk: &thunk,
            };
            let lib =
                new_object(&mut ctx, "double".into(), metadata.clone(), Kind::Library).unwrap();
            let ti = new_object(
                &mut ctx,
                "double".into(),
                metadata,
                Kind::TypeInfo {
                    parent: lib,
                    index: 0,
                },
            )
            .unwrap();
            (lib, ti)
        };
        // One named PROPERTYPUT argument, with the two double words immediately after this.
        for (i, v) in [0x1600u32, 0x1700, 1, 1].into_iter().enumerate() {
            cpu.write_mem(0x1500 + i as u32 * 4, &v.to_le_bytes())
                .unwrap();
        }
        cpu.write_mem(0x1700, &(-3i32).to_le_bytes()).unwrap();
        let sp = cpu.read_reg(ArmReg::Sp).unwrap();
        for (i, v) in [0x1500u32, 0, 0, 0x1800].into_iter().enumerate() {
            cpu.write_mem(sp + i as u32 * 4, &v.to_le_bytes()).unwrap();
        }
        for bad in [true, false] {
            let mut v = [0; 16];
            v[..2].copy_from_slice(&(if bad { 8u16 } else { 5 }).to_le_bytes());
            v[8..].copy_from_slice(&(-1.0f64).to_le_bytes());
            cpu.write_mem(0x1600, &v).unwrap();
            for (reg, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                .into_iter()
                .zip([ti, 0x1100, 42, 4])
            {
                cpu.write_reg(reg, v).unwrap();
            }
            if bad {
                let mut ctx = CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut k,
                    thunk: &thunk,
                };
                assert!(matches!(
                    invoke(&mut ctx).unwrap(),
                    DispatchOutcome::ReturnedR0(TYPE_MISMATCH)
                ));
                assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0);
                assert!(ctx.kernel.com.native.scopes.is_empty());
            } else {
                assert_eq!(
                    drive_with(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        thunk.clone(),
                        128,
                        |pc, cpu, _, _| {
                            assert_eq!(pc, 0x6020);
                            assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0x1100);
                            assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 0);
                            assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 0xbff00000);
                            0
                        }
                    ),
                    0
                );
            }
        }
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &thunk,
        };
        assert_eq!(release(&mut ctx, ti), 0);
        assert_eq!(release(&mut ctx, lib), 0);
        assert!(ctx.kernel.com.native.scopes.is_empty());
    }
}
