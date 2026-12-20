//! Filtered PeekMessage must inspect queues without consuming unrelated
//! messages. In particular PM_NOYIELD render-interruption probes must not
//! mistake a synthetic WM_PAINT for a click or keyboard message.
use super::*;
type Message = (u32, u32, u32, u32);

pub(super) fn matches(kernel: &KernelState, m: Message, window: u32, low: u32, high: u32) -> bool {
    if m.1 == WM_QUIT {
        return true;
    }
    let range = (low == 0 && high == 0) || (low <= m.1 && m.1 <= high);
    range
        && match window {
            0 => true,
            u32::MAX => m.0 == 0,
            _ => m.0 != 0 && focus_belongs_to_window(kernel, m.0, window),
        }
}

pub(super) fn peek(
    ctx: &mut CallCtx<'_>,
    out: u32,
    window: u32,
    low: u32,
    high: u32,
    mode: u32,
) -> Result<DispatchOutcome, KernelError> {
    let remove = mode & 1 != 0;
    let mut point = None;
    let found = find(ctx, window, low, high, remove, &mut point);
    if let Some(m) = found {
        write_message_at(ctx, out, m, point)?;
        if remove {
            ctx.kernel.synthetic_message_count += 1;
        }
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if mode & 2 == 0 {
        if let Some(result) = park_worker(ctx, 0)? {
            return Ok(result);
        }
        if let Some(result) = resume_worker(ctx, 0)? {
            return Ok(result);
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn find(
    ctx: &mut CallCtx<'_>,
    window: u32,
    low: u32,
    high: u32,
    remove: bool,
    point: &mut Option<(i32, i32)>,
) -> Option<Message> {
    let accepts = |kernel: &KernelState, m| matches(kernel, m, window, low, high);
    if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
        let queue = &ctx.kernel.threads.get(index)?.messages;
        if let Some(i) = queue
            .iter()
            .position(|&(msg, wp, lp)| accepts(ctx.kernel, (0, msg, wp, lp)))
        {
            let (msg, wp, lp) = if remove {
                ctx.kernel.threads[index].messages.remove(i)?
            } else {
                queue[i]
            };
            return Some((0, msg, wp, lp));
        }
        if let Some(i) = ctx.kernel.posted_messages.iter().position(|m| {
            posted_message_belongs_to(ctx.kernel, m, ctx.kernel.current_thread)
                && accepts(ctx.kernel, *m)
        }) {
            return if remove {
                take_posted_message_at(ctx.kernel, i)
            } else {
                Some(ctx.kernel.posted_messages[i])
            };
        }
        if let Some(input) = find_host_input(ctx, window, low, high, remove, point) {
            return Some(input);
        }
    } else {
        if let Some((hwnd, lp)) = ctx.kernel.pending_create {
            let m = (hwnd, WM_CREATE, 0, lp);
            if accepts(ctx.kernel, m) {
                if remove {
                    ctx.kernel.pending_create = None;
                }
                return Some(m);
            }
        }
        if let Some(m) = ctx.kernel.pending_message {
            if accepts(ctx.kernel, m) {
                if remove {
                    ctx.kernel.pending_message = None;
                }
                return Some(m);
            }
        }
        if let Some(i) = ctx
            .kernel
            .pending_startup
            .iter()
            .position(|&(msg, wp, lp)| accepts(ctx.kernel, (FAKE_HWND, msg, wp, lp)))
        {
            let (msg, wp, lp) = if remove {
                ctx.kernel.pending_startup.remove(i)?
            } else {
                ctx.kernel.pending_startup[i]
            };
            return Some((FAKE_HWND, msg, wp, lp));
        }
        if let Some(input) = find_host_input(ctx, window, low, high, remove, point) {
            return Some(input);
        }
        let mixer = ctx.kernel.threads.iter().any(|t| t.started && !t.finished);
        if let Some(i) = ctx.kernel.posted_messages.iter().position(|&m| {
            !(m.1 == MM_WOM_DONE && mixer)
                && posted_message_belongs_to(ctx.kernel, &m, ctx.kernel.current_thread)
                && accepts(ctx.kernel, m)
        }) {
            return if remove {
                take_posted_message_at(ctx.kernel, i)
            } else {
                Some(ctx.kernel.posted_messages[i])
            };
        }
        if input_window_thread(ctx.kernel) == ctx.kernel.current_thread
            && ctx.kernel.key_repeat_deadline().is_some()
        {
            let now = monotonic_ms();
            if let Some(m) = ctx
                .kernel
                .peek_key_repeat(now)
                .and_then(|vk| repeat_message(ctx.kernel, vk))
                .filter(|&m| accepts(ctx.kernel, m))
            {
                if remove {
                    ctx.kernel.take_key_repeat(now)?;
                }
                return Some(m);
            }
        }
    }
    if let Some(paint) = invalidated_window_paint(ctx, window, low, high) {
        return Some(paint);
    }
    let now = monotonic_ms();
    let timer = ctx
        .kernel
        .timers
        .iter()
        .filter(|(key, value)| {
            key.0 == ctx.kernel.current_thread
                && value.1 <= now
                && accepts(ctx.kernel, (key.1, WM_TIMER, key.2, value.2))
        })
        .min_by_key(|(key, value)| (value.1, **key))
        .map(|(key, value)| (*key, *value));
    if let Some((key, value)) = timer {
        if remove {
            ctx.kernel.timers.get_mut(&key)?.1 =
                advance_deadline(value.1, u64::from(value.0).max(1), now);
        }
        return Some((key.1, WM_TIMER, key.2, value.2));
    }
    let paint = (FAKE_HWND, WM_PAINT, 0, 0);
    if ctx.kernel.current_thread == 0
        && !ctx.kernel.window_aux.classic.enabled
        && !active_draw_owns(ctx.kernel, paint.0)
        && now >= ctx.kernel.synthetic_paint_next_ms
        && accepts(ctx.kernel, paint)
    {
        if remove {
            ctx.kernel.synthetic_paint_next_ms = advance_deadline(
                ctx.kernel.synthetic_paint_next_ms,
                SYNTHETIC_PAINT_INTERVAL_MS,
                now,
            );
        }
        return Some(paint);
    }
    None
}

fn find_host_input(
    ctx: &mut CallCtx<'_>,
    window: u32,
    low: u32,
    high: u32,
    remove: bool,
    point: &mut Option<(i32, i32)>,
) -> Option<Message> {
    if !pending_input_is_available(ctx)
        || input_window_thread(ctx.kernel) != ctx.kernel.current_thread
    {
        return None;
    }
    let accepts = |kernel: &KernelState, message| matches(kernel, message, window, low, high);
    // A render probe observes raw input. It must neither activate an HLE
    // control nor discard a queued key while looking only for mouse input.
    let target = input_window(ctx.kernel);
    let scaled =
        coordinates::client_scale(ctx.kernel, ctx.kernel.controls.direct_surface_hwnd) != 1;
    let input = ctx
        .kernel
        .pending_input
        .iter()
        .enumerate()
        .find_map(|(i, &event)| {
            let event = remap_input(
                event,
                ctx.kernel.gapi_keys_queried,
                ctx.kernel.gapi_action_key,
            );
            let event = local_hotkey(ctx.kernel, event);
            let m = if matches!(event, InputEvent::HotKey { .. })
                || (scaled && pointer_position(event).is_some())
            {
                addressed_input(ctx.kernel, event)?
            } else {
                let (msg, wp, lp) = input_to_message(ctx.kernel, event)?;
                (target, msg, wp, lp)
            };
            accepts(ctx.kernel, m).then_some((i, event, m))
        });
    if let Some((i, event, m)) = input {
        // PM_NOREMOVE must report the same physical point without advancing the cursor.
        *point = pointer_position(event);
        if remove {
            ctx.kernel.remove_pending_input(i);
            if matches!(event, InputEvent::KeyDown { .. }) {
                restore_active_dialog_focus(ctx.kernel);
            }
            update_key_state(ctx, event);
        }
        return Some(m);
    }
    None
}
