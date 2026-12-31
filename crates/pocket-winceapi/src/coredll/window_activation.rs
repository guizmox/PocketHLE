//! Synchronous ShowWindow callbacks for secondary top-level windows.
//! Activation belongs to the window. Keyboard focus can belong to a child.
//! Use the normal WinCE callback frame so nested guest calls and snapshots
//! retain the original arguments, including the previous active handle.

use super::*;
use crate::guest_callbacks::{self, Frame, WINCE};

const DEACTIVATED: u32 = 1;
const ACTIVATED: u32 = 2;
const FOCUSED: u32 = 3;

pub(super) fn pending(ctx: &mut CallCtx<'_>) -> Result<bool, KernelError> {
    Frame::pending(ctx, WINCE)
}

fn eligible(kernel: &KernelState, hwnd: u32) -> bool {
    hwnd != FAKE_HWND
        && kernel.active_window() == hwnd
        && window_thread(kernel, hwnd) == kernel.current_thread
        && kernel.window_procs.get(&hwnd).is_some_and(|p| *p != 0)
        && kernel.controls.panel(hwnd).is_none()
        && kernel.controls.get(hwnd).is_none()
        && window_exists(kernel, hwnd)
        && window_is_visible(kernel, hwnd)
        && crate::window_enable::input_enabled(kernel, hwnd)
        && kernel
            .window_styles
            .get(&hwnd)
            .is_some_and(|&(style, ex)| style & 0x4000_0000 == 0 && ex & WS_EX_NOACTIVATE == 0)
}

pub(super) fn applies(kernel: &KernelState, hwnd: u32, previous: u32) -> bool {
    // A visible window can already be active from CreateWindowEx while
    // focus still belongs to another window. Respect an intentional NULL.
    eligible(kernel, hwnd)
        && (previous != hwnd
            || (kernel.controls.focus != 0
                && !focus_belongs_to_window(kernel, kernel.controls.focus, hwnd)))
}

pub(super) fn dispatch(
    ctx: &mut CallCtx<'_>,
    previous: Option<u32>,
) -> Result<DispatchOutcome, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    match advance(ctx, &frame, previous) {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => frame.finish(ctx, 1),
        Err(error) => {
            frame.finish(ctx, 0)?;
            Err(error)
        }
    }
}

fn advance(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
    previous: Option<u32>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let hwnd = frame.arg(ctx, 0)?;
    let phase = if let Some(old) = previous {
        frame.set(ctx, 0, old)?;
        if old != hwnd
            && old != 0
            && window_exists(ctx.kernel, old)
            && window_thread(ctx.kernel, old) == ctx.kernel.current_thread
        {
            return frame
                .call_service(
                    ctx,
                    DEACTIVATED,
                    "SendMessageW",
                    &[old, WM_ACTIVATE, 0, hwnd],
                )
                .map(Some);
        }
        DEACTIVATED
    } else {
        frame.phase(ctx)?
    };
    match phase {
        FOCUSED => return Ok(None),
        DEACTIVATED | ACTIVATED => {}
        _ => {
            return Err(KernelError::Dispatch(
                "Invalid ShowWindow activation phase".into(),
            ))
        }
    }
    // A guest handler may hide, destroy or replace the target. Recheck
    // after each callback before sending anything else.
    if !eligible(ctx.kernel, hwnd) {
        return Ok(None);
    }
    let old = frame.get(ctx, 0)?;
    if phase == DEACTIVATED && old != hwnd {
        return frame
            .call_service(ctx, ACTIVATED, "SendMessageW", &[hwnd, WM_ACTIVATE, 1, old])
            .map(Some);
    }
    if focus_belongs_to_window(ctx.kernel, ctx.kernel.controls.focus, hwnd) {
        return Ok(None);
    }
    frame
        .call_service(ctx, FOCUSED, "SetFocus", &[hwnd])
        .map(Some)
}
