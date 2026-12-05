//! Public SetFocus uses the existing checkpointable callback owner. Internal
//! atomic focus changes remain available to EnableWindow's own notification chain.
use super::*;
use crate::guest_callbacks::{self, Frame, WINCE};

// Focus belongs to the calling GUI queue. Explorer builds its taskbar on a
// worker while the desktop thread waits for that worker's startup event.
// Borrowing the desktop's focus here sends it a synchronous WM_KILLFOCUS,
// deadlocking both threads before the taskbar can finish initializing.
pub(super) fn current(kernel: &KernelState) -> u32 {
    let hwnd = kernel.controls.focus;
    if hwnd != 0 && window_thread(kernel, hwnd) == kernel.current_thread {
        hwnd
    } else {
        0
    }
}

fn changed(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let target = f.arg(ctx, 0)?;
    let previous = f.get(ctx, 0)?;
    if target != 0 && ctx.kernel.controls.focus == target && window_exists(ctx.kernel, target) {
        let send = guest_callbacks::service(ctx, "SendMessageW")?;
        return f.call_args(ctx, 2, send, &[target, 7, previous, 0]);
    }
    f.finish(ctx, previous)
}
pub(super) fn set(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let previous = current(ctx.kernel);
    let pending = guest_callbacks::Frame::pending(ctx, WINCE)?;
    if !pending {
        // Clearing an empty calling queue must not clear another queue's focus.
        if hwnd == 0 && previous == 0 {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if ctx
            .kernel
            .window_threads
            .get(&hwnd)
            .is_some_and(|t| *t != ctx.kernel.current_thread)
        {
            set_thread_error(ctx, 5);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if ![hwnd, previous]
            .into_iter()
            .any(|h| ctx.kernel.window_procs.get(&h).is_some_and(|p| *p != 0))
        {
            let result = set_focus_value(ctx, hwnd)?;
            return Ok(match result {
                DispatchOutcome::ReturnedR0(old)
                    if old != 0 && window_thread(ctx.kernel, old) != ctx.kernel.current_thread =>
                {
                    DispatchOutcome::ReturnedR0(0)
                }
                other => other,
            });
        }
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let f = Frame::enter(ctx, WINCE, owner)?;
    if !f.fresh {
        return match f.phase(ctx)? {
            1 => changed(ctx, f),
            2 => {
                let old = f.get(ctx, 0)?;
                f.finish(ctx, old)
            }
            _ => Err(KernelError::Dispatch("Invalid focus continuation".into())),
        };
    }
    let hwnd = f.arg(ctx, 0)?;
    let previous = current(ctx.kernel);
    if hwnd != 0
        && (!window_exists(ctx.kernel, hwnd)
            || !crate::window_enable::input_enabled(ctx.kernel, hwnd)
            || window_thread(ctx.kernel, hwnd) != ctx.kernel.current_thread
            || ctx
                .kernel
                .controls
                .get(hwnd)
                .is_some_and(|c| !c.is_focusable()))
    {
        set_thread_error(ctx, 1400);
        return f.finish(ctx, 0);
    }
    f.set(ctx, 0, previous)?;
    set_focus_value(ctx, hwnd)?;
    if previous == ctx.kernel.controls.focus {
        return f.finish(ctx, previous);
    }
    if previous != 0 && window_exists(ctx.kernel, previous) {
        let send = guest_callbacks::service(ctx, "SendMessageW")?;
        return f.call_args(ctx, 1, send, &[previous, 8, hwnd, 0]);
    }
    changed(ctx, f)
}
