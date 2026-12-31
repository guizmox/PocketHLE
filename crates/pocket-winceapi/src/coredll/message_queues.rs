//! `CreateMsgQueue` and its companions. The queue itself is shared by every
//! process and lives in `pocket_kernel::message_queue`.
use super::*;
use pocket_kernel::message_queue::{PushError, QueueOptions};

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

/// `MSGQUEUEOPTIONS`: size, flags, message limit, message size, read access.
fn read_options(ctx: &mut CallCtx<'_>, ptr: u32) -> Result<QueueOptions, KernelError> {
    let mut words = [0u32, 0, 1, 1, 1];
    if ptr != 0 {
        let raw = ctx.cpu.read_mem(ptr, 20)?;
        for (word, bytes) in words.iter_mut().zip(raw.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*bytes);
        }
    }
    Ok(QueueOptions {
        flags: words[1],
        max_messages: words[2],
        max_message_size: words[3],
        read_access: words[4] != 0,
    })
}

pub(super) fn create_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name = ctx.arg_u32(0)?;
    let options = ctx.arg_u32(1)?;
    let options = read_options(ctx, options)?;
    let name = if name == 0 {
        None
    } else {
        Some(String::from_utf16_lossy(&read_wstr(ctx, name, 260)?))
    };
    log::debug!("CreateMsgQueue({name:?}, {options:?})");
    let (handle, existed) = ctx.kernel.create_message_queue(name, options);
    set_thread_error(ctx, if existed { ERROR_ALREADY_EXISTS } else { 0 });
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn open_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let process = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    let options = ctx.arg_u32(2)?;
    let options = read_options(ctx, options)?;
    let opened = process_handles::process_namespace(ctx.kernel, process).and_then(|pid| {
        ctx.kernel
            .open_message_queue(pid, source, options.read_access)
    });
    match opened {
        Some(handle) => Ok(DispatchOutcome::ReturnedR0(handle)),
        None => fail(ctx, ERROR_INVALID_HANDLE),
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
    let (readable, next, disconnected) =
        (queue.read_access(), queue.next_size(), queue.disconnected());
    if !readable
        || buffer_size == 0
        || !crate::guest_memory::access(ctx, buffer, buffer_size, Prot::WRITE)?
        || !crate::guest_memory::access(ctx, bytes_read, 4, Prot::WRITE)?
        || (flags != 0 && !crate::guest_memory::access(ctx, flags, 4, Prot::WRITE)?)
    {
        return finish(ctx, key, Some(ERROR_INVALID_PARAMETER));
    }
    let Some(next) = next else {
        ctx.cpu.write_mem(bytes_read, &0u32.to_le_bytes())?;
        if flags != 0 {
            ctx.cpu.write_mem(flags, &0u32.to_le_bytes())?;
        }
        if disconnected {
            return finish(ctx, key, Some(ERROR_PIPE_NOT_CONNECTED));
        }
        return wait(ctx, key, handle, timeout);
    };
    if next > buffer_size as usize {
        // Leave the message queued.
        return finish(ctx, key, Some(ERROR_INSUFFICIENT_BUFFER));
    }
    let message = ctx.kernel.msg_queues[&handle].pop();
    let Some((message, alert)) = message else {
        return wait(ctx, key, handle, timeout);
    };
    ctx.cpu.write_mem(buffer, &message)?;
    ctx.cpu
        .write_mem(bytes_read, &(message.len() as u32).to_le_bytes())?;
    if flags != 0 {
        let value = if alert { MSGQUEUE_MSGALERT } else { 0 };
        ctx.cpu.write_mem(flags, &value.to_le_bytes())?;
    }
    finish(ctx, key, None)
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
    // Reject an oversized message before copying it from the guest.
    if size > queue.info().max_message_size {
        return finish(ctx, key, Some(ERROR_INSUFFICIENT_BUFFER));
    }
    if size != 0 && !crate::guest_memory::access(ctx, buffer, size, Prot::READ)? {
        return finish(ctx, key, Some(ERROR_INVALID_PARAMETER));
    }
    // A full queue is retried, so avoid copying the message each time.
    if !ctx.kernel.msg_queues[&handle].signalled() {
        return wait(ctx, key, handle, timeout);
    }
    let message = if size == 0 {
        Vec::new()
    } else {
        ctx.cpu.read_mem(buffer, size)?
    };
    let result = ctx.kernel.msg_queues[&handle].push(message, flags & MSGQUEUE_MSGALERT != 0);
    match result {
        Ok(()) => finish(ctx, key, None),
        Err(PushError::TooLarge) => finish(ctx, key, Some(ERROR_INSUFFICIENT_BUFFER)),
        // Only a queue without a message limit gets here: the host bound.
        Err(PushError::Full) => finish(ctx, key, Some(ERROR_OUTOFMEMORY)),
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
    if !crate::guest_memory::access(ctx, output, SIZE, Prot::WRITE)? {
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
