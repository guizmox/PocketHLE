//! Device and power state and notifications.

use super::*;

/// CE ARM layout: EX 24 bytes, EX2 56 bytes. Validate before host access.
fn write_power_status(ctx: &mut CallCtx<'_>, pointer: u32, size: usize, refresh: bool) -> bool {
    if pointer == 0
        || ctx
            .cpu
            .check_guest_access(pointer, size as u32, Prot::WRITE)
            .is_err()
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return false;
    }
    let bytes = pocket_kernel::power::status(refresh).ce_bytes();
    if ctx.cpu.write_mem(pointer, &bytes[..size]).is_err() {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return false;
    }
    true
}

pub(super) fn get_system_power_status_ex(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let refresh = ctx.arg_u32(1)? != 0;
    let success = write_power_status(ctx, pointer, 24, refresh);
    Ok(DispatchOutcome::ReturnedR0(u32::from(success)))
}

pub(super) fn get_system_power_status_ex2(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let length = ctx.arg_u32(1)?;
    let refresh = ctx.arg_u32(2)? != 0;
    if length < 56 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let success = write_power_status(ctx, pointer, 56, refresh);
    Ok(DispatchOutcome::ReturnedR0(if success { 56 } else { 0 }))
}

/// Read a bounded, terminated CE device/system-state name. Invalid guest
/// pointers are API failures, rather than fatal CPU memory faults.
fn power_requirement_name(ctx: &mut CallCtx<'_>, pointer: u32) -> Option<String> {
    if pointer == 0 {
        return None;
    }
    let mut units = Vec::new();
    for offset in 0..1024u32 {
        let address = pointer.checked_add(offset * 2)?;
        let bytes = ctx.cpu.read_mem(address, 2).ok()?;
        let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
        if unit == 0 {
            return if units.is_empty() {
                None
            } else {
                String::from_utf16(&units).ok()
            };
        }
        units.push(unit);
    }
    None
}

pub(super) fn set_power_requirement(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let state = ctx.arg_u32(1)?;
    let device_flags = ctx.arg_u32(2)?;
    let system_pointer = ctx.arg_u32(3)?;
    let state_flags = ctx.arg_u32(4)?; // fifth CE ARM argument is on the stack
    if device_flags & 1 == 0 {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(device) = power_requirement_name(ctx, pointer) else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let system_state = if system_pointer == 0 {
        None
    } else {
        let Some(name) = power_requirement_name(ctx, system_pointer) else {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        Some(name)
    };
    let result =
        ctx.kernel
            .power_notifications
            .requirements
            .acquire(pocket_kernel::power::Requirement {
                device,
                state,
                device_flags,
                system_state,
                state_flags,
            });
    Ok(DispatchOutcome::ReturnedR0(match result {
        Ok(handle) => handle,
        Err(error) => {
            set_thread_error(ctx, error);
            0
        }
    }))
}

pub(super) fn release_power_requirement(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let result = ctx.kernel.power_notifications.requirements.release(handle);
    Ok(DispatchOutcome::ReturnedR0(result))
}

pub(super) fn request_device_notifications(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let class = ctx.arg_u32(0)?;
    let queue = ctx.arg_u32(1)?;
    if !ctx.kernel.msg_queues.contains_key(&queue) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if class != 0 && ctx.cpu.check_guest_access(class, 16, Prot::READ).is_err() {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // The device manager has no PnP interfaces to enumerate or hotplug.
    let Some(handle) = ctx.kernel.subscribe_device(queue) else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn stop_device_notifications(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let stopped = ctx.kernel.unsubscribe_device(handle);
    if !stopped {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(stopped)))
}

/// Register a process-owned CE power-manager subscription. Spore Origins
/// requires registration to succeed even when no power change has occurred.
pub(super) fn request_power_notifications(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let queue = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    let Some(q) = ctx.kernel.msg_queues.get(&queue) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let required = if flags & 8 != 0 { 36 } else { 16 };
    if flags == 0 || (flags != u32::MAX && flags & !15 != 0) || q.info().max_message_size < required
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    match ctx
        .kernel
        .power_notifications
        .register(queue, flags, pocket_kernel::power::status(false))
    {
        Ok(handle) => Ok(DispatchOutcome::ReturnedR0(handle)),
        Err(error) => {
            set_thread_error(ctx, error);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}

pub(super) fn stop_power_notifications(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let stopped = ctx.kernel.power_notifications.stop(handle);
    if !stopped {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(stopped)))
}

const POWER_STATE_ON: u32 = 0x0001_0000;
const POWER_STATE_OFF: u32 = 0x0002_0000;

const POWER_STATE_BACKLIGHTON: u32 = 0x0200_0000;

/// Project host display power onto the guest backlight flag. With no
/// physical display reading the emulated LCD retains its normal on state.
pub(super) fn get_system_power_state(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    const STATE_NAME: [u8; 6] = [b'o', 0, b'n', 0, 0, 0];
    let state = ctx.arg_u32(0)?;
    let state_len = ctx.arg_u32(1)?;
    let flags_out = ctx.arg_u32(2)?;
    if state != 0 {
        if state_len < 3 {
            return Ok(DispatchOutcome::ReturnedR0(122)); // ERROR_INSUFFICIENT_BUFFER
        }
        ctx.cpu.write_mem(state, &STATE_NAME)?;
    }
    if flags_out != 0 {
        let mut flags = POWER_STATE_ON;
        if pocket_kernel::power::host_display_is_on().unwrap_or(true) {
            flags |= POWER_STATE_BACKLIGHTON;
        }
        ctx.cpu.write_mem(flags_out, &flags.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Apply an explicit system power state to the emulated WinCE device.
pub(super) fn set_system_power_state(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    const POWER_FORCE: u32 = 0x0000_1000;
    let name = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    let options = ctx.arg_u32(2)?;
    if options & !POWER_FORCE != 0 {
        return Ok(DispatchOutcome::ReturnedR0(ERROR_INVALID_PARAMETER));
    }
    let state = if name == 0 {
        if flags == 0 {
            return Ok(DispatchOutcome::ReturnedR0(ERROR_INVALID_PARAMETER));
        }
        flags
    } else {
        let Some(name) = power_requirement_name(ctx, name) else {
            return Ok(DispatchOutcome::ReturnedR0(ERROR_INVALID_PARAMETER));
        };
        if name.contains(['\\', '/']) {
            return Ok(DispatchOutcome::ReturnedR0(ERROR_INVALID_PARAMETER));
        }
        match name.to_ascii_lowercase().as_str() {
            "on" => POWER_STATE_ON,
            "off" => POWER_STATE_OFF,
            "suspend" => pocket_kernel::power::POWER_STATE_SUSPEND,
            _ => {
                let key = format!(r"HKLM\System\CurrentControlSet\Control\Power\State\{name}");
                match ctx.kernel.registry.value(&key, "Flags") {
                    Some(pocket_kernel::registry::RegistryValue::Dword(flags)) => flags,
                    _ => 0,
                }
            }
        }
    };
    match state {
        POWER_STATE_ON => Ok(DispatchOutcome::ReturnedR0(0)),
        POWER_STATE_OFF => {
            ctx.kernel.shut_down_ce_device(ctx.cpu)?;
            Ok(DispatchOutcome::Halt)
        }
        pocket_kernel::power::POWER_STATE_SUSPEND => crate::ce_devices::suspend(ctx),
        _ => Ok(DispatchOutcome::ReturnedR0(ERROR_NOT_SUPPORTED)),
    }
}

/// BOOL PowerPolicyNotify(DWORD dwMessage, DWORD dwData).
pub(super) fn power_policy_notify(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const PPN_UNATTENDEDMODE: u32 = 3;
    if ctx.arg_u32(0)? != PPN_UNATTENDEDMODE {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    let enable = ctx.arg_u32(1)? != 0;
    let accepted = ctx
        .kernel
        .power_notifications
        .request_unattended_mode(enable);
    if !accepted {
        set_thread_error(ctx, 8); // ERROR_NOT_ENOUGH_MEMORY
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(accepted)))
}
