//! CE non-client input goes through the guest procedure. CerfDemo can handle
//! WM_CLOSE before DefWindowProc destroys its About window, just as on CE.
use super::*;
use pocket_kernel::windowing::{self, Drag};

fn native(kernel: &KernelState, hwnd: u32) -> bool {
    kernel.window_aux.classic.enabled
        && kernel.window_rects.contains_key(&hwnd)
        && kernel.controls.get(hwnd).is_none()
        && kernel.controls.panel(hwnd).is_none()
}

pub(super) fn window_at(kernel: &KernelState, x: i32, y: i32) -> Option<u32> {
    let mut order = kernel.window_aux.classic.z_order.clone();
    let mut missing: Vec<_> = kernel
        .window_rects
        .keys()
        .copied()
        .filter(|h| !order.contains(h))
        .collect();
    missing.sort_unstable();
    order.extend(missing);
    order.sort_by_key(|hwnd| {
        (
            !kernel.is_desktop_window(*hwnd),
            kernel
                .window_styles
                .get(hwnd)
                .is_some_and(|(_, extended)| extended & 8 != 0),
        )
    });
    order
        .iter()
        .copied()
        .filter(|&hwnd| {
            // Explorer's taskbar still receives input when classic frames are
            // disabled; decoration policy must not select the mouse recipient.
            if kernel.controls.get(hwnd).is_some()
                || kernel.controls.panel(hwnd).is_some()
                || !window_is_visible(kernel, hwnd)
                || !kernel.window_region_contains(hwnd, x, y)
            {
                return false;
            }
            let Some(r) = kernel.native_window_screen_rect(hwnd) else {
                return false;
            };
            windowing::contains(
                [r.0, r.1, r.0.saturating_add(r.2), r.1.saturating_add(r.3)],
                x,
                y,
            )
        })
        .filter_map(|hwnd| {
            // Child z-order is local to its parent. Activating a top-level window
            // must never put its entire client area in front of its native children.
            let mut path = Vec::new();
            let mut current = hwnd;
            let mut seen = std::collections::HashSet::new();
            loop {
                if path.len() >= 64 || !seen.insert(current) {
                    return None;
                }
                path.push(order.iter().position(|&h| h == current).unwrap_or(0));
                if !kernel
                    .window_styles
                    .get(&current)
                    .is_some_and(|s| s.0 & 0x40000000 != 0)
                {
                    break;
                }
                current = *kernel.window_parents.get(&current)?;
                let (px, py) = kernel.window_client_origin(current)?;
                let (pw, ph) = kernel.window_client_size(current)?;
                if !windowing::contains(
                    [px, py, px.saturating_add(pw), py.saturating_add(ph)],
                    x,
                    y,
                ) {
                    return None;
                }
            }
            path.reverse();
            Some((path, hwnd))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, h)| h)
}

pub(super) fn activate(kernel: &mut KernelState, hwnd: u32) {
    if kernel.posted_messages.len() > 253 {
        return;
    }
    let old = kernel.active_window();
    if old != hwnd {
        let previous_focus = kernel.controls.focus;
        if old != 0 && kernel.window_procs.contains_key(&old) {
            kernel
                .posted_messages
                .push_back((old, WM_ACTIVATE, 0, hwnd));
        }
        kernel.active_window = hwnd;
        kernel.controls.focus = hwnd;
        notify_control_focus_change(kernel, previous_focus);
        kernel
            .posted_messages
            .push_back((hwnd, WM_ACTIVATE, 1, old));
        kernel
            .posted_messages
            .push_back((hwnd, WM_SETFOCUS, old, 0));
    }
    raise_window_panels(kernel, hwnd);
}

fn change_bounds(
    kernel: &mut KernelState,
    hwnd: u32,
    bounds: (i32, i32, i32, i32),
    size_kind: u32,
) {
    if kernel.posted_messages.len() > 252 {
        return;
    }
    let old = kernel.window_rects.insert(hwnd, bounds);
    if old == Some(bounds) {
        return;
    }
    let insets = kernel.window_metrics(hwnd).insets();
    let x = bounds.0.saturating_add(insets[0]);
    let y = bounds.1.saturating_add(insets[1]);
    kernel.posted_messages.retain(|m| m.0 != hwnd || m.1 != 3);
    kernel
        .posted_messages
        .push_back((hwnd, 3, 0, (x as u32 & 65535) | ((y as u32 & 65535) << 16)));
    queue_window_size(kernel, hwnd, bounds.2, bounds.3);
    if let Some(message) = kernel
        .posted_messages
        .iter_mut()
        .rev()
        .find(|m| m.0 == hwnd && m.1 == WM_SIZE)
    {
        message.2 = size_kind;
    }
    resize_window_dc(kernel, hwnd);
    queue_visible_window_paints(kernel, hwnd);
    kernel.composite_controls();
}

pub(super) fn show_state(kernel: &mut KernelState, hwnd: u32, command: u32) -> bool {
    if !native(kernel, hwnd) {
        return false;
    }
    let Some(bounds) = kernel.window_rects.get(&hwnd).copied() else {
        return false;
    };
    let style = kernel.window_styles.get(&hwnd).map_or(0, |s| s.0);
    match command & 0xfff0 {
        0xf020 => {
            kernel
                .window_aux
                .classic
                .restored
                .entry(hwnd)
                .or_insert(bounds);
            kernel.window_styles.entry(hwnd).or_default().0 = (style & !0x0100_0000) | 0x2000_0000;
            let m = kernel.window_metrics(hwnd);
            let height = m.caption + 2 * m.border + 2 * m.client_edge;
            let x = (kernel
                .window_aux
                .classic
                .z_order
                .iter()
                .position(|h| *h == hwnd)
                .unwrap_or(0) as i32
                * 164)
                % (kernel.framebuffer.width as i32).max(1);
            change_bounds(
                kernel,
                hwnd,
                (
                    x,
                    (kernel.framebuffer.height as i32 - height).max(0),
                    160,
                    height,
                ),
                1,
            );
        }
        0xf030 => {
            kernel
                .window_aux
                .classic
                .restored
                .entry(hwnd)
                .or_insert(bounds);
            kernel.window_styles.entry(hwnd).or_default().0 = (style & !0x2000_0000) | 0x0100_0000;
            change_bounds(
                kernel,
                hwnd,
                (
                    0,
                    0,
                    kernel.framebuffer.width as i32,
                    kernel.framebuffer.height as i32,
                ),
                2,
            );
        }
        0xf120 => {
            kernel.window_styles.entry(hwnd).or_default().0 = style & !0x2100_0000;
            let restore = kernel
                .window_aux
                .classic
                .restored
                .remove(&hwnd)
                .unwrap_or(bounds);
            change_bounds(kernel, hwnd, restore, 0);
        }
        _ => return false,
    }
    let after = kernel.window_styles.get(&hwnd).map_or(0, |s| s.0);
    if style & 0x21000000 != after & 0x21000000 {
        system_sound::window_event(
            kernel,
            hwnd,
            if after & 0x20000000 != 0 {
                pocket_kernel::system_sound::SystemEvent::Minimize
            } else {
                pocket_kernel::system_sound::SystemEvent::Maximize
            },
        );
    }
    true
}

pub(super) fn take_input(
    ctx: &mut CallCtx<'_>,
    event: InputEvent,
) -> Option<Option<(u32, u32, u32, u32)>> {
    if ctx.kernel.presentation_menu_handle().is_some()
        || ctx.kernel.gdi.shell_menus.close_capture.is_some()
    {
        return None;
    }
    if let pocket_kernel::InputEvent::PointerDown { x, y } = event {
        if ctx
            .kernel
            .shell_bar_for_input(event)
            .and_then(|h| ctx.kernel.gdi.shell_menus.bars.get(&h))
            .and_then(|b| b.bounds)
            .is_some_and(|r| windowing::contains(r, i32::from(x), i32::from(y)))
        {
            return None;
        }
    }

    if !ctx.kernel.window_aux.classic.enabled
        || ctx.kernel.modal.is_some()
        || ctx
            .kernel
            .controls
            .panel(ctx.kernel.active_window())
            .is_some()
    {
        return None;
    }
    let (x, y, message) = match event {
        InputEvent::PointerDown { x, y } => (i32::from(x), i32::from(y), 0xa1),
        InputEvent::PointerUp { x, y } => (i32::from(x), i32::from(y), 0xa2),
        InputEvent::PointerMove { x, y } => (i32::from(x), i32::from(y), 0xa0),
        InputEvent::MouseMessage {
            message: 0x204,
            x,
            y,
            ..
        } => (i32::from(x), i32::from(y), 0xa4),
        InputEvent::MouseMessage {
            message: 0x205,
            x,
            y,
            ..
        } => (i32::from(x), i32::from(y), 0xa5),
        _ => return None,
    };
    let lp = (x as u32 & 65535) | ((y as u32 & 65535) << 16);
    if let Some(drag) = ctx.kernel.window_aux.classic.drag {
        if message == 0xa2 {
            ctx.kernel.window_aux.classic.drag = None;
            return Some(None);
        }
        if message == 0xa0 {
            let (dx, dy) = (
                x.saturating_sub(drag.start.0),
                y.saturating_sub(drag.start.1),
            );
            let (mut l, mut t, w, h) = drag.bounds;
            let (mut r, mut b) = (l.saturating_add(w), t.saturating_add(h));
            if drag.hit == 2 {
                l = l.saturating_add(dx);
                t = t.saturating_add(dy).max(0);
                r = l.saturating_add(w);
                b = t.saturating_add(h);
            } else {
                if matches!(drag.hit, 10 | 13 | 16) {
                    l = l.saturating_add(dx).min(r.saturating_sub(112));
                }
                if matches!(drag.hit, 11 | 14 | 17) {
                    r = r.saturating_add(dx).max(l.saturating_add(112));
                }
                if matches!(drag.hit, 12..=14) {
                    t = t.saturating_add(dy).min(b.saturating_sub(48));
                }
                if matches!(drag.hit, 15..=17) {
                    b = b.saturating_add(dy).max(t.saturating_add(48));
                }
            }
            change_bounds(
                ctx.kernel,
                drag.hwnd,
                (l, t, r.saturating_sub(l), b.saturating_sub(t)),
                0,
            );
        }
        return Some(None);
    }
    if let Some((hwnd, hit)) = ctx.kernel.window_aux.classic.pressed {
        if message == 0xa2 {
            return Some(Some((hwnd, message, hit, lp)));
        }
        return Some(None);
    }
    if let Some(hwnd) = ctx.kernel.window_aux.classic.system_menu {
        if message == 0xa1 {
            ctx.kernel.window_aux.classic.system_menu = None;
            let rect = ctx.kernel.native_window_screen_rect(hwnd)?;
            let popup = windowing::system_menu_rect(rect, ctx.kernel.window_metrics(hwnd));
            if windowing::contains(popup, x, y) {
                let row = ((y - popup[1] - 2).max(0) / windowing::MENU_HEIGHT) as usize;
                if let Some(&(command, _, true)) = windowing::system_menu_items(
                    ctx.kernel.window_styles.get(&hwnd).map_or(0, |s| s.0),
                )
                .get(row)
                {
                    return Some(Some((hwnd, 0x112, command, lp)));
                }
            }
            ctx.kernel.composite_controls();
        }
        return Some(None);
    }
    let hwnd = window_at(ctx.kernel, x, y)?;
    if !crate::window_enable::input_enabled(ctx.kernel, hwnd) {
        return Some(None);
    }
    if matches!(message, 0xa1 | 0xa4) {
        activate(ctx.kernel, hwnd);
    }
    let rect = ctx.kernel.native_window_screen_rect(hwnd)?;
    let hit = windowing::hit_test(
        rect,
        ctx.kernel.window_styles.get(&hwnd).map_or(0, |s| s.0),
        ctx.kernel.window_metrics(hwnd),
        x,
        y,
    );
    if hit != 1 {
        Some(Some((hwnd, message, hit, lp)))
    } else {
        None
    }
}

pub(super) fn default_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if !native(ctx.kernel, hwnd) {
        return Ok(None);
    }
    let message = ctx.arg_u32(1)?;
    let wp = ctx.arg_u32(2)?;
    let lp = ctx.arg_u32(3)?;
    let (x, y) = ((lp as u16 as i16) as i32, ((lp >> 16) as u16 as i16) as i32);
    let metrics = ctx.kernel.window_metrics(hwnd);
    let rect = ctx.kernel.native_window_screen_rect(hwnd).unwrap();
    let style = ctx.kernel.window_styles.get(&hwnd).map_or(0, |s| s.0);
    let result = match message {
        0x84 => windowing::hit_test(rect, style, metrics, x, y),
        0x83 => {
            if lp != 0 {
                if !common_controls::accessible(ctx, lp, 16, Prot::READ | Prot::WRITE)? {
                    return Ok(Some(DispatchOutcome::ReturnedR0(0)));
                }
                let mut raw = ctx.cpu.read_mem(lp, 16)?;
                let [l, t, r, b] = metrics.insets();
                for (index, delta) in [l, t, -r, -b].into_iter().enumerate() {
                    let offset = index * 4;
                    let value = i32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap())
                        .saturating_add(delta);
                    raw[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                }
                ctx.cpu.write_mem(lp, &raw)?;
            }
            0
        }
        0x1f | 0x18 if message == 0x1f || wp == 0 => {
            if ctx
                .kernel
                .window_aux
                .classic
                .pressed
                .is_some_and(|p| p.0 == hwnd)
            {
                ctx.kernel.window_aux.classic.pressed = None;
            }
            if ctx
                .kernel
                .window_aux
                .classic
                .drag
                .is_some_and(|d| d.hwnd == hwnd)
            {
                ctx.kernel.window_aux.classic.drag = None;
            }
            if ctx.kernel.window_aux.classic.system_menu == Some(hwnd) {
                ctx.kernel.window_aux.classic.system_menu = None;
            }
            0
        }
        0x85 | 0x86 => {
            ctx.kernel.composite_controls();
            1
        }
        0xa1 => {
            if matches!(wp, 2 | 10..=17) {
                if wp != 2 || style & 0x0100_0000 == 0 {
                    ctx.kernel.window_aux.classic.drag = Some(Drag {
                        hwnd,
                        hit: wp,
                        start: (x, y),
                        bounds: ctx.kernel.window_rects[&hwnd],
                    });
                }
            } else if matches!(wp, 3 | 8 | 9 | 20) {
                ctx.kernel.window_aux.classic.pressed = Some((hwnd, wp));
            }
            ctx.kernel.composite_controls();
            0
        }
        0xa2 => {
            let pressed = ctx.kernel.window_aux.classic.pressed.take();
            ctx.kernel.window_aux.classic.drag = None;
            if pressed == Some((hwnd, wp)) && windowing::hit_test(rect, style, metrics, x, y) == wp
            {
                if wp == 3 {
                    ctx.kernel.window_aux.classic.system_menu = Some(hwnd);
                } else if let Some(button) = windowing::caption_buttons(rect, style, metrics)
                    .into_iter()
                    .find(|b| b.hit == wp)
                {
                    if ctx.kernel.posted_messages.len() >= 256 {
                        set_thread_error(ctx, 1816);
                        return Ok(Some(DispatchOutcome::ReturnedR0(0)));
                    }
                    ctx.kernel
                        .posted_messages
                        .push_back((hwnd, 0x112, button.command, lp));
                }
            }
            ctx.kernel.composite_controls();
            0
        }
        0xa3 if wp == 2 && style & windowing::WS_MAXIMIZEBOX != 0 => {
            show_state(
                ctx.kernel,
                hwnd,
                if style & 0x0100_0000 != 0 {
                    0xf120
                } else {
                    0xf030
                },
            );
            0
        }
        0x112 => {
            if wp & 0xfff0 == 0xf060 {
                if ctx.kernel.posted_messages.len() >= 256 {
                    set_thread_error(ctx, 1816);
                    return Ok(Some(DispatchOutcome::ReturnedR0(0)));
                }
                ctx.kernel.posted_messages.push_back((hwnd, 0x10, 0, 0));
            } else if !show_state(ctx.kernel, hwnd, wp) && matches!(wp & 0xfff0, 0xf010 | 0xf000) {
                ctx.kernel.window_aux.classic.drag = Some(Drag {
                    hwnd,
                    hit: if wp & 0xfff0 == 0xf010 { 2 } else { 17 },
                    start: (x, y),
                    bounds: ctx.kernel.window_rects[&hwnd],
                });
            }
            0
        }
        _ => return Ok(None),
    };
    Ok(Some(DispatchOutcome::ReturnedR0(result)))
}
