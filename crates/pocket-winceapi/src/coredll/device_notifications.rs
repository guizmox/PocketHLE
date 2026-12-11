//! Device and power state, notifications and CE message queues.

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

fn read_msg_queue_options(
    ctx: &mut CallCtx<'_>,
    ptr: u32,
) -> Result<(u32, u32, bool), KernelError> {
    if ptr == 0 {
        return Ok((0, 0, true));
    }
    let raw = ctx.cpu.read_mem(ptr, 20)?;
    let max_messages = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    let max_message_size = u32::from_le_bytes(raw[12..16].try_into().unwrap());
    let read_access = u32::from_le_bytes(raw[16..20].try_into().unwrap()) != 0;
    Ok((max_messages, max_message_size, read_access))
}

pub(super) fn create_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name = ctx.arg_u32(0)?;
    let options = ctx.arg_u32(1)?;
    let (max_messages, max_message_size, read_access) = read_msg_queue_options(ctx, options)?;
    let queue_name = if name == 0 {
        None
    } else {
        Some(String::from_utf16_lossy(&read_wstr(ctx, name, 260)?))
    };
    let handle = ctx.kernel.next_msg_queue_handle;
    ctx.kernel.next_msg_queue_handle = ctx.kernel.next_msg_queue_handle.wrapping_add(1);
    ctx.kernel.msg_queues.insert(
        handle,
        pocket_kernel::MsgQueue {
            name: queue_name,
            max_messages: max_messages.max(1),
            max_message_size: max_message_size.max(1),
            read_access,
            messages: std::collections::VecDeque::new(),
        },
    );
    log::debug!("CreateMsgQueue(name=0x{name:08x}, options=0x{options:08x}, read_access={read_access}, max_messages={max_messages}, max_message_size={max_message_size}) -> 0x{handle:08x}");
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn read_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.sync_power_notifications();
    crate::shell::service(ctx);
    let handle = ctx.arg_u32(0)?;
    let buffer = ctx.arg_u32(1)?;
    let buffer_size = ctx.arg_u32(2)?;
    let bytes_read = ctx.arg_u32(3)?;
    let timeout = ctx.arg_u32(4)?;
    let flags = ctx.arg_u32(5)?;
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    let Some(queue) = ctx.kernel.msg_queues.get(&handle) else {
        ctx.kernel.wait_deadlines.remove(&key);
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !queue.read_access
        || buffer == 0
        || buffer_size == 0
        || bytes_read == 0
        || ctx
            .cpu
            .check_guest_access(buffer, buffer_size, Prot::WRITE)
            .is_err()
        || ctx
            .cpu
            .check_guest_access(bytes_read, 4, Prot::WRITE)
            .is_err()
        || (flags != 0 && ctx.cpu.check_guest_access(flags, 4, Prot::WRITE).is_err())
    {
        ctx.kernel.wait_deadlines.remove(&key);
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(message) = queue.messages.front() else {
        ctx.cpu.write_mem(bytes_read, &0u32.to_le_bytes())?;
        if flags != 0 {
            ctx.cpu.write_mem(flags, &0u32.to_le_bytes())?;
        }
        let expired = if timeout == 0 {
            true
        } else if timeout == u32::MAX {
            false
        } else {
            let now = monotonic_ms();
            let deadline = *ctx
                .kernel
                .wait_deadlines
                .entry(key)
                .or_insert_with(|| now.saturating_add(u64::from(timeout)));
            now >= deadline
        };
        if expired {
            ctx.kernel.wait_deadlines.remove(&key);
            set_thread_error(ctx, 1460); // ERROR_TIMEOUT; BOOL must be FALSE, not WAIT_TIMEOUT.
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
            if let Some(outcome) = park_worker_and_reevaluate(ctx)? {
                ctx.kernel.threads[index].parked_wait_handles = vec![handle];
                ctx.kernel.threads[index].parked_wait_all = false;
                return Ok(outcome);
            }
        }
        if let Some(outcome) = resume_worker_reenter(ctx)? {
            return Ok(outcome);
        }
        return Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va));
    };
    if message.len() > buffer_size as usize {
        ctx.kernel.wait_deadlines.remove(&key);
        set_thread_error(ctx, 122); // ERROR_INSUFFICIENT_BUFFER; leave message queued.
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.write_mem(buffer, message)?;
    ctx.cpu
        .write_mem(bytes_read, &(message.len() as u32).to_le_bytes())?;
    if flags != 0 {
        ctx.cpu.write_mem(flags, &0u32.to_le_bytes())?;
    }
    ctx.kernel
        .msg_queues
        .get_mut(&handle)
        .unwrap()
        .messages
        .pop_front();
    ctx.kernel.wait_deadlines.remove(&key);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn write_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let buffer = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    let _timeout = ctx.arg_u32(3)?;
    let _flags = ctx.arg_u32(4)?;
    let Some(queue) = ctx.kernel.msg_queues.get_mut(&handle) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !queue.read_access
        || buffer == 0
        || size > queue.max_message_size
        || queue.messages.len() as u32 >= queue.max_messages
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = ctx.cpu.read_mem(buffer, size)?;
    queue.messages.push_back(bytes);
    Ok(DispatchOutcome::ReturnedR0(1))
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
    let handle = ctx.kernel.next_device_notification;
    if handle >= 0xda90_0000 || ctx.kernel.device_notification_queues.len() >= 1024 {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // The emulator exposes mounted filesystems through the VFS. Its device
    // manager has no advertised PnP interfaces to enumerate or hotplug.
    ctx.kernel.next_device_notification += 1;
    ctx.kernel.device_notification_queues.insert(handle, queue);
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn stop_device_notifications(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let stopped = ctx
        .kernel
        .device_notification_queues
        .remove(&handle)
        .is_some();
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
    if flags == 0 || (flags != u32::MAX && flags & !15 != 0) || q.max_message_size < required {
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

pub(super) fn get_msg_queue_info(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let info = ctx.arg_u32(1)?;
    let Some(queue) = ctx.kernel.msg_queues.get(&handle) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if info != 0 {
        let mut raw = [0u8; 24];
        raw[0..4].copy_from_slice(&24u32.to_le_bytes());
        raw[4..8].copy_from_slice(&(queue.messages.len() as u32).to_le_bytes());
        raw[8..12].copy_from_slice(&queue.max_messages.to_le_bytes());
        raw[12..16].copy_from_slice(&queue.max_message_size.to_le_bytes());
        raw[16..20].copy_from_slice(&(queue.messages.len() as u32).to_le_bytes());
        ctx.cpu.write_mem(info, &raw)?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn close_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(
        if ctx.kernel.msg_queues.remove(&handle).is_some() {
            ctx.kernel.power_notifications.close_queue(handle);
            ctx.kernel
                .device_notification_queues
                .retain(|_, queue| *queue != handle);
            1
        } else {
            0
        },
    ))
}

pub(super) fn open_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let process_id = ctx.arg_u32(0)?;
    let source_handle = ctx.arg_u32(1)?;
    let options = ctx.arg_u32(2)?;
    let source = match ctx.kernel.msg_queues.get(&source_handle) {
        Some(source) => (
            source.max_messages,
            source.max_message_size,
            source.messages.clone(),
        ),
        None => return Ok(DispatchOutcome::ReturnedR0(0)),
    };
    let handle = ctx.kernel.next_msg_queue_handle;
    ctx.kernel.next_msg_queue_handle = ctx.kernel.next_msg_queue_handle.wrapping_add(1);
    let (_, _, read_access) = read_msg_queue_options(ctx, options)?;
    let queue = pocket_kernel::MsgQueue {
        name: None,
        max_messages: source.0,
        max_message_size: source.1,
        read_access,
        messages: source.2,
    };
    ctx.kernel.msg_queues.insert(handle, queue);
    log::debug!(
        "OpenMsgQueue(process=0x{process_id:08x}, source=0x{source_handle:08x}) -> 0x{handle:08x}"
    );
    Ok(DispatchOutcome::ReturnedR0(handle))
}
