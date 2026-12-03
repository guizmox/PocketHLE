//! Reparenting changes the shared USER tree; it never creates another window.
use super::*;
pub(super) fn set(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let requested = ctx.arg_u32(1)?;
    let parent = if requested == 0 {
        FAKE_DESKTOP_HWND
    } else {
        requested
    };
    let known = |h: u32| {
        h == FAKE_DESKTOP_HWND
            || ctx.kernel.window_rects.contains_key(&h)
            || ctx.kernel.controls.get(h).is_some()
            || ctx.kernel.controls.panel(h).is_some()
    };
    if hwnd == FAKE_DESKTOP_HWND || !known(hwnd) || !known(parent) {
        set_thread_error(ctx, 1400);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut at = parent;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..64 {
        if at == hwnd || !seen.insert(at) {
            set_thread_error(ctx, 87);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if matches!(at, 0 | FAKE_DESKTOP_HWND) {
            break;
        }
        let Some(next) = ctx
            .kernel
            .window_parents
            .get(&at)
            .copied()
            .filter(|p| *p != 0)
        else {
            break;
        };
        at = next;
    }
    if !matches!(at, 0 | FAKE_DESKTOP_HWND) && seen.len() >= 64 {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let previous = ctx
        .kernel
        .window_parents
        .get(&hwnd)
        .copied()
        .or_else(|| ctx.kernel.controls.get(hwnd).map(|c| c.parent))
        .unwrap_or(0);
    if previous == parent {
        return Ok(DispatchOutcome::ReturnedR0(previous));
    }
    let screen = ctx.kernel.native_window_screen_rect(hwnd);
    let child = ctx
        .kernel
        .window_styles
        .get(&hwnd)
        .is_some_and(|s| s.0 & 0x40000000 != 0);
    let origin = ctx.kernel.window_client_origin(parent).unwrap_or((0, 0));
    let position = screen.map(|r| {
        if child {
            (r.0.saturating_sub(origin.0), r.1.saturating_sub(origin.1))
        } else {
            (r.0, r.1)
        }
    });
    ctx.kernel.window_parents.insert(hwnd, parent);
    if let Some(c) = ctx.kernel.controls.get_mut(hwnd) {
        c.parent = parent;
    }
    if let Some((x, y)) = position {
        if let Some(r) = ctx.kernel.window_rects.get_mut(&hwnd) {
            r.0 = x;
            r.1 = y;
        }
        if let Some(c) = ctx.kernel.controls.get_mut(hwnd) {
            c.x = x;
            c.y = y;
        }
        if let Some(p) = ctx.kernel.controls.panel_mut(hwnd) {
            p.x = x;
            p.y = y;
        }
    }
    ctx.kernel.refresh_control_visibility();
    queue_visible_window_paints(ctx.kernel, previous);
    queue_visible_window_paints(ctx.kernel, parent);
    queue_visible_window_paints(ctx.kernel, hwnd);
    ctx.kernel.present_window_surfaces();
    Ok(DispatchOutcome::ReturnedR0(previous))
}
