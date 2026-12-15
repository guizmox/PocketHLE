//! Two-pass exception dispatch. All pending state lives in a shared WinCE
//! frame and its owned guest allocation, including across checkpoints.
use super::{
    filter_target, guest_callbacks, handler_target, read, restore_context, stop, unwind, ArmReg,
    CallCtx, DispatchOutcome, Frame, KernelError, Prot, CONTEXT_BYTES, CONTEXT_OFFSET,
    FILTER_PHASE, HANDLER_PHASE, NONCONTINUABLE, RECORD_OFFSET, WINCE,
};

const SEARCH: u32 = 0x45585331;
const UNWIND: u32 = 0x45585332;
const MAX_FRAMES: u32 = 256;
const CONTINUE_EXECUTION: u32 = 0;
pub(super) const CONTINUE_SEARCH: u32 = 1;
pub(super) const EXECUTE_HANDLER: u32 = 4;
const INVALID_DISPOSITION: u32 = 0xc0000026;
pub(super) const UNWINDING: u32 = 2;
pub(super) const TARGET_UNWIND: u32 = 0x20;

const VIRTUAL: u32 = CONTEXT_OFFSET + CONTEXT_BYTES;
const HANDLER_CONTEXT: u32 = VIRTUAL + CONTEXT_BYTES;
const FUNCTION: u32 = HANDLER_CONTEXT + CONTEXT_BYTES;
const DISPATCHER: u32 = FUNCTION + 20;
pub(super) const SCRATCH_BYTES: u32 = DISPATCHER + 16;

const LOCATION: u32 = 5;
const STEPS: u32 = 6;
const TARGET_SP: u32 = 7;
const TARGET_LOCATION: u32 = 8;
const TARGET_PC: u32 = 9;

pub(super) fn get(ctx: &mut CallCtx<'_>, address: u32) -> Result<u32, KernelError> {
    Ok(ctx.cpu.read_u32_le(address)?)
}

pub(super) fn put(ctx: &mut CallCtx<'_>, address: u32, values: &[u32]) -> Result<(), KernelError> {
    for (offset, value) in values.iter().enumerate() {
        ctx.cpu
            .write_mem(address + offset as u32 * 4, &value.to_le_bytes())?;
    }
    Ok(())
}

fn registers(ctx: &mut CallCtx<'_>, context: u32) -> Result<[u32; 17], KernelError> {
    let mut values = [0; 17];
    for (index, value) in values.iter_mut().enumerate() {
        *value = get(ctx, context + 4 + index as u32 * 4)?;
    }
    Ok(values)
}

pub(super) fn is_walking(phase: u32) -> bool {
    matches!(phase, SEARCH | UNWIND | HANDLER_PHASE)
}

pub(super) fn start(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
    buffer: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if !ctx.kernel.image_metadata.ce_function_tables.is_empty() {
        reset(ctx, frame, buffer)?;
        if let Some(outcome) = step(ctx, frame, buffer, SEARCH, false)? {
            return Ok(Some(outcome));
        }
    }
    fallback(ctx, frame, buffer)
}

// Try the registered CE routine after frame handlers. Unlike the top-level
// filter it takes four arguments and returns EXCEPTION_DISPOSITION.
fn fallback(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
    buffer: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if let Some(target) = handler_target(ctx)? {
        let context = buffer + CONTEXT_OFFSET;
        let sp = get(ctx, context + 56)?;
        let pc = get(ctx, context + 64)?;
        frame.set(ctx, super::HANDLER_TARGET, target)?;
        // There is no RUNTIME_FUNCTION for a process-level fallback.
        put(ctx, buffer + DISPATCHER, &[pc, 0, sp, context])?;
        return frame
            .call(
                ctx,
                HANDLER_PHASE,
                target,
                [buffer + RECORD_OFFSET, sp, context, buffer + DISPATCHER],
            )
            .map(Some);
    }
    filter(ctx, frame, buffer)
}

fn filter(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
    buffer: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    filter_target(ctx)?
        .map(|target| frame.call(ctx, FILTER_PHASE, target, [buffer, 0, 0, 0]))
        .transpose()
}

fn reset(ctx: &mut CallCtx<'_>, frame: &Frame, buffer: u32) -> Result<(), KernelError> {
    let first = registers(ctx, buffer + CONTEXT_OFFSET)?;
    let pc = if frame.get(ctx, 3)? == 0 {
        callsite(&first)
    } else {
        first[15]
    };
    put(ctx, buffer + VIRTUAL, &[super::CONTEXT_ARM_FULL])?;
    put(ctx, buffer + VIRTUAL + 4, &first)?;
    frame.set(ctx, LOCATION, pc)?;
    frame.set(ctx, STEPS, 0)
}

fn callsite(registers: &[u32; 17]) -> u32 {
    registers[15].saturating_sub(if registers[16] & 0x20 == 0 { 4 } else { 2 })
}

fn step(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
    buffer: u32,
    phase: u32,
    mut advance: bool,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let mut current = registers(ctx, buffer + VIRTUAL)?;
    let mut location = frame.get(ctx, LOCATION)?;
    let already_visited = frame.get(ctx, STEPS)?;
    for index in already_visited..MAX_FRAMES {
        let function = unwind::function(ctx, location)?;
        let target = phase == UNWIND
            && current[13] == frame.get(ctx, TARGET_SP)?
            && location == frame.get(ctx, TARGET_LOCATION)?;
        let Some(next) = unwind::caller(ctx, current, location, function)? else {
            return Ok(None);
        };
        let establisher = next.registers[13];
        if !advance && next.in_body {
            if let Some(function) = function.filter(|f| f.handler != 0) {
                if !crate::guest_memory::access(ctx, function.handler & !1, 2, Prot::EXEC)? {
                    return Ok(None);
                }
                let context = if phase == SEARCH {
                    buffer + CONTEXT_OFFSET
                } else {
                    buffer + HANDLER_CONTEXT
                };
                if phase == UNWIND {
                    let flags =
                        frame.get(ctx, 1)? | UNWINDING | if target { TARGET_UNWIND } else { 0 };
                    put(ctx, buffer + RECORD_OFFSET + 4, &[flags])?;
                    // The termination handler sees the target IP, while the
                    // dispatcher context retains the frame's control PC.
                    put(ctx, context, &[super::CONTEXT_ARM_FULL])?;
                    put(ctx, context + 4, &current)?;
                    let pc = frame.get(ctx, TARGET_PC)?;
                    put(ctx, context + 64, &[pc])?;
                }
                put(
                    ctx,
                    buffer + FUNCTION,
                    &[
                        function.start,
                        function.end,
                        function.handler,
                        function.data,
                        function.prologue,
                    ],
                )?;
                put(
                    ctx,
                    buffer + DISPATCHER,
                    &[location, buffer + FUNCTION, establisher, context],
                )?;
                frame.set(ctx, LOCATION, location)?;
                frame.set(ctx, STEPS, index)?;
                return frame
                    .call(
                        ctx,
                        phase,
                        function.handler,
                        [
                            buffer + RECORD_OFFSET,
                            establisher,
                            context,
                            buffer + DISPATCHER,
                        ],
                    )
                    .map(Some);
            }
        }
        current = next.registers;
        location = callsite(&current);
        put(ctx, buffer + VIRTUAL + 4, &current)?;
        advance = false;
    }
    Ok(None)
}

enum Action {
    Call(DispatchOutcome),
    Restore([u32; 17], u32),
    Halt(u32),
}

pub(super) fn resume(ctx: &mut CallCtx<'_>, frame: Frame) -> Result<DispatchOutcome, KernelError> {
    let action = resume_inner(ctx, &frame);
    match action {
        Ok(Action::Call(outcome)) => Ok(outcome),
        action => {
            frame.finish(ctx, 0)?;
            match action? {
                Action::Halt(code) => Ok(stop(ctx, code)),
                Action::Restore(context, psr) => restore_context(ctx, context, psr, false),
                Action::Call(_) => unreachable!(),
            }
        }
    }
}

fn resume_inner(ctx: &mut CallCtx<'_>, frame: &Frame) -> Result<Action, KernelError> {
    let phase = frame.phase(ctx)?;
    let buffer = frame.get(ctx, 2)?;
    let result = ctx.cpu.read_reg(ArmReg::R0)?;
    if phase == HANDLER_PHASE {
        return match result {
            CONTINUE_EXECUTION if frame.get(ctx, 1)? & 1 != 0 => Ok(Action::Halt(NONCONTINUABLE)),
            CONTINUE_EXECUTION => Ok(Action::Restore(
                registers(ctx, buffer + CONTEXT_OFFSET)?,
                frame.get(ctx, 4)?,
            )),
            CONTINUE_SEARCH => match filter(ctx, frame, buffer)? {
                Some(outcome) => Ok(Action::Call(outcome)),
                None => Ok(Action::Halt(frame.get(ctx, 0)?)),
            },
            _ => Ok(Action::Halt(INVALID_DISPOSITION)),
        };
    }
    let location = frame.get(ctx, LOCATION)?;
    let current = registers(ctx, buffer + VIRTUAL)?;
    let target = phase == UNWIND
        && current[13] == frame.get(ctx, TARGET_SP)?
        && location == frame.get(ctx, TARGET_LOCATION)?;
    let code = frame.get(ctx, 0)?;
    if phase == SEARCH && result == EXECUTE_HANDLER {
        let target = get(ctx, buffer + DISPATCHER)?;
        let instruction_bytes = if target & 1 == 0 { 4 } else { 2 };
        if (target & !1) % instruction_bytes != 0
            || !crate::guest_memory::access(ctx, target & !1, instruction_bytes, Prot::EXEC)?
        {
            return Ok(Action::Halt(INVALID_DISPOSITION));
        }
        frame.set(ctx, TARGET_SP, current[13])?;
        frame.set(ctx, TARGET_LOCATION, location)?;
        frame.set(ctx, TARGET_PC, target)?;
        reset(ctx, frame, buffer)?;
        return Ok(
            step(ctx, frame, buffer, UNWIND, false)?.map_or(Action::Halt(code), Action::Call)
        );
    }
    if (phase == SEARCH && result == CONTINUE_EXECUTION) || (target && result == CONTINUE_SEARCH) {
        let psr = frame.get(ctx, 4)?;
        let context = if target {
            let mut context = current;
            let target_pc = get(ctx, buffer + HANDLER_CONTEXT + 64)?;
            context[0] = code;
            context[15] = target_pc & !1;
            context[16] = (context[16] & !0x20) | ((target_pc & 1) << 5);
            context
        } else {
            if frame.get(ctx, 1)? & 1 != 0 {
                return Ok(Action::Halt(NONCONTINUABLE));
            }
            registers(ctx, buffer + CONTEXT_OFFSET)?
        };
        return Ok(Action::Restore(context, psr));
    }
    if result != CONTINUE_SEARCH {
        return Ok(Action::Halt(INVALID_DISPOSITION));
    }
    if let Some(outcome) = step(ctx, frame, buffer, phase, true)? {
        return Ok(Action::Call(outcome));
    }
    if phase == SEARCH {
        if let Some(outcome) = fallback(ctx, frame, buffer)? {
            return Ok(Action::Call(outcome));
        }
    }
    Ok(Action::Halt(code))
}

const C_FILTER: u32 = 1;
const C_TERMINATION: u32 = 2;
const C_DISPOSITION: u32 = 4;
const C_POINTERS: u32 = 5;
const MAX_SCOPES: u32 = 4096;

/// CE's scope-table language handler. The dispatcher owns search/unwind;
/// this handler only calls the scopes for the supplied frame.
pub(super) fn c_specific(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    let outcome = c_scope(ctx, &frame);
    match outcome {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => {
            let disposition = frame.get(ctx, C_DISPOSITION)?;
            frame.finish(ctx, disposition)
        }
        Err(error) => {
            frame.finish(ctx, 0)?;
            Err(error)
        }
    }
}

fn c_scope(ctx: &mut CallCtx<'_>, frame: &Frame) -> Result<Option<DispatchOutcome>, KernelError> {
    if frame.fresh {
        frame.set(ctx, C_DISPOSITION, CONTINUE_SEARCH)?;
    } else if matches!(frame.phase(ctx)?, C_FILTER | C_TERMINATION) {
        restore_funclet_register(ctx, frame)?;
    }
    let record = frame.arg(ctx, 0)?;
    let base = frame.arg(ctx, 1)?;
    let context = frame.arg(ctx, 2)?;
    let dispatcher = frame.arg(ctx, 3)?;
    for (address, bytes) in [(record, 80), (context, 72), (dispatcher, 16)] {
        if read(ctx.cpu, address, bytes)?.is_none() {
            return Ok(None);
        }
    }
    let function = get(ctx, dispatcher + 4)?;
    let Some(entry) = read(ctx.cpu, function, 20)? else {
        return Ok(None);
    };
    let table = u32::from_le_bytes(entry[12..16].try_into().unwrap());
    if !crate::guest_memory::access(ctx, table, 4, Prot::READ)? {
        return Ok(None);
    }
    let count = get(ctx, table)?;
    if count > MAX_SCOPES {
        return Ok(None);
    }
    let flags = get(ctx, record + 4)?;
    let pc = if frame.fresh {
        let pc = get(ctx, dispatcher)?;
        frame.set(ctx, 0, pc)?;
        pc
    } else {
        frame.get(ctx, 0)?
    };
    let start = if frame.fresh { 0 } else { frame.get(ctx, 1)? };
    if frame.phase(ctx)? == C_FILTER {
        match ctx.cpu.read_reg(ArmReg::R0)? as i32 {
            0 => (),
            result => {
                let disposition = if result < 0 {
                    CONTINUE_EXECUTION
                } else {
                    let jump = frame.get(ctx, 2)?;
                    put(ctx, dispatcher, &[jump])?;
                    EXECUTE_HANDLER
                };
                frame.set(ctx, C_DISPOSITION, disposition)?;
                return Ok(None);
            }
        }
    }
    for i in start..count {
        let Some(address) = table.checked_add(4 + i * 16) else {
            break;
        };
        let Some(bytes) = read(ctx.cpu, address, 16)? else {
            break;
        };
        let mut words = bytes
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()));
        let begin = words.next().unwrap();
        let end = words.next().unwrap();
        let handler = words.next().unwrap();
        let jump = words.next().unwrap();
        if !(begin..end).contains(&pc) {
            continue;
        }
        if flags & UNWINDING != 0 {
            let target = get(ctx, context + 64)?;
            if (begin..end).contains(&target) || (jump != 0 && target == jump & !1) {
                break;
            }
            if jump == 0 && crate::guest_memory::access(ctx, handler & !1, 2, Prot::EXEC)? {
                frame.set(ctx, 1, i + 1)?;
                put(ctx, dispatcher, &[end.saturating_add(4)])?;
                return call_funclet(ctx, frame, C_TERMINATION, handler, base, [1, base, 0, 0])
                    .map(Some);
            }
        } else if jump != 0 {
            if handler == 1 {
                put(ctx, dispatcher, &[jump])?;
                frame.set(ctx, C_DISPOSITION, EXECUTE_HANDLER)?;
                return Ok(None);
            }
            if crate::guest_memory::access(ctx, handler & !1, 2, Prot::EXEC)? {
                let mut pointers = frame.get(ctx, C_POINTERS)?;
                if pointers == 0 {
                    let DispatchOutcome::ReturnedR0(allocated) = crate::coredll::do_alloc(ctx, 8)?
                    else {
                        break;
                    };
                    if allocated == 0 {
                        break;
                    }
                    if let Err(error) = frame.own(ctx, allocated) {
                        ctx.kernel.heap.free(allocated);
                        return Err(error);
                    }
                    frame.set(ctx, C_POINTERS, allocated)?;
                    pointers = allocated;
                }
                put(ctx, pointers, &[record, context])?;
                frame.set(ctx, 1, i + 1)?;
                frame.set(ctx, 2, jump)?;
                return call_funclet(ctx, frame, C_FILTER, handler, base, [pointers, base, 0, 0])
                    .map(Some);
            }
        }
    }
    Ok(None)
}

// CE funclets reference the owning function through its frame register.
const FRAME_REGISTER: u32 = 42;
const FRAME_REGISTER_VALUE: u32 = 43;
pub(super) fn call_funclet(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
    phase: u32,
    target: u32,
    base: u32,
    arguments: [u32; 4],
) -> Result<DispatchOutcome, KernelError> {
    let thumb = target & 1;
    let register = if thumb != 0 { ArmReg::R7 } else { ArmReg::R11 };
    let original = ctx.cpu.read_reg(register)?;
    frame.set(ctx, FRAME_REGISTER, thumb)?;
    frame.set(ctx, FRAME_REGISTER_VALUE, original)?;
    let outcome = frame.call(ctx, phase, target, arguments)?;
    ctx.cpu.write_reg(register, base)?;
    Ok(outcome)
}

pub(super) fn restore_funclet_register(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
) -> Result<(), KernelError> {
    let register = if frame.get(ctx, FRAME_REGISTER)? != 0 {
        ArmReg::R7
    } else {
        ArmReg::R11
    };
    let original = frame.get(ctx, FRAME_REGISTER_VALUE)?;
    ctx.cpu.write_reg(register, original)?;
    Ok(())
}
