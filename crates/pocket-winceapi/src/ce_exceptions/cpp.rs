//! Native MSVC language handler for the legacy CE ARM FuncInfo and catch maps.
use super::walk::{
    call_funclet, get, put, restore_funclet_register, CONTINUE_SEARCH, EXECUTE_HANDLER,
    TARGET_UNWIND, UNWINDING,
};
use super::{
    guest_callbacks, read, ArmReg, CallCtx, DispatchOutcome, Frame, KernelError, Prot,
    CPP_EXCEPTION, WINCE,
};

const MAGIC: u32 = 0x19930520;
const MAX_ENTRIES: u32 = 4096;
const MAX_COPY: u32 = 1024 * 1024;
const CLEANUP: u32 = 1;
// Distinct phases identify active C++ propagation among other WinCE
// callbacks, even when guest code invokes another API from a destructor.
const CPP_CLEANUP: u32 = 0x43505001;
const COPY: u32 = 0x43505002;
const LEGACY_COPY: u32 = 2;

pub(super) fn uncaught(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let prefix = format!("{}{}:", WINCE.root, ctx.kernel.current_thread);
    for (name, &address) in &ctx.kernel.dynamic_exports[&owner] {
        if name.starts_with(&prefix) {
            let phase = address
                .checked_add(28)
                .ok_or_else(|| KernelError::Dispatch("invalid callback address".into()))?;
            if matches!(ctx.cpu.read_u32_le(phase)?, CPP_CLEANUP | COPY) {
                return Ok(DispatchOutcome::ReturnedR0(1));
            }
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}
const CATCH: u32 = 3;
const DESTROY: u32 = 4;
const CLEANUP_STATE: u32 = 0;
const DISPOSITION: u32 = 1;
const CONTINUATION: u32 = 3;
const SIMPLE: u32 = 1;
const BY_REFERENCE_ONLY: u32 = 2;
const HAS_VIRTUAL_BASE: u32 = 4;
const REFERENCE: u32 = 8;

struct FunctionInfo {
    states: i32,
    unwind: u32,
    try_count: u32,
    tries: u32,
    ip_count: u32,
    ip_map: u32,
}

#[derive(Clone, Copy)]
struct Catch {
    attributes: u32,
    descriptor: u32,
    displacement: i32,
    funclet: u32,
}

fn words<const N: usize>(
    ctx: &mut CallCtx<'_>,
    address: u32,
) -> Result<Option<[u32; N]>, KernelError> {
    Ok(read(ctx.cpu, address, (N as u32) * 4)?.map(|bytes| {
        std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()))
    }))
}

fn row<const N: usize>(
    ctx: &mut CallCtx<'_>,
    table: u32,
    index: u32,
) -> Result<Option<[u32; N]>, KernelError> {
    match index
        .checked_mul(N as u32 * 4)
        .and_then(|offset| table.checked_add(offset))
    {
        Some(address) if table != 0 => words(ctx, address),
        _ => Ok(None),
    }
}

impl FunctionInfo {
    fn read(ctx: &mut CallCtx<'_>, dispatcher: u32) -> Result<Option<Self>, KernelError> {
        let Some([_, entry, _, _]) = words(ctx, dispatcher)? else {
            return Ok(None);
        };
        let Some([_, _, _, info, _]) = words(ctx, entry)? else {
            return Ok(None);
        };
        let Some([magic, states, unwind, try_count, tries, ip_count, ip_map]) = words(ctx, info)?
        else {
            return Ok(None);
        };
        if !(MAGIC..=MAGIC + 2).contains(&(magic & 0x1fff_ffff))
            || states > MAX_ENTRIES
            || try_count > MAX_ENTRIES
            || ip_count > MAX_ENTRIES
        {
            return Ok(None);
        }
        Ok(Some(Self {
            states: states as i32,
            unwind,
            try_count,
            tries,
            ip_count,
            ip_map,
        }))
    }

    fn state(&self, ctx: &mut CallCtx<'_>, pc: u32) -> Result<i32, KernelError> {
        let mut state = -1;
        for index in 0..self.ip_count {
            let Some([ip, value]) = row(ctx, self.ip_map, index)? else {
                break;
            };
            if pc < ip & !1 {
                break;
            }
            state = value as i32;
        }
        Ok(state)
    }
}

impl Catch {
    fn read(ctx: &mut CallCtx<'_>, address: u32) -> Result<Option<Self>, KernelError> {
        let Some([attributes, descriptor, displacement, _, funclet]) = words(ctx, address)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            attributes,
            descriptor,
            displacement: displacement as i32,
            funclet,
        }))
    }
}

fn type_name(ctx: &mut CallCtx<'_>, descriptor: u32) -> Result<Option<Vec<u8>>, KernelError> {
    let Some(address) = descriptor.checked_add(8).filter(|_| descriptor != 0) else {
        return Ok(None);
    };
    let mut name = Vec::new();
    for offset in 0..512 {
        let Some(address) = address.checked_add(offset) else {
            break;
        };
        let Some(byte) = read(ctx.cpu, address, 1)? else {
            break;
        };
        if byte[0] == 0 {
            return Ok((!name.is_empty()).then_some(name));
        }
        name.push(byte[0]);
    }
    Ok(None)
}

fn conversion(
    ctx: &mut CallCtx<'_>,
    handler: Catch,
    throw_info: [u32; 4],
) -> Result<Option<u32>, KernelError> {
    if handler.descriptor == 0 {
        return Ok(Some(0));
    }
    let name = type_name(ctx, handler.descriptor)?;
    if name.is_none() && handler.attributes & 0x40 != 0 {
        return Ok(Some(0));
    }
    let Some([count]) = words(ctx, throw_info[3])? else {
        return Ok(None);
    };
    if count > MAX_ENTRIES || throw_info[0] & 7 & !handler.attributes != 0 {
        return Ok(None);
    }
    for i in 1..=count {
        let Some([address]) = row(ctx, throw_info[3], i)? else {
            break;
        };
        let Some([attributes, descriptor]) = words(ctx, address)? else {
            continue;
        };
        if attributes & BY_REFERENCE_ONLY != 0 && handler.attributes & REFERENCE == 0 {
            continue;
        }
        if descriptor != 0
            && (descriptor == handler.descriptor
                || name.is_some() && type_name(ctx, descriptor)? == name)
        {
            return Ok(Some(address));
        }
    }
    Ok(None)
}

// A CE catch record includes its nesting level before the funclet address.
fn find_catch(
    ctx: &mut CallCtx<'_>,
    info: &FunctionInfo,
    state: i32,
    throw_info: [u32; 4],
) -> Result<Option<(Catch, u32, i32)>, KernelError> {
    for index in 0..info.try_count {
        let Some([low, high, _, count, table]) = row(ctx, info.tries, index)? else {
            break;
        };
        if state < low as i32 || state > high as i32 || count > MAX_ENTRIES {
            continue;
        }
        for i in 0..count {
            let Some(address) = table.checked_add(i * 20).filter(|_| table != 0) else {
                break;
            };
            let Some(handler) = Catch::read(ctx, address)? else {
                break;
            };
            if let Some(conversion) = conversion(ctx, handler, throw_info)? {
                if !crate::guest_memory::access(ctx, handler.funclet & !1, 2, Prot::EXEC)? {
                    continue;
                }
                if low >= info.states as u32 {
                    continue;
                }
                let Some([previous, _]) = row(ctx, info.unwind, low)? else {
                    continue;
                };
                if (previous as i32) < -1 || previous as i32 >= low as i32 {
                    continue;
                }
                return Ok(Some((handler, conversion, previous as i32)));
            }
        }
    }
    Ok(None)
}

pub(crate) fn adjusted_ptr(
    ctx: &mut CallCtx<'_>,
    address: u32,
    offsets: [u32; 3],
) -> Result<Option<u32>, KernelError> {
    let [member, vbptr, vbase] = offsets.map(|word| word as i32);
    let mut base = address;
    if vbptr >= 0 {
        let Some(slot) = base.checked_add_signed(vbptr) else {
            return Ok(None);
        };
        let Some([table]) = words(ctx, slot)? else {
            return Ok(None);
        };
        if table == 0 {
            return Ok(None);
        }
        let Some(entry) = table.checked_add_signed(vbase) else {
            return Ok(None);
        };
        let Some([displacement]) = words(ctx, entry)? else {
            return Ok(None);
        };
        let Some(adjusted) = slot.checked_add_signed(displacement as i32) else {
            return Ok(None);
        };
        base = adjusted;
    }
    Ok(base.checked_add_signed(member))
}

pub(super) fn handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    if frame.fresh {
        frame.set(ctx, DISPOSITION, CONTINUE_SEARCH)?;
    }
    match dispatch(ctx, &frame) {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => {
            let disposition = frame.get(ctx, DISPOSITION)?;
            frame.finish(ctx, disposition)
        }
        Err(error) => {
            frame.finish(ctx, 0)?;
            Err(error)
        }
    }
}

fn dispatch(ctx: &mut CallCtx<'_>, frame: &Frame) -> Result<Option<DispatchOutcome>, KernelError> {
    let phase = match frame.phase(ctx)? {
        CPP_CLEANUP => CLEANUP,
        LEGACY_COPY => COPY,
        phase => phase,
    };
    if matches!(phase, CLEANUP | CATCH) {
        restore_funclet_register(ctx, frame)?;
    }
    let record = frame.arg(ctx, 0)?;
    let base = frame.arg(ctx, 1)?;
    let context = frame.arg(ctx, 2)?;
    let dispatcher = frame.arg(ctx, 3)?;
    let Some(info) = FunctionInfo::read(ctx, dispatcher)? else {
        return Ok(None);
    };
    if read(ctx.cpu, context, 72)?.is_none() {
        return Ok(None);
    }
    let Some([code, flags, _, _, count, magic, object, throw]) = words(ctx, record)? else {
        return Ok(None);
    };
    let cpp = code == CPP_EXCEPTION && count == 3 && magic == MAGIC && object != 0;
    let throw_info = if cpp { words(ctx, throw)? } else { None };
    if phase == CATCH {
        let continuation = ctx.cpu.read_reg(ArmReg::R0)?;
        if !crate::guest_memory::access(ctx, continuation & !1, 2, Prot::EXEC)? {
            return Err(KernelError::Dispatch(
                "CE C++ catch returned an invalid continuation".into(),
            ));
        }
        frame.set(ctx, CONTINUATION, continuation)?;
        if let Some([_, destructor, _, _]) = throw_info {
            if destructor != 0 {
                if !crate::guest_memory::access(ctx, destructor & !1, 2, Prot::EXEC)? {
                    return Err(KernelError::Dispatch(
                        "invalid CE C++ exception destructor".into(),
                    ));
                }
                return frame
                    .call(ctx, DESTROY, destructor, [object, 0, 0, 0])
                    .map(Some);
            }
        }
    }
    if matches!(phase, CATCH | DESTROY) {
        let continuation = frame.get(ctx, CONTINUATION)?;
        put(ctx, context + 64, &[continuation])?;
        return Ok(None);
    }
    let pc = get(ctx, dispatcher)?;
    let state = info.state(ctx, pc)?;
    if state < -1 || state >= info.states {
        return Ok(None);
    }
    if flags & UNWINDING == 0 {
        if let Some(throw_info) = throw_info {
            if let Some((handler, _, _)) = find_catch(ctx, &info, state, throw_info)? {
                put(ctx, dispatcher, &[handler.funclet])?;
                frame.set(ctx, DISPOSITION, EXECUTE_HANDLER)?;
                return Ok(None);
            }
        }
        return Ok(None);
    }
    let (selected, finish) = if flags & TARGET_UNWIND != 0 {
        let Some(throw_info) = throw_info else {
            return Ok(None);
        };
        let Some((handler, conversion, finish)) = find_catch(ctx, &info, state, throw_info)? else {
            return Ok(None);
        };
        (Some((handler, conversion)), finish)
    } else {
        (None, -1)
    };

    let mut next = if phase == CLEANUP {
        frame.get(ctx, CLEANUP_STATE)? as i32
    } else {
        state
    };
    if phase != COPY {
        while next > finish && next >= 0 && next < info.states {
            let Some([previous, cleanup]) = row(ctx, info.unwind, next as u32)? else {
                return Ok(None);
            };
            if previous as i32 >= next || (previous as i32) < -1 {
                return Err(KernelError::Dispatch(
                    "invalid CE C++ unwind state chain".into(),
                ));
            }
            next = previous as i32;
            if cleanup != 0 {
                if !crate::guest_memory::access(ctx, cleanup & !1, 2, Prot::EXEC)? {
                    return Err(KernelError::Dispatch(
                        "invalid CE C++ cleanup funclet".into(),
                    ));
                }
                frame.set(ctx, CLEANUP_STATE, previous)?;
                let phase = if cpp { CPP_CLEANUP } else { CLEANUP };
                return call_funclet(ctx, frame, phase, cleanup, base, [0; 4]).map(Some);
            }
        }
    }
    if let Some((handler, conversion)) = selected {
        if phase == COPY {
            let destination = base
                .checked_add_signed(handler.displacement)
                .ok_or_else(|| KernelError::Dispatch("invalid CE C++ catch copy address".into()))?;
            crate::cpp_runtime::finish_catch_copy(ctx, throw, conversion, destination)?;
        } else if conversion != 0 && handler.displacement != 0 {
            let Some([properties, _, member, vbptr, vbase, bytes, constructor]) =
                words(ctx, conversion)?
            else {
                return Ok(None);
            };
            let Some(destination) = base.checked_add_signed(handler.displacement) else {
                return Ok(None);
            };
            let offsets = [member, vbptr, vbase];
            let reference = handler.attributes & REFERENCE != 0;
            let size = if reference { 4 } else { bytes };
            if size > MAX_COPY || !crate::guest_memory::access(ctx, destination, size, Prot::WRITE)?
            {
                return Err(KernelError::Dispatch(
                    "invalid CE C++ catch object destination".into(),
                ));
            }
            if !reference && properties & SIMPLE != 0 {
                let Some(bytes) = read(ctx.cpu, object, size)? else {
                    return Ok(None);
                };
                if size == 4 {
                    let value = u32::from_le_bytes(bytes.try_into().unwrap());
                    let value = if value == 0 {
                        0
                    } else {
                        let Some(value) = adjusted_ptr(ctx, value, offsets)? else {
                            return Ok(None);
                        };
                        value
                    };
                    put(ctx, destination, &[value])?;
                } else {
                    ctx.cpu.write_mem(destination, &bytes)?;
                }
            } else {
                let Some(adjusted) = adjusted_ptr(ctx, object, offsets)? else {
                    return Ok(None);
                };
                if reference {
                    put(ctx, destination, &[adjusted])?;
                } else if constructor != 0 {
                    if !crate::guest_memory::access(ctx, constructor & !1, 2, Prot::EXEC)? {
                        return Err(KernelError::Dispatch(
                            "invalid CE C++ catch copy constructor".into(),
                        ));
                    }
                    return frame
                        .call(
                            ctx,
                            COPY,
                            constructor,
                            [
                                destination,
                                adjusted,
                                u32::from(properties & HAS_VIRTUAL_BASE != 0),
                                0,
                            ],
                        )
                        .map(Some);
                } else {
                    let Some(bytes) = read(ctx.cpu, adjusted, size)? else {
                        return Ok(None);
                    };
                    ctx.cpu.write_mem(destination, &bytes)?;
                }
            }
        }
        return call_funclet(ctx, frame, CATCH, handler.funclet, base, [0; 4]).map(Some);
    }
    Ok(None)
}
