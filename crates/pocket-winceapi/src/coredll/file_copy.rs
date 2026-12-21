//! CopyFileExW uses the same staged VFS copy as CopyFileW. Only the guest
//! progress routine yields control, so no host lock spans guest execution.
use super::*;
use crate::guest_callbacks::{self, Frame, WINCE};
use pocket_kernel::vfs::CopyProgress;

const ERROR_REQUEST_ABORTED: u32 = 1235;
const PROGRESS_CANCEL: u32 = 1;
const PROGRESS_STOP: u32 = 2;
const PROGRESS_QUIET: u32 = 3;

fn cancelled(ctx: &mut CallCtx<'_>, p: u32) -> Result<Result<(), u32>, KernelError> {
    if p == 0 {
        return Ok(Ok(()));
    }
    Ok(
        match crate::guest_memory::optional(ctx.cpu.read_u32_le(p))? {
            None => Err(ERROR_INVALID_PARAMETER),
            Some(0) => Ok(()),
            Some(_) => Err(ERROR_REQUEST_ABORTED),
        },
    )
}

fn notify(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
    p: CopyProgress,
) -> Result<DispatchOutcome, KernelError> {
    let callback = frame.arg(ctx, 2)?;
    let data = frame.arg(ctx, 3)?;
    // Four LARGE_INTEGER arguments, followed by stream, reason, handles and context.
    let size = p.size as u32;
    let high = (p.size >> 32) as u32;
    let done = p.transferred as u32;
    let done_high = (p.transferred >> 32) as u32;
    let reason = u32::from(p.transferred == 0); // STREAM_SWITCH, then CHUNK_FINISHED
    frame.call_args(
        ctx,
        1,
        callback,
        &[
            size,
            high,
            done,
            done_high,
            size,
            high,
            done,
            done_high,
            1,
            reason,
            p.source,
            p.destination,
            data,
        ],
    )
}

pub(super) fn copy_file_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let exclusive = ctx.arg_u32(2)? != 0;
    begin(ctx, exclusive, 0, 0)
}

pub(super) fn copy_file_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if Frame::pending(ctx, WINCE)? {
        let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
        let frame = Frame::enter(ctx, WINCE, owner)?;
        let address = frame.address;
        let result = resume(ctx, frame);
        if result.is_err() {
            ctx.kernel.vfs.abort_copy(address);
        }
        return result;
    }
    let callback = ctx.arg_u32(2)?;
    let cancel = ctx.arg_u32(4)?;
    let flags = ctx.arg_u32(5)?;
    // CE supports FAIL_IF_EXISTS, RESTARTABLE and ALLOW_DECRYPTED_DESTINATION.
    if flags & !(1 | 2 | 8) != 0 {
        return vfs_api_bool(ctx, Err(ERROR_INVALID_PARAMETER));
    }
    if let Err(e) = cancelled(ctx, cancel)? {
        return vfs_api_bool(ctx, Err(e));
    }
    begin(ctx, flags & 1 != 0, callback, cancel)
}

fn begin(
    ctx: &mut CallCtx<'_>,
    exclusive: bool,
    callback: u32,
    cancel: u32,
) -> Result<DispatchOutcome, KernelError> {
    let from = match vfs_api_path(ctx, 0)? {
        Ok(path) => path,
        Err(e) => return vfs_api_bool(ctx, Err(e)),
    };
    let to = match vfs_api_path(ctx, 1)? {
        Ok(path) => path,
        Err(e) => return vfs_api_bool(ctx, Err(e)),
    };
    let attributes = ctx.kernel.vfs.attributes(&to);
    if !exclusive && attributes.as_ref().is_ok_and(|a| a & 3 != 0) {
        return vfs_api_bool(ctx, Err(5));
    }
    let event = if attributes.is_ok() { 0x2000 } else { 2 };
    if callback == 0 {
        let result = ctx.kernel.vfs.copy_file(&from, &to, exclusive);
        if result.is_ok() {
            crate::ce_file_changes::enqueue(ctx, event, &to, None);
        }
        return vfs_api_bool(ctx, result);
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    frame.set(ctx, 0, cancel)?;
    frame.set(ctx, 1, event)?;
    let progress = match ctx.kernel.vfs.begin_copy(
        ctx.kernel.current_thread,
        frame.address,
        &from,
        &to,
        exclusive,
    ) {
        Ok(p) => p,
        Err(e) => return finish(ctx, frame, Err(e)),
    };
    let result = notify(ctx, &frame, progress);
    if result.is_err() {
        ctx.kernel.vfs.abort_copy(frame.address);
    }
    result
}

fn resume(ctx: &mut CallCtx<'_>, frame: Frame) -> Result<DispatchOutcome, KernelError> {
    let action = ctx.arg_u32(0)?;
    let cancel = frame.get(ctx, 0)?;
    if let Err(e) = cancelled(ctx, cancel)? {
        return finish(ctx, frame, Err(e));
    }
    if action == PROGRESS_CANCEL {
        return finish(ctx, frame, Err(ERROR_REQUEST_ABORTED));
    }
    if action != PROGRESS_STOP {
        match ctx
            .kernel
            .vfs
            .advance_copy(frame.address, action == PROGRESS_QUIET)
        {
            Ok(Some(p)) => return notify(ctx, &frame, p),
            Ok(None) => {}
            Err(e) => return finish(ctx, frame, Err(e)),
        }
    }
    let event = if frame.get(ctx, 1)? == 2 { 2 } else { 0x2000 };
    let result = ctx.kernel.vfs.publish_copy(frame.address).and_then(|path| {
        crate::ce_file_changes::enqueue(ctx, event, &path, None);
        if action == PROGRESS_STOP {
            Err(ERROR_REQUEST_ABORTED)
        } else {
            Ok(())
        }
    });
    finish(ctx, frame, result)
}

fn finish(
    ctx: &mut CallCtx<'_>,
    frame: Frame,
    result: Result<(), u32>,
) -> Result<DispatchOutcome, KernelError> {
    if let Err(error) = result {
        set_thread_error(ctx, error);
    }
    frame.finish(ctx, u32::from(result.is_ok()))
}
