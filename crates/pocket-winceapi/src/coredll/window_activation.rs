//! Activation half of `ShowWindow` for secondary top-level windows.
//!
//! Win32 activates the window it shows. The old window receives
//! `WM_ACTIVATE(WA_INACTIVE)`, the new one `WM_ACTIVATE(WA_ACTIVE)`, and the
//! keyboard focus follows unless a handler already placed it inside the new
//! window. All of this happens before `ShowWindow` returns.
//! MFC games poll `GetFocus` right after showing their frame. A focus left on
//! the previous window makes them suspend GAPI and start over forever.
//!
//! The main window keeps its own startup sequence in `window_lifecycle`.
//! Dialog panels receive their focus from the dialog manager.
use super::*;
use crate::guest_callbacks::{self, Frame, WINCE};

const DEACTIVATED: u32 = 1;
const ACTIVATED: u32 = 2;
const FOCUSED: u32 = 3;

fn needs_focus(kernel: &KernelState, hwnd: u32) -> bool {
    hwnd != FAKE_HWND
        && kernel.window_procs.get(&hwnd).is_some_and(|p| *p != 0)
        && kernel.controls.panel(hwnd).is_none()
        && kernel.active_window() == hwnd
        && window_thread(kernel, hwnd) == kernel.current_thread
        && crate::window_enable::input_enabled(kernel, hwnd)
        && !focus_belongs_to_window(kernel, kernel.controls.focus, hwnd)
}

pub(super) fn pending(ctx: &mut CallCtx<'_>) -> Result<bool, KernelError> {
    Frame::pending(ctx, WINCE)
}

/// Showing the active window again changes no focus the program cleared.
pub(super) fn applies(kernel: &KernelState, hwnd: u32, previous: u32) -> bool {
    needs_focus(kernel, hwnd) && (previous != hwnd || kernel.controls.focus != 0)
}

pub(super) fn begin(ctx: &mut CallCtx<'_>, previous: u32) -> Result<DispatchOutcome, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    frame.set(ctx, 0, previous)?;
    let hwnd = frame.arg(ctx, 0)?;
    if previous != 0
        && previous != hwnd
        && window_exists(ctx.kernel, previous)
        && window_thread(ctx.kernel, previous) == ctx.kernel.current_thread
    {
        let send = guest_callbacks::service(ctx, "SendMessageW")?;
        return frame.call_args(ctx, DEACTIVATED, send, &[previous, WM_ACTIVATE, 0, hwnd]);
    }
    activate(ctx, frame, hwnd)
}

fn activate(
    ctx: &mut CallCtx<'_>,
    frame: Frame,
    hwnd: u32,
) -> Result<DispatchOutcome, KernelError> {
    let previous = frame.get(ctx, 0)?;
    // The deactivated window may have hidden, replaced or destroyed this one.
    if previous == hwnd || !needs_focus(ctx.kernel, hwnd) {
        return focus(ctx, frame, hwnd);
    }
    let send = guest_callbacks::service(ctx, "SendMessageW")?;
    frame.call_args(ctx, ACTIVATED, send, &[hwnd, WM_ACTIVATE, 1, previous])
}

fn focus(ctx: &mut CallCtx<'_>, frame: Frame, hwnd: u32) -> Result<DispatchOutcome, KernelError> {
    if !needs_focus(ctx.kernel, hwnd) {
        return frame.finish(ctx, 1);
    }
    let set_focus = guest_callbacks::service(ctx, "SetFocus")?;
    frame.call_args(ctx, FOCUSED, set_focus, &[hwnd])
}

pub(super) fn resume(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    let hwnd = frame.arg(ctx, 0)?;
    match frame.phase(ctx)? {
        DEACTIVATED => activate(ctx, frame, hwnd),
        ACTIVATED => focus(ctx, frame, hwnd),
        FOCUSED => frame.finish(ctx, 1),
        _ => Err(KernelError::Dispatch(
            "Invalid window activation continuation".into(),
        )),
    }
}
