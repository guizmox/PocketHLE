//! Gizmondo uPhone device abstraction used by the native PMS libraries.
use crate::{guest_callbacks, guest_memory, CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError, GIZMONDO_DAL_MODULE_HANDLE};

const DLL: &str = "dalgzmdo.dll";
const DESTROY: &str = "dal_destroy";
const START: &str = "dal_start";
const SET_POWER: &str = "dal_write_radio_power";
const POWER_KEY: &str = r"HKLM\Software\PocketHLE\Devices";
const POWER_VALUE: &str = "PalRadioPower";
const HAS_RADIO: &str = "dal_radio_capability";
const UNSUPPORTED: &str = "dal_unsupported";
const BYTES: u32 = 8 + 25 * 4;
const DEVICE_TAG: u32 = 0x4441_4c50;

pub fn register(d: &mut WinCeDispatcher) {
    d.register_handler(DLL, "DAL_GetPhoneDevice", get_device);
    d.register_handler(DLL, "DAL_DeletePhoneDevice", delete_device);
    d.register_handler(DLL, DESTROY, destroy);
    d.register_handler(DLL, START, start);
    d.register_handler(DLL, HAS_RADIO, radio_power);
    d.register_handler(DLL, SET_POWER, set_radio_power);
    d.register_handler(DLL, UNSUPPORTED, |_| Ok(DispatchOutcome::ReturnedR0(50)));
}

fn get_device(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let output = ctx.arg_u32(0)?;
    if !guest_memory::access(ctx, output, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    let Some(exports) = ctx.kernel.dynamic_exports.get(&GIZMONDO_DAL_MODULE_HANDLE) else {
        return Ok(DispatchOutcome::ReturnedR0(50));
    };
    let (Some(&destroy), Some(&start), Some(&capability), Some(&unsupported), Some(&set_power)) = (
        exports.get(DESTROY),
        exports.get(START),
        exports.get(HAS_RADIO),
        exports.get(UNSUPPORTED),
        exports.get(SET_POWER),
    ) else {
        return Ok(DispatchOutcome::ReturnedR0(50));
    };
    let mut slots = [unsupported; 25];
    slots[0] = destroy;
    slots[1] = start;
    slots[2] = set_power;
    slots[3] = capability;

    let DispatchOutcome::ReturnedR0(object) = crate::coredll::do_alloc_cpp(ctx, BYTES)? else {
        return Ok(DispatchOutcome::ReturnedR0(8));
    };
    if object == 0 {
        ctx.cpu.write_mem(output, &0u32.to_le_bytes())?;
        return Ok(DispatchOutcome::ReturnedR0(8));
    }
    let mut bytes = [0; BYTES as usize];
    for (field, value) in bytes
        .chunks_exact_mut(4)
        .zip([object + 8, DEVICE_TAG].into_iter().chain(slots))
    {
        field.copy_from_slice(&value.to_le_bytes());
    }
    if let Err(error) = ctx
        .cpu
        .write_mem(object, &bytes)
        .and_then(|_| ctx.cpu.write_mem(output, &object.to_le_bytes()))
    {
        ctx.kernel.heap.free(object);
        return Err(error.into());
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn is_device(ctx: &mut CallCtx<'_>, object: u32) -> Result<bool, KernelError> {
    if ctx.kernel.heap.msize(object) != Some(BYTES)
        || !guest_memory::access(ctx, object, BYTES, Prot::READ)?
    {
        return Ok(false);
    }
    Ok(
        ctx.cpu.read_u32_le(object)? == object + 8
            && ctx.cpu.read_u32_le(object + 4)? == DEVICE_TAG,
    )
}

fn release_device(ctx: &mut CallCtx<'_>, object: u32) -> Result<(), KernelError> {
    if is_device(ctx, object)? {
        ctx.cpu.write_mem(object + 4, &0u32.to_le_bytes())?;
        ctx.kernel.heap.free(object);
    }
    Ok(())
}

fn delete_device(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let output = ctx.arg_u32(0)?;
    if !guest_memory::access(ctx, output, 4, Prot::READ | Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    let object = ctx.cpu.read_u32_le(output)?;
    release_device(ctx, object)?;
    ctx.cpu.write_mem(output, &0u32.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    if ctx.arg_u32(1)? & 1 != 0 {
        release_device(ctx, object)?;
    }
    Ok(DispatchOutcome::ReturnedR0(object))
}

fn start(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let namespace = guest_callbacks::WINCE;
    if guest_callbacks::Frame::pending(ctx, namespace)? {
        let owner = guest_callbacks::owner(ctx, namespace.continue_name)?;
        return guest_callbacks::Frame::enter(ctx, namespace, owner)?.finish(ctx, 0);
    }
    let object = ctx.arg_u32(0)?;
    let callback = ctx.arg_u32(1)?;
    let context = ctx.arg_u32(2)?;
    if !is_device(ctx, object)? {
        return Ok(DispatchOutcome::ReturnedR0(6));
    }
    if callback == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !guest_memory::access(ctx, callback & !1, 2, Prot::EXEC)? {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    let owner = guest_callbacks::owner(ctx, namespace.continue_name)?;
    let frame = guest_callbacks::Frame::enter(ctx, namespace, owner)?;
    // The firmware DAL announces state 1 synchronously on startup.
    frame.call(ctx, 1, callback, [1, context, 0, 0])
}

pub(crate) fn guest_radio_on(ctx: &CallCtx<'_>) -> bool {
    use pocket_kernel::registry::RegistryValue;
    match ctx.kernel.registry.value(POWER_KEY, POWER_VALUE) {
        Some(RegistryValue::Dword(power)) => power != 0,
        _ => true,
    }
}

fn set_radio_power(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::registry::RegistryValue;
    let object = ctx.arg_u32(0)?;
    let power = ctx.arg_u32(1)?;
    if !is_device(ctx, object)? || power > 1 {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    ctx.kernel
        .registry
        .set_volatile_value(POWER_KEY, POWER_VALUE, RegistryValue::Dword(power));
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn radio_power(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    if !is_device(ctx, object)? || !guest_memory::access(ctx, output, 1, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    ctx.cpu
        .write_mem(output, &[u8::from(guest_radio_on(ctx))])?;
    Ok(DispatchOutcome::ReturnedR0(0))
}
