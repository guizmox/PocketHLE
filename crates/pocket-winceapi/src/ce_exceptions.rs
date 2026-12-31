//! Guest software exceptions and the process unhandled-exception filter.
//! MFC HLE exceptions retain their own runtime unwinder.
use crate::{
    guest_callbacks::{self, Frame, WINCE},
    CallCtx, WinCeDispatcher,
};
use pocket_cpu::regs::ArmReg;
use pocket_cpu::{Cpu, CpuError, Prot};
use pocket_kernel::{DispatchOutcome, KernelError};
mod cpp;
pub(crate) use cpp::adjusted_ptr;
mod unwind;
mod walk;
const CPP_EXCEPTION: u32 = 0xe06d7363;
pub(super) fn owns_cpp_handler(handler: crate::Handler) -> bool {
    [throw as crate::Handler, cpp::uncaught, cpp::handler]
        .into_iter()
        .any(|registered| std::ptr::fn_addr_eq(handler, registered))
}

pub fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("__CxxThrowException", throw as crate::Handler),
        ("uncaught_exception", cpp::uncaught),
        ("RaiseException", raise_exception),
        ("SetExceptionHandler", set_handler),
        ("SetUnhandledExceptionFilter", set_filter),
        ("UnhandledExceptionFilter", unhandled_filter),
        ("_XcptFilter", xcpt_filter),
        (FAULT_RETURN, resume_fault),
        ("__C_specific_handler", walk::c_specific),
        ("__CxxFrameHandler", cpp::handler),
        ("__CxxFrameHandler3", cpp::handler),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
}
fn read(cpu: &mut dyn Cpu, p: u32, n: u32) -> Result<Option<Vec<u8>>, KernelError> {
    if p == 0 || p.checked_add(n).is_none() {
        return Ok(None);
    }
    match cpu.check_guest_access(p, n, Prot::READ) {
        Ok(()) => Ok(Some(cpu.read_mem(p, n)?)),
        Err(e @ CpuError::ImageOutOfMemory { .. }) => Err(e.into()),
        Err(_) => Ok(None),
    }
}
fn exception_type(cpu: &mut dyn Cpu, p: u32) -> Result<Option<String>, KernelError> {
    let Some(info) = read(cpu, p, 16)? else {
        return Ok(None);
    };
    let catches = u32::from_le_bytes(info[12..].try_into().unwrap());
    let Some(catches) = read(cpu, catches, 8)? else {
        return Ok(None);
    };
    let count = u32::from_le_bytes(catches[..4].try_into().unwrap());
    if !(1..=64).contains(&count) {
        return Ok(None);
    }
    let ty = u32::from_le_bytes(catches[4..].try_into().unwrap());
    let Some(ty) = read(cpu, ty, 8)? else {
        return Ok(None);
    };
    let p = u32::from_le_bytes(ty[4..].try_into().unwrap());
    let Some(p) = p.checked_add(8) else {
        return Ok(None);
    };
    let mut name = Vec::new();
    for i in 0..512 {
        let Some(p) = p.checked_add(i) else {
            return Ok(None);
        };
        let Some(byte) = read(cpu, p, 1)? else {
            return Ok(None);
        };
        let byte = byte[0];
        if byte == 0 {
            return Ok(String::from_utf8(name).ok().filter(|s| !s.is_empty()));
        }
        if !byte.is_ascii_graphic() {
            return Ok(None);
        }
        name.push(byte);
    }
    Ok(None)
}
const FAULT_RETURN: &str = "__PocketHLEExceptionFilterReturn";
// Guest-owned slot after walk::TARGET_PC. Preserve the actual callee even
// if it changes its own registration while handling an exception.
const HANDLER_TARGET: u32 = 10;
const HANDLER_PHASE: u32 = 0x45584844;
const FILTER_PHASE: u32 = 0x45584350;
const AV: u32 = 0xc0000005;
const NONCONTINUABLE: u32 = 0xc0000025;
const INVALID_PARAMETER: u32 = 0xc000000d;
const MAX_PARAMETERS: usize = 15;
const RECORD_OFFSET: u32 = 8;
const CONTEXT_OFFSET: u32 = RECORD_OFFSET + 80;
// Pre-NT ARM CE CONTEXT. The integer/control prefix is valid, and the
// zeroed tail reserves space for the optional hardware-specific registers.
const CONTEXT_ARM_FULL: u32 = 0x43;
const CONTEXT_BYTES: u32 = 512;
const REGISTERS: [ArmReg; 17] = [
    ArmReg::R0,
    ArmReg::R1,
    ArmReg::R2,
    ArmReg::R3,
    ArmReg::R4,
    ArmReg::R5,
    ArmReg::R6,
    ArmReg::R7,
    ArmReg::R8,
    ArmReg::R9,
    ArmReg::R10,
    ArmReg::R11,
    ArmReg::R12,
    ArmReg::Sp,
    ArmReg::Lr,
    ArmReg::Pc,
    ArmReg::Cpsr,
];

fn stop(ctx: &mut CallCtx<'_>, code: u32) -> DispatchOutcome {
    ctx.kernel.record_process_exit(code);
    DispatchOutcome::Halt
}

fn set_filter(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    if target != 0 && !valid_handler(ctx, target)? {
        crate::coredll::set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let previous = std::mem::replace(&mut ctx.kernel.ce_runtime.exception_filter, target);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

// pkfuncs.h: void SetExceptionHandler(PEXCEPTION_ROUTINE).
// Scope the fallback to this emulated process. Never install a host handler.
fn set_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    if target == 0 || valid_handler(ctx, target)? {
        ctx.kernel.ce_runtime.exception_handler = target;
    } else {
        crate::coredll::set_thread_error(ctx, 87);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn valid_handler(ctx: &mut CallCtx<'_>, target: u32) -> Result<bool, KernelError> {
    if ctx.cpu.arch() != pocket_cpu::Arch::Arm
        || target < 0x1000
        || (target & 1 == 0 && !target.is_multiple_of(4))
    {
        return Ok(false);
    }
    let size = if target & 1 == 0 { 4 } else { 2 };
    crate::guest_memory::access(ctx, target & !1, size, Prot::EXEC)
}

fn handler_target(ctx: &mut CallCtx<'_>) -> Result<Option<u32>, KernelError> {
    let target = ctx.kernel.ce_runtime.exception_handler;
    if !valid_handler(ctx, target)? || fallback_active(ctx, None)? {
        return Ok(None);
    }
    Ok(Some(target))
}

// A nested fault can reach a distinct process filter, but cannot call
// the same routine again using the incompatible filter ABI.
fn fallback_active(ctx: &mut CallCtx<'_>, filter: Option<u32>) -> Result<bool, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let prefix = format!("{}{}:", WINCE.root, ctx.kernel.current_thread);
    let locations = ctx.kernel.dynamic_exports[&owner]
        .iter()
        .filter_map(|(name, &address)| name.starts_with(&prefix).then_some(address))
        .collect::<Vec<_>>();
    for address in locations {
        match ctx.cpu.read_u32_le(address + 28)? {
            FILTER_PHASE => return Ok(true),
            HANDLER_PHASE => {
                let Some(filter) = filter else {
                    return Ok(true);
                };
                let called = ctx.cpu.read_u32_le(address + 48 + HANDLER_TARGET * 4)?;
                // Checkpoints created before the target slot was used contain zero.
                if called == 0 || (called & !1) == (filter & !1) {
                    return Ok(true);
                }
            }
            _ => {}
        }
    }
    Ok(false)
}

fn filter_target(ctx: &mut CallCtx<'_>) -> Result<Option<u32>, KernelError> {
    let target = ctx.kernel.ce_runtime.exception_filter;
    if !valid_handler(ctx, target)? || fallback_active(ctx, Some(target))? {
        return Ok(None);
    }
    Ok(Some(target))
}

fn write_word(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// SEH can swallow a fault completely: the guest unwinds, runs destructors and
/// exits with a success status. Record where it started before that happens.
fn log_exception(ctx: &mut CallCtx<'_>, code: u32, address: u32, parameters: &[u32], fault: bool) {
    let level = if fault {
        log::Level::Info
    } else {
        log::Level::Debug
    };
    if !log::log_enabled!(level) || ctx.cpu.arch() != pocket_cpu::Arch::Arm {
        return;
    }
    let mut registers = String::new();
    for register in REGISTERS {
        if let Ok(value) = ctx.cpu.read_reg(register) {
            registers.push_str(&format!(" {register:?}={value:08x}"));
        }
    }
    log::log!(
        level,
        "guest exception 0x{code:08x} at 0x{address:08x} (thread {}, parameters {parameters:08x?}):{registers}",
        ctx.kernel.current_thread
    );
}

fn dispatch_exception(
    ctx: &mut CallCtx<'_>,
    code: u32,
    flags: u32,
    address: u32,
    parameters: &[u32],
    fault: bool,
) -> Result<Option<DispatchOutcome>, KernelError> {
    log_exception(ctx, code, address, parameters, fault);
    if ctx.cpu.arch() != pocket_cpu::Arch::Arm
        || (ctx.kernel.image_metadata.ce_function_tables.is_empty()
            && handler_target(ctx)?.is_none()
            && filter_target(ctx)?.is_none())
    {
        return Ok(None);
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let bytes = walk::SCRATCH_BYTES;
    let DispatchOutcome::ReturnedR0(buffer) = crate::coredll::do_alloc(ctx, bytes)? else {
        return Ok(None);
    };
    if buffer == 0 {
        return Ok(None);
    }
    let frame = match Frame::enter(ctx, WINCE, owner) {
        Ok(frame) => frame,
        Err(error) => {
            ctx.kernel.heap.free(buffer);
            return Err(error);
        }
    };
    if let Err(error) = frame.own(ctx, buffer) {
        ctx.kernel.heap.free(buffer);
        frame.finish(ctx, 0)?;
        return Err(error);
    }
    let result = (|| {
        frame.set(ctx, 0, code)?;
        frame.set(ctx, 1, flags)?;
        frame.set(ctx, 2, buffer)?;
        frame.set(ctx, 3, u32::from(fault))?;
        let cpsr = ctx.cpu.read_reg(ArmReg::Cpsr)?;
        frame.set(ctx, 4, cpsr)?;
        let mut bytes = [0; walk::SCRATCH_BYTES as usize];
        write_word(&mut bytes, 0, buffer + RECORD_OFFSET);
        write_word(&mut bytes, 4, buffer + CONTEXT_OFFSET);
        let record = RECORD_OFFSET as usize;
        write_word(&mut bytes, record, code);
        write_word(&mut bytes, record + 4, flags);
        write_word(&mut bytes, record + 12, address & !1);
        write_word(&mut bytes, record + 16, parameters.len() as u32);
        for (index, value) in parameters.iter().enumerate() {
            write_word(&mut bytes, record + 20 + 4 * index, *value);
        }
        let context = CONTEXT_OFFSET as usize;
        write_word(&mut bytes, context, CONTEXT_ARM_FULL);
        for (index, register) in REGISTERS.into_iter().enumerate() {
            let value = match register {
                ArmReg::Pc => address & !1,
                ArmReg::Cpsr if !fault => (cpsr & !0x20) | ((address & 1) << 5),
                _ => ctx.cpu.read_reg(register)?,
            };
            write_word(&mut bytes, context + 4 + 4 * index, value);
        }
        ctx.cpu.write_mem(buffer, &bytes)?;
        walk::start(ctx, &frame, buffer)
    })();
    match result {
        Ok(Some(outcome)) => Ok(Some(outcome)),
        Ok(None) => {
            frame.finish(ctx, 0)?;
            Ok(None)
        }
        Err(error) => {
            frame.finish(ctx, 0)?;
            Err(error)
        }
    }
}

fn finish_exception(ctx: &mut CallCtx<'_>, frame: Frame) -> Result<DispatchOutcome, KernelError> {
    if walk::is_walking(frame.phase(ctx)?) {
        return walk::resume(ctx, frame);
    }
    let result = ctx.cpu.read_reg(ArmReg::R0)?;
    let code = frame.get(ctx, 0)?;
    let flags = frame.get(ctx, 1)?;
    let context = frame.get(ctx, 2)?.checked_add(CONTEXT_OFFSET);
    let fault = frame.get(ctx, 3)? != 0;
    let original_cpsr = frame.get(ctx, 4)?;
    if result != u32::MAX || flags & 1 != 0 {
        frame.finish(ctx, 0)?;
        return Ok(stop(
            ctx,
            if result == u32::MAX {
                NONCONTINUABLE
            } else {
                code
            },
        ));
    }
    let mut values = [0; REGISTERS.len()];
    let read = (|| {
        let Some(context) = context else {
            return Ok(false);
        };
        if !crate::guest_memory::access(ctx, context, 72, Prot::READ)? {
            return Ok(false);
        }
        for (index, value) in values.iter_mut().enumerate() {
            *value = ctx.cpu.read_u32_le(context + 4 + 4 * index as u32)?;
        }
        Ok::<bool, KernelError>(true)
    })();
    frame.finish(ctx, 0)?;
    if !read? {
        return Ok(stop(ctx, INVALID_PARAMETER));
    }
    restore_context(ctx, values, original_cpsr, fault)
}

fn restore_context(
    ctx: &mut CallCtx<'_>,
    values: [u32; 17],
    original_cpsr: u32,
    fault: bool,
) -> Result<DispatchOutcome, KernelError> {
    // Retain CPU mode, interrupt controls and the rest of the privileged PSR.
    const USER_CPSR: u32 = 0xf800_0020;
    let cpsr = original_cpsr & !USER_CPSR | values[16] & USER_CPSR;
    let thumb = (cpsr >> 5) & 1;
    let pc = (values[15] & !1) | thumb;
    if pc & !1 < 0x1000
        || (thumb == 0 && pc & 3 != 0)
        || (values[13] & 3 != 0)
        || !crate::guest_memory::access(ctx, values[13].saturating_sub(4), 4, Prot::WRITE)?
        || (!fault && !crate::guest_memory::access(ctx, pc & !1, 2, Prot::EXEC)?)
    {
        return Ok(stop(ctx, INVALID_PARAMETER));
    }
    for (register, value) in REGISTERS.into_iter().zip(values).take(15) {
        ctx.cpu.write_reg(register, value)?;
    }
    ctx.cpu.write_reg(ArmReg::Cpsr, cpsr)?;
    Ok(DispatchOutcome::JumpTo(pc))
}

fn pending_frame(ctx: &mut CallCtx<'_>) -> Result<Option<Frame>, KernelError> {
    if !Frame::pending(ctx, WINCE)? {
        return Ok(None);
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    Ok(Some(Frame::enter(ctx, WINCE, owner)?))
}

fn raise_exception(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(frame) = pending_frame(ctx)? {
        return finish_exception(ctx, frame);
    }
    let code = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)? & 1;
    let count = (ctx.arg_u32(2)? as usize).min(MAX_PARAMETERS);
    let pointer = ctx.arg_u32(3)?;
    let mut params = [0; MAX_PARAMETERS];
    if count > 0 && pointer != 0 {
        if !crate::guest_memory::access(ctx, pointer, count as u32 * 4, Prot::READ)? {
            return Ok(stop(ctx, AV));
        }
        for (i, parameter) in params[..count].iter_mut().enumerate() {
            *parameter = ctx.cpu.read_u32_le(pointer + i as u32 * 4)?;
        }
    }
    let address = ctx.cpu.read_reg(ArmReg::Lr)?;
    let params = if pointer == 0 {
        &[][..]
    } else {
        &params[..count]
    };
    match dispatch_exception(ctx, code, flags, address, params, false)? {
        Some(outcome) => Ok(outcome),
        None => Ok(stop(ctx, code)),
    }
}

// The legacy CRT calls _XcptFilter(code, EXCEPTION_POINTERS*). With no
// CRT signal actions registered, the default path delegates to the process
// filter. The guest record already contains the exception code.
fn xcpt_filter(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    process_filter(ctx, 1)
}

fn unhandled_filter(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    process_filter(ctx, 0)
}

fn process_filter(ctx: &mut CallCtx<'_>, pointer_arg: u8) -> Result<DispatchOutcome, KernelError> {
    if let Some(frame) = pending_frame(ctx)? {
        let result = ctx.cpu.read_reg(ArmReg::R0)?;
        return frame.finish(ctx, result);
    }
    let pointer = ctx.arg_u32(pointer_arg)?;
    let Some(target) = filter_target(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !crate::guest_memory::access(ctx, pointer, 8, Prot::READ)? {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    match frame.call(ctx, FILTER_PHASE, target, [pointer, 0, 0, 0]) {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            frame.finish(ctx, 0)?;
            Err(error)
        }
    }
}

pub(crate) fn handle_guest_access(
    cpu: &mut dyn Cpu,
    kernel: &mut pocket_kernel::KernelState,
    address: u32,
    access: pocket_cpu::GuestAccess,
) -> Result<Option<u32>, KernelError> {
    let Some(thunk_va) = kernel
        .dynamic_exports
        .values()
        .find_map(|exports| exports.get(FAULT_RETURN).copied())
    else {
        return Ok(None);
    };
    let thunk = pocket_kernel::Thunk {
        thunk_va,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: pocket_pe::ImportBinding::Name(FAULT_RETURN.into()),
        friendly_name: Some(FAULT_RETURN.into()),
    };
    let pc = cpu.read_reg(ArmReg::Pc)?;
    let access = match access {
        pocket_cpu::GuestAccess::Read => 0,
        pocket_cpu::GuestAccess::Write => 1,
        pocket_cpu::GuestAccess::Execute => 8,
    };
    let mut ctx = CallCtx {
        cpu,
        kernel,
        thunk: &thunk,
    };
    match dispatch_exception(&mut ctx, AV, 0, pc, &[access, address], true)? {
        Some(DispatchOutcome::JumpTo(target)) => Ok(Some(target)),
        _ => Ok(None),
    }
}

fn resume_fault(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(frame) = pending_frame(ctx)? else {
        return Err(KernelError::Dispatch("No pending access violation".into()));
    };
    finish_exception(ctx, frame)
}

fn throw(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(frame) = pending_frame(ctx)? {
        return finish_exception(ctx, frame);
    }
    let object = ctx.arg_u32(0)?;
    let info = ctx.arg_u32(1)?;
    let name = exception_type(ctx.cpu, info)?.unwrap_or_else(|| "unknown type".into());
    let address = ctx.cpu.read_reg(ArmReg::Lr)?;
    if let Some(outcome) = dispatch_exception(
        ctx,
        CPP_EXCEPTION,
        1,
        address,
        &[0x19930520, object, info],
        false,
    )? {
        return Ok(outcome);
    }
    log::error!("Unhandled native C++ exception 0x{CPP_EXCEPTION:08x}: {name} (object=0x{object:08x}, ThrowInfo=0x{info:08x})");
    Ok(stop(ctx, CPP_EXCEPTION))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    #[test]
    fn crt_default_continues_search_without_a_filter_or_readable_pointers() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x6000, 0x1000, Prot::ALL).unwrap();
        for (target, pointers) in [(0, 0x6100), (0x6004, 0), (0x6004, 0x6ffc)] {
            kernel.ce_runtime.exception_filter = target;
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "COREDLL.dll",
                    "_XcptFilter",
                    &[AV, pointers]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(kernel.process_exit_code, None);
        }
    }

    #[test]
    fn handler_registration_checks_code_and_supports_replacement_and_removal() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x6000, 0x1000, Prot::ALL).unwrap();
        for (requested, expected) in [
            (0x6001, 0x6001),
            (0x6002, 0x6001),
            (0x88000, 0x6001),
            (0x6004, 0x6004),
            (0, 0),
        ] {
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "SetExceptionHandler",
                &[requested],
            );
            assert_eq!(kernel.ce_runtime.exception_handler, expected);
            assert_eq!(kernel.ce_runtime.exception_filter, 0);
        }
    }

    #[test]
    fn handler_dispositions_chain_once_and_release_the_callback_frame() {
        use pocket_kernel::Dispatcher;
        for (result, flags, expected) in [
            (1, 0, 0xe1234567),
            (0, 1, NONCONTINUABLE),
            (99, 0, 0xc0000026),
        ] {
            let (mut cpu, mut kernel, mut dispatcher) = setup();
            cpu.map_region(0x6000, 0x2000, Prot::ALL).unwrap();
            cpu.map_region(0x50000000, 0x20000, Prot::READ | Prot::WRITE)
                .unwrap();
            cpu.write_reg(ArmReg::Lr, 0x6000).unwrap();
            kernel
                .dynamic_exports
                .entry(pocket_kernel::PROCESS_INSTANCE_HANDLE)
                .or_default()
                .insert(WINCE.continue_name.into(), 0x70000020);
            let thunk = |name: &str, thunk_va| pocket_kernel::Thunk {
                thunk_va,
                iat_va: 0,
                dll: "coredll.dll".into(),
                binding: pocket_pe::ImportBinding::Name(name.into()),
                friendly_name: Some(name.into()),
            };
            let cont = thunk(WINCE.continue_name, 0x70000020);
            let raise = thunk("RaiseException", 0x70000000);
            let free = kernel.heap.free_bytes();
            for (name, target) in [
                ("SetExceptionHandler", 0x6004),
                ("SetUnhandledExceptionFilter", 0x6008),
            ] {
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    name,
                    &[target],
                );
            }
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "RaiseException",
                    &[0xe1234567, flags, 0, 0]
                ),
                DispatchOutcome::JumpTo(0x6004)
            );
            let record = cpu.read_reg(ArmReg::R0).unwrap();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &raise,
            };
            assert_eq!(handler_target(&mut ctx).unwrap(), None);
            // Re-registering the handler does not make the active address
            // safe for a second invocation through the filter ABI.
            ctx.kernel.ce_runtime.exception_handler = 0x6010;
            ctx.kernel.ce_runtime.exception_filter = 0x6004;
            assert_eq!(filter_target(&mut ctx).unwrap(), None);
            assert!(dispatch_exception(&mut ctx, AV, 0, 0x6004, &[0, 8], true)
                .unwrap()
                .is_none());
            ctx.kernel.ce_runtime.exception_filter = 0x6008;
            assert_eq!(filter_target(&mut ctx).unwrap(), Some(0x6008));
            cpu.write_reg(ArmReg::R0, result).unwrap();
            assert_eq!(
                dispatcher.dispatch(&mut cpu, &cont, &mut kernel).unwrap(),
                DispatchOutcome::JumpTo(raise.thunk_va)
            );
            if result == 1 {
                assert_eq!(
                    dispatcher.dispatch(&mut cpu, &raise, &mut kernel).unwrap(),
                    DispatchOutcome::JumpTo(0x6008)
                );
                let pointers = cpu.read_reg(ArmReg::R0).unwrap();
                assert_eq!(cpu.read_u32_le(pointers).unwrap(), record);
                cpu.write_reg(ArmReg::R0, 0).unwrap();
                dispatcher.dispatch(&mut cpu, &cont, &mut kernel).unwrap();
            }
            assert_eq!(
                dispatcher.dispatch(&mut cpu, &raise, &mut kernel).unwrap(),
                DispatchOutcome::Halt
            );
            assert_eq!(kernel.process_exit_code, Some(expected));
            assert_eq!(kernel.heap.free_bytes(), free);
        }
    }

    #[test]
    fn software_filter_can_continue_and_noncontinuable_cpp_throws_cannot() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x6000, 0x2000, Prot::ALL).unwrap();
        cpu.map_region(0x50000000, 0x20000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::Lr, 0x6000).unwrap();
        let owner = pocket_kernel::PROCESS_INSTANCE_HANDLE;
        kernel
            .dynamic_exports
            .entry(owner)
            .or_default()
            .insert(WINCE.continue_name.into(), 0x70000020);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "SetUnhandledExceptionFilter",
                &[0x6004]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let make_thunk = |name: &str, address| pocket_kernel::Thunk {
            thunk_va: address,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: pocket_pe::ImportBinding::Name(name.into()),
            friendly_name: Some(name.into()),
        };
        use pocket_kernel::Dispatcher;
        let free = kernel.heap.free_bytes();
        for (name, args, expected) in [
            (
                "RaiseException",
                [0xe1234567, 0, 0, 0],
                DispatchOutcome::JumpTo(0x6000),
            ),
            ("__CxxThrowException", [0, 0, 0, 0], DispatchOutcome::Halt),
        ] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    name,
                    &args
                ),
                DispatchOutcome::JumpTo(0x6004)
            );
            let pointer = cpu.read_reg(ArmReg::R0).unwrap();
            let record = cpu.read_u32_le(pointer).unwrap();
            assert_eq!(
                cpu.read_u32_le(record).unwrap(),
                if name == "RaiseException" {
                    args[0]
                } else {
                    CPP_EXCEPTION
                }
            );
            cpu.write_reg(ArmReg::R0, u32::MAX).unwrap();
            assert_eq!(
                dispatcher
                    .dispatch(
                        &mut cpu,
                        &make_thunk(WINCE.continue_name, 0x70000020),
                        &mut kernel
                    )
                    .unwrap(),
                DispatchOutcome::JumpTo(0x70000000)
            );
            assert_eq!(
                dispatcher
                    .dispatch(&mut cpu, &make_thunk(name, 0x70000000), &mut kernel)
                    .unwrap(),
                expected
            );
            assert_eq!(kernel.heap.free_bytes(), free);
        }
        assert_eq!(kernel.process_exit_code, Some(NONCONTINUABLE));
    }

    #[test]
    fn native_throw_halts_even_with_bad_metadata() {
        let (mut cpu, mut k, mut d) = setup();
        for p in [0, 0xfffffff8, 0x6000] {
            assert_eq!(exception_type(&mut cpu, p).unwrap(), None);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "__CxxThrowException",
                    &[0, p]
                ),
                DispatchOutcome::Halt
            );
            assert_eq!(k.process_exit_code, Some(CPP_EXCEPTION));
        }
    }
}
