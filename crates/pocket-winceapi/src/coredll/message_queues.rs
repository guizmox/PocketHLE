//! `CreateMsgQueue` and its companions. The queue itself is shared by every
//! process and lives in `pocket_kernel::message_queue`.
use super::*;
use pocket_kernel::message_queue::{PushError, QueueHandleError, QueueOptions, ReadResult};

const ERROR_OUTOFMEMORY: u32 = 14;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_PIPE_NOT_CONNECTED: u32 = 233;
const ERROR_TIMEOUT: u32 = 1460;
const MSGQUEUE_MSGALERT: u32 = 1;

fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Check the declared CE layout before probing the remaining fields.
fn valid_struct(
    ctx: &mut CallCtx<'_>,
    ptr: u32,
    size: u32,
    access: Prot,
) -> Result<bool, KernelError> {
    Ok(crate::guest_memory::access(ctx, ptr, 4, Prot::READ)?
        && ctx.cpu.read_u32_le(ptr)? == size
        && crate::guest_memory::access(ctx, ptr, size, access)?)
}

fn read_options(ctx: &mut CallCtx<'_>, ptr: u32) -> Result<Option<QueueOptions>, KernelError> {
    if !valid_struct(ctx, ptr, 20, Prot::READ)? {
        return Ok(None);
    }
    Ok(Some(QueueOptions {
        flags: ctx.cpu.read_u32_le(ptr + 4)?,
        max_messages: ctx.cpu.read_u32_le(ptr + 8)?,
        max_message_size: ctx.cpu.read_u32_le(ptr + 12)?,
        read_access: ctx.cpu.read_u32_le(ptr + 16)? != 0,
    }))
}

fn handle_error(
    ctx: &mut CallCtx<'_>,
    error: QueueHandleError,
) -> Result<DispatchOutcome, KernelError> {
    fail(
        ctx,
        match error {
            QueueHandleError::Exhausted => ERROR_OUTOFMEMORY,
            QueueHandleError::InvalidSource => ERROR_INVALID_HANDLE,
        },
    )
}

pub(super) fn create_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name = ctx.arg_u32(0)?;
    let options = ctx.arg_u32(1)?;
    let Some(options) = read_options(ctx, options)? else {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    };
    if options.max_message_size == 0 {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }
    let name = if name == 0 {
        None
    } else {
        let Some(value) = crate::guest_memory::text(ctx, name, 260)? else {
            return fail(ctx, ERROR_INVALID_PARAMETER);
        };
        Some(value)
    };
    log::debug!("CreateMsgQueue({name:?}, {options:?})");
    let (handle, existed) = match ctx.kernel.create_message_queue(name, options) {
        Ok(created) => created,
        Err(error) => return handle_error(ctx, error),
    };
    set_thread_error(ctx, if existed { ERROR_ALREADY_EXISTS } else { 0 });
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn open_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let process = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    let options = ctx.arg_u32(2)?;
    let Some(options) = read_options(ctx, options)? else {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    };
    let Some(pid) = process_handles::process_namespace(ctx.kernel, process) else {
        return fail(ctx, ERROR_INVALID_HANDLE);
    };
    match ctx
        .kernel
        .open_message_queue(pid, source, options.read_access)
    {
        Ok(handle) => Ok(DispatchOutcome::ReturnedR0(handle)),
        Err(error) => handle_error(ctx, error),
    }
}

pub(super) fn close_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if !ctx.kernel.close_message_queue(handle) {
        return fail(ctx, ERROR_INVALID_HANDLE);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

type WaitKey = (usize, u32, u32);

fn wait_key(ctx: &mut CallCtx<'_>) -> Result<WaitKey, KernelError> {
    Ok((
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    ))
}

fn finish(
    ctx: &mut CallCtx<'_>,
    key: WaitKey,
    error: Option<u32>,
) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.wait_deadlines.remove(&key);
    match error {
        Some(error) => fail(ctx, error),
        None => Ok(DispatchOutcome::ReturnedR0(1)),
    }
}

/// Repeat the call until the other side acts or the timeout passes.
fn wait(
    ctx: &mut CallCtx<'_>,
    key: WaitKey,
    handle: u32,
    timeout: u32,
) -> Result<DispatchOutcome, KernelError> {
    let expired = match timeout {
        0 => true,
        u32::MAX => false,
        _ => {
            let now = monotonic_ms();
            let deadline = *ctx
                .kernel
                .wait_deadlines
                .entry(key)
                .or_insert_with(|| now.saturating_add(u64::from(timeout)));
            now >= deadline
        }
    };
    if expired {
        // BOOL must be FALSE, not WAIT_TIMEOUT.
        return finish(ctx, key, Some(ERROR_TIMEOUT));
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
    // The other end may belong to another process, which needs a turn.
    ctx.kernel.wait_retry_delay = Some(std::time::Duration::from_millis(1));
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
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
    let key = wait_key(ctx)?;
    let Some(queue) = ctx.kernel.msg_queues.get(&handle) else {
        return finish(ctx, key, Some(ERROR_INVALID_HANDLE));
    };
    if !queue.read_access()
        || buffer_size == 0
        || !crate::guest_memory::access(ctx, buffer, buffer_size, Prot::WRITE)?
        || !crate::guest_memory::access(ctx, bytes_read, 4, Prot::WRITE)?
        || (flags != 0 && !crate::guest_memory::access(ctx, flags, 4, Prot::WRITE)?)
    {
        return finish(ctx, key, Some(ERROR_INVALID_PARAMETER));
    }
    let queue = &ctx.kernel.msg_queues[&handle];
    let result = queue.try_read(
        buffer_size as usize,
        |message, alert| -> Result<(), KernelError> {
            let cpu = &mut ctx.cpu;
            if !message.is_empty() {
                cpu.write_mem(buffer, message)?;
            }
            cpu.write_mem(bytes_read, &(message.len() as u32).to_le_bytes())?;
            if flags != 0 {
                let value = if alert { MSGQUEUE_MSGALERT } else { 0 };
                cpu.write_mem(flags, &value.to_le_bytes())?;
            }
            Ok(())
        },
    );
    match result? {
        ReadResult::TooSmall => return finish(ctx, key, Some(ERROR_INSUFFICIENT_BUFFER)),
        ReadResult::Copied => return finish(ctx, key, None),
        ReadResult::Empty => {}
    }
    ctx.cpu.write_mem(bytes_read, &0u32.to_le_bytes())?;
    if flags != 0 {
        ctx.cpu.write_mem(flags, &0u32.to_le_bytes())?;
    }
    if queue.disconnected() {
        return finish(ctx, key, Some(ERROR_PIPE_NOT_CONNECTED));
    }
    wait(ctx, key, handle, timeout)
}

pub(super) fn write_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let buffer = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    let timeout = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    let key = wait_key(ctx)?;
    let Some(queue) = ctx.kernel.msg_queues.get(&handle) else {
        return finish(ctx, key, Some(ERROR_INVALID_HANDLE));
    };
    if queue.read_access() {
        return finish(ctx, key, Some(ERROR_INVALID_PARAMETER));
    }
    if queue.disconnected() {
        return finish(ctx, key, Some(ERROR_PIPE_NOT_CONNECTED));
    }
    if flags & !MSGQUEUE_MSGALERT != 0 {
        return finish(ctx, key, Some(ERROR_INVALID_PARAMETER));
    }
    let capacity = queue.can_push(size as usize);
    let result = match capacity {
        Ok(()) | Err(PushError::Full) => {
            if size != 0 && !crate::guest_memory::access(ctx, buffer, size, Prot::READ)? {
                return finish(ctx, key, Some(ERROR_INVALID_PARAMETER));
            }
            if capacity.is_err() {
                return wait(ctx, key, handle, timeout);
            }
            let message = if size == 0 {
                Vec::new()
            } else {
                ctx.cpu.read_mem(buffer, size)?
            };
            ctx.kernel.msg_queues[&handle].push(message, flags & MSGQUEUE_MSGALERT != 0)
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => finish(ctx, key, None),
        Err(PushError::TooLarge) => finish(ctx, key, Some(ERROR_INSUFFICIENT_BUFFER)),
        Err(PushError::Full) => wait(ctx, key, handle, timeout),
        Err(PushError::HostLimit) => finish(ctx, key, Some(ERROR_OUTOFMEMORY)),
    }
}

/// `MSGQUEUEINFO` is six DWORDs followed by two WORDs.
pub(super) fn get_msg_queue_info(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const SIZE: u32 = 28;
    let handle = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let Some(info) = ctx.kernel.msg_queues.get(&handle).map(|q| q.info()) else {
        return fail(ctx, ERROR_INVALID_HANDLE);
    };
    if !valid_struct(ctx, output, SIZE, Prot::WRITE)? {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }
    let mut raw: Vec<u8> = [
        SIZE,
        info.flags,
        info.max_messages,
        info.max_message_size,
        info.messages,
        info.peak_messages,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    raw.extend(info.readers.to_le_bytes());
    raw.extend(info.writers.to_le_bytes());
    ctx.cpu.write_mem(output, &raw)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

#[cfg(test)]
#[path = "message_queue_tests.rs"]
mod tests;
