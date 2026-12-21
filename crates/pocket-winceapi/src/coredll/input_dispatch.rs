//! Guest pointer and keyboard input routing, state, capture and focus.

use super::*;

/// Give the built-in controls first refusal on a host input event.
///
/// On a device the tap never reaches the application at all: it goes to
/// the control's own window, and what the parent sees is the
/// `WM_COMMAND` the control chooses to send. So:
///
/// * `Some(Some((hwnd, msg, wp, lp)))` — a control turned the event
///   into a message for the parent (a button was clicked). `hwnd` is
///   the window the message is addressed to, which for a dialog's
///   control is the dialog, not the application's main window.
/// * `Some(None)` — a control swallowed the event (focus moved, a
///   character was typed); the application must not see it.
/// * `None` — no control was involved, so the event carries on to the
///   application unchanged. This is the path every full-screen game
///   takes, which is why a title with no controls is unaffected.
#[allow(clippy::option_option)]
fn has_native_input_ancestor(kernel: &KernelState, mut hwnd: u32) -> bool {
    for _ in 0..64 {
        if kernel.window_procs.get(&hwnd).is_some_and(|p| *p != 0) {
            return true;
        }
        let next = kernel
            .controls
            .get(hwnd)
            .map(|c| c.parent)
            .or_else(|| kernel.window_parents.get(&hwnd).copied());
        match next {
            Some(next) if next != 0 && next != hwnd => hwnd = next,
            _ => break,
        }
    }
    false
}

pub(super) fn controls_take_input(
    ctx: &mut CallCtx<'_>,
    ev: pocket_kernel::InputEvent,
) -> Option<Option<(u32, u32, u32, u32)>> {
    if !ctx
        .kernel
        .controls
        .pointer_capture
        .contains_key(&ctx.kernel.current_thread)
    {
        if let Some(outcome) = classic_window::take_input(ctx, ev) {
            return Some(outcome);
        }
    }
    if let Some(panel) = ctx
        .kernel
        .controls
        .panel(ctx.kernel.active_window)
        .filter(|panel| {
            panel.visible
                && (!panel.uses_navigation_bar() || ctx.kernel.pocket_pc_taskbar_visible())
        })
    {
        let hwnd = panel.hwnd;
        let action = match ev {
            InputEvent::PointerDown { x, y }
                if panel.ok_box_contains(i32::from(x), i32::from(y)) =>
            {
                ctx.kernel.controls.pointer_down_in_with_fonts(
                    hwnd,
                    i32::from(x),
                    i32::from(y),
                    &ctx.kernel.gdi,
                )
            }
            InputEvent::PointerUp { x, y } if panel.ok_pressed => ctx
                .kernel
                .controls
                .pointer_up_in(hwnd, i32::from(x), i32::from(y)),
            _ => None,
        };
        if let Some(action) = action {
            repaint_controls(ctx);
            return control_action_message(ctx, action);
        }
    }
    let shell = &mut ctx.kernel.gdi.shell_menus;
    if shell.taskbar_captured {
        match ev {
            InputEvent::PointerUp { .. } => {
                shell.taskbar_captured = false;
                return Some(None);
            }
            InputEvent::PointerMove { .. } => return Some(None),
            _ => {}
        }
    }
    let minimized = ctx.kernel.pocket_pc_minimized();
    if minimized
        || (ctx.kernel.pocket_pc_taskbar_visible() && !ctx.kernel.gdi.shell_menus.start_icon_hidden)
    {
        if let InputEvent::PointerDown { y, .. } = ev {
            if i32::from(y) < pocket_kernel::shell_menu::HEIGHT {
                ctx.kernel.gdi.shell_menus.taskbar_captured = true;
                restore_pocket_pc(ctx.kernel, FAKE_HWND);
                return Some(None);
            }
        }
    }
    if minimized {
        return Some(None);
    }
    ctx.kernel.refresh_control_visibility();
    if let InputEvent::PointerDown { x, y } = ev {
        if ctx
            .kernel
            .controls
            .dismiss_choice_popups_at(i32::from(x), i32::from(y))
        {
            repaint_controls(ctx);
        }
    }
    if matches!(ev, InputEvent::Text { .. }) && !crate::shell_keyboard::accepts_text(ctx) {
        return Some(None);
    }
    if crate::shell_keyboard::input(ctx, ev) {
        return Some(None);
    }
    if let Some(result) = crate::aygshell::menu_input(ctx, ev) {
        return Some(result);
    }
    let target = match ev {
        InputEvent::PointerDown { x, y }
        | InputEvent::PointerUp { x, y }
        | InputEvent::PointerMove { x, y } => ctx
            .kernel
            .controls
            .hit_test(i32::from(x), i32::from(y))
            .unwrap_or_else(|| active_window(ctx.kernel)),
        _ => input_window(ctx.kernel),
    };
    if !crate::window_enable::input_enabled(ctx.kernel, target) {
        if ctx
            .kernel
            .controls
            .get(target)
            .is_some_and(|c| crate::window_enable::input_enabled(ctx.kernel, c.parent))
        {
            return None;
        }
        return Some(None);
    }

    if matches!(
        ev,
        InputEvent::PointerDown { .. }
            | InputEvent::PointerUp { .. }
            | InputEvent::PointerMove { .. }
    ) && ctx
        .kernel
        .controls
        .pointer_capture
        .contains_key(&ctx.kernel.current_thread)
    {
        return None;
    }
    if ctx.kernel.controls.is_empty() {
        return None;
    }
    if let InputEvent::PointerDown { x, y }
    | InputEvent::PointerUp { x, y }
    | InputEvent::PointerMove { x, y } = ev
    {
        if native_control_at(ctx.kernel, i32::from(x), i32::from(y)).is_some()
            || trackbar::at(ctx.kernel, i32::from(x), i32::from(y)).is_some()
        {
            // The guest subclass must see the original event before the
            // system procedure changes selection or generates notifications.
            return None;
        }
    }
    if matches!(ev, pocket_kernel::InputEvent::KeyDown { .. })
        && has_native_input_ancestor(ctx.kernel, ctx.kernel.controls.focus)
        && focus_belongs_to_active(ctx.kernel, ctx.kernel.controls.focus)
    {
        // The application's parent also gets PreTranslateMessage before an
        // unsubclassed OS control. Otherwise B/Space becomes a literal space
        // in Navigator's optional-name EDIT before its parent can handle Next.
        return None;
    }
    if matches!(ev, InputEvent::KeyDown { .. })
        && ctx.kernel.controls.focus != 0
        && !focus_belongs_to_active(ctx.kernel, ctx.kernel.controls.focus)
    {
        return None;
    }
    let (edit_shift, edit_control) = edit_messages::modifiers(ctx.kernel);
    let previous_focus = ctx.kernel.controls.focus;
    ctx.kernel
        .controls
        .set_list_modifiers(edit_shift, edit_control);
    let action =
        match ev {
            pocket_kernel::InputEvent::PointerDown { x, y } => ctx
                .kernel
                .controls
                .pointer_down_with_fonts(x as i32, y as i32, &ctx.kernel.gdi),
            pocket_kernel::InputEvent::PointerUp { x, y } => {
                ctx.kernel.controls.pointer_up(x as i32, y as i32)
            }
            pocket_kernel::InputEvent::KeyDown { vk } => ctx
                .kernel
                .controls
                .key_down_with_modifiers(vk, edit_shift, edit_control, &ctx.kernel.gdi),
            pocket_kernel::InputEvent::PointerMove { x, y } => ctx
                .kernel
                .controls
                .pointer_move_with_fonts(x as i32, y as i32, &ctx.kernel.gdi),
            // Moves and key releases are not control input; a release only
            // matters through the press that captured it.
            _ => None,
        };
    notify_control_focus_change(ctx.kernel, previous_focus);
    let action = action?;
    // The control's appearance changed (pressed, focused, new text), and
    // on a device it would have invalidated itself.
    repaint_controls(ctx);
    control_action_message(ctx, action)
}

pub(super) fn control_pointer_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wparam: u32,
    lparam: u32,
) -> Option<ControlAction> {
    // A subclass calls its saved system procedure with client coordinates.
    let (x, y, _, _) = ctx.kernel.controls.screen_rect(hwnd)?;
    let previous_focus = ctx.kernel.controls.focus;
    ctx.kernel
        .controls
        .set_list_modifiers(wparam & 4 != 0, wparam & 8 != 0);
    let x = x.saturating_add(lparam as u16 as i16 as i32);
    let y = y.saturating_add((lparam >> 16) as u16 as i16 as i32);
    let action = match message {
        WM_LBUTTONDOWN => ctx
            .kernel
            .controls
            .pointer_down_with_fonts(x, y, &ctx.kernel.gdi),
        WM_LBUTTONUP => ctx.kernel.controls.pointer_up(x, y),
        _ => ctx
            .kernel
            .controls
            .pointer_move_with_fonts(x, y, &ctx.kernel.gdi),
    };
    notify_control_focus_change(ctx.kernel, previous_focus);
    if action.is_some() {
        repaint_controls(ctx);
    }
    action
}

pub(super) fn control_action_message(
    ctx: &mut CallCtx<'_>,
    action: ControlAction,
) -> Option<Option<(u32, u32, u32, u32)>> {
    queue_list_selection_changes(ctx.kernel);
    if matches!(action, ControlAction::Notify { hwnd, code, .. } if code == (-101i32) as u32 && ctx.kernel.controls.get(hwnd).is_some_and(|c| c.class == ControlClass::ListView))
    {
        return Some(None);
    }
    match action {
        ControlAction::Clicked { parent, id, hwnd } => {
            log::debug!("control id={id} clicked -> WM_COMMAND to 0x{parent:08x}");
            let wparam = (id & 0xFFFF) | (BN_CLICKED << 16);
            // Addressed to the control's *own* parent, not to the main
            // window. Solitaire's button strip is a dialog, and its
            // handlers live in the DialogProc registered for that panel;
            // stamping the MSG with the main window instead delivered
            // every `WM_COMMAND` to a proc that ignores these ids, which
            // is why the buttons visibly pressed but did nothing.
            Some(Some((parent, WM_COMMAND, wparam, hwnd)))
        }
        ControlAction::Notify {
            parent,
            id,
            hwnd,
            code,
            index,
        } => {
            if matches!(code, 1 | 9 | 0x300) {
                choice_controls::sync_edit(ctx.kernel, hwnd);
            }
            if code == 0x300
                && ctx
                    .kernel
                    .controls
                    .get(hwnd)
                    .is_some_and(|c| c.class == ControlClass::Edit)
            {
                return Some(Some((
                    parent,
                    WM_COMMAND,
                    (code << 16) | (id & 0xffff),
                    hwnd,
                )));
            }
            if matches!(code as i32, -450 | -451 | -454 | -322)
                && ctx.kernel.controls.get(hwnd).is_some_and(|c| {
                    matches!(c.class, ControlClass::TreeView | ControlClass::Header)
                })
            {
                return Some(Some((hwnd, common_controls::CHANGE, code, index as u32)));
            }
            if code == (-722i32) as u32
                && ctx
                    .kernel
                    .controls
                    .get(hwnd)
                    .is_some_and(|c| c.class == ControlClass::UpDown)
            {
                return Some(Some((hwnd, updown::CHANGE, index as u32, 0)));
            }
            if code == (-552i32) as u32
                && ctx
                    .kernel
                    .controls
                    .get(hwnd)
                    .is_some_and(|c| c.class == ControlClass::Tab)
            {
                return Some(Some((hwnd, tab_control::SELECT, index as u32, 0)));
            }
            if let Some(c) = ctx
                .kernel
                .controls
                .get(hwnd)
                .filter(|c| matches!(c.class, ControlClass::TrackBar | ControlClass::ScrollBar))
            {
                return Some(Some((
                    parent,
                    if c.style
                        & if c.class == ControlClass::ScrollBar {
                            1
                        } else {
                            2
                        }
                        != 0
                    {
                        0x115
                    } else {
                        0x114
                    },
                    if c.class == ControlClass::ScrollBar {
                        code | ((index as u32 & 65535) << 16)
                    } else {
                        code
                    },
                    hwnd,
                )));
            }
            if ctx
                .kernel
                .controls
                .get(hwnd)
                .is_some_and(|c| matches!(c.class, ControlClass::ListBox | ControlClass::ComboBox))
            {
                if code == 9
                    && ctx
                        .kernel
                        .controls
                        .get(hwnd)
                        .is_some_and(|c| c.class == ControlClass::ComboBox)
                {
                    // Acceptance is distinct from a selection preview. Native
                    // WordPad applies font/size only on CBN_SELENDOK. Keep the
                    // sequence on the sender so teardown cancels its remainder.
                    if ctx.kernel.posted_messages.len() < 256 {
                        ctx.kernel
                            .posted_messages
                            .push_back((hwnd, COMBO_NOTIFICATION, 9, 0));
                    }
                    return Some(None);
                }
                return Some(Some((parent, WM_COMMAND, (1 << 16) | (id & 0xffff), hwnd)));
            }
            if code == (-2i32) as u32 && ctx.kernel.controls.doc_lists.contains_key(&hwnd) {
                return doc_list::notification(ctx, hwnd, parent, id, index);
            }
            let key = (hwnd, -1001);
            let ptr = if let Some(ptr) = ctx.kernel.window_extra.get(&key).copied() {
                ptr
            } else {
                let ptr = ctx.kernel.heap.alloc(48).unwrap_or(0);
                if ptr == 0 {
                    return Some(None);
                }
                ctx.kernel.window_extra.insert(key, ptr);
                ptr
            };
            // The list keyboard path moves both selection and item focus.
            // Native LVN_ITEMCHANGED handlers use LVIS_FOCUSED to remember the
            // current icon; omitting it makes CoPilot restore its previous item.
            let new_state = if ctx
                .kernel
                .controls
                .get(hwnd)
                .is_some_and(|c| c.class == ControlClass::ListView)
            {
                3
            } else {
                2
            };
            let item_param = ctx
                .kernel
                .controls
                .get(hwnd)
                .and_then(|c| {
                    usize::try_from(index)
                        .ok()
                        .and_then(|i| c.list_items.get(i))
                })
                .map_or(0, |item| item.1);
            let words = if new_state == 3 && matches!(code as i32, -2 | -3 | -5) {
                // NMITEMACTIVATE carries the client point and item data,
                // followed by the key flags appended below.
                let (x, y) = ctx.kernel.controls.cursor_position;
                let (ox, oy, _, _) = ctx.kernel.controls.screen_rect(hwnd).unwrap_or_default();
                [
                    hwnd,
                    id,
                    code,
                    index as u32,
                    0,
                    new_state,
                    new_state,
                    0,
                    x.saturating_sub(ox) as u32,
                    y.saturating_sub(oy) as u32,
                    item_param,
                ]
            } else {
                [
                    hwnd,
                    id,
                    code,
                    index as u32,
                    0,
                    new_state,
                    0,
                    8,
                    0,
                    0,
                    item_param,
                ]
            };
            let bytes: Vec<_> = words
                .into_iter()
                .chain([0])
                .flat_map(u32::to_le_bytes)
                .collect();
            if ctx.cpu.write_mem(ptr, &bytes).is_err() {
                return Some(None);
            }
            Some(Some((parent, 0x4e, id, ptr)))
        }
        ControlAction::Consumed => Some(None),
    }
}

pub(super) fn key_state_value(ctx: &mut CallCtx<'_>, vk: u32) -> u32 {
    if vk >= 256 {
        return 0;
    }
    // Sonic/SEGA polls VK_LSHIFT/VK_LCONTROL, while Gizmondo buttons and
    // host bindings send generic SHIFT/CONTROL. Win32 generic modifier queries
    // also cover both sides; a specific right key must not press the left key.
    let modifiers: &[usize] = match vk {
        0x10 => &[0x10, 0xA0, 0xA1],
        0x11 => &[0x11, 0xA2, 0xA3],
        0x12 => &[0x12, 0xA4, 0xA5],
        0xA0 => &[0xA0, 0x10],
        0xA1 => &[0xA1, 0x10],
        0xA2 => &[0xA2, 0x11],
        0xA3 => &[0xA3, 0x11],
        0xA4 => &[0xA4, 0x12],
        0xA5 => &[0xA5, 0x12],
        _ => &[],
    };
    if !modifiers.is_empty() {
        let down = modifiers.iter().any(|&code| {
            ctx.kernel
                .pending_input
                .iter()
                .rev()
                .find_map(|event| match event {
                    InputEvent::KeyDown { vk } if usize::from(*vk) == code => Some(true),
                    InputEvent::KeyUp { vk } if usize::from(*vk) == code => Some(false),
                    _ => None,
                })
                .unwrap_or(ctx.kernel.pressed_keys[code])
        });
        return if down { 0x8000 } else { 0 };
    }
    let aliases = |code: usize| -> [usize; 2] {
        // The PocketPC layout exposes APP1..4 (C1..C4) separately from the
        // GAPI face buttons (D1..D4). Aliasing both makes a configuration
        // wizard detect one physical press twice. Retain the legacy Gizmondo mapping.
        if ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN {
            return [code, code];
        }
        match code {
            0xC1..=0xC4 => [code, code + 0x10],
            0xD1..=0xD4 => [code, code - 0x10],
            _ => [code, code],
        }
    };
    let queried = if vk < 256 {
        aliases(vk as usize)
    } else {
        [usize::MAX; 2]
    };
    let pressed_now = if vk < 256 {
        ctx.kernel.pressed_keys[queried[0]] || ctx.kernel.pressed_keys[queried[1]]
    } else {
        false
    };
    let pending_state = ctx
        .kernel
        .pending_input
        .iter()
        .rev()
        .find_map(|&event| {
            if let Some((pending, down)) = event.key_edge() {
                let keys = aliases(usize::from(pending));
                return (keys[0] == queried[0] || keys[0] == queried[1] || keys[1] == queried[0])
                    .then_some(down);
            }
            match event {
                InputEvent::PointerDown { .. } if vk == 1 => Some(true),
                InputEvent::PointerUp { .. } if vk == 1 => Some(false),
                InputEvent::MouseMessage { message, .. } => match (vk, message) {
                    (2, 0x204) | (4, 0x207) => Some(true),
                    (2, 0x205) | (4, 0x208) => Some(false),
                    _ => None,
                },
                _ => None,
            }
        })
        .unwrap_or(pressed_now);
    if pending_state {
        0x8000
    } else {
        0
    }
}

pub(super) fn get_key_state(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let vk = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(
        key_state_value(ctx, vk) as i16 as i32 as u32,
    ))
}

pub(super) fn get_async_key_state(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let vk = ctx.arg_u32(0)?;
    let held = key_state_value(ctx, vk);
    if vk >= 256 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // CE leaves the low bit unspecified. Capture history for legacy callers;
    // the PocketPC profile exposes its continuous down-state below. Neither
    // policy changes bit 15 or GetKeyState's separate semantics.
    ctx.kernel.async_keys.sync(
        &ctx.kernel.pending_input,
        ctx.kernel.gapi_action_key != pocket_kernel::gapi::VK_RETURN,
    );
    let aliases = [
        vk as usize,
        if ctx.kernel.gapi_action_key != pocket_kernel::gapi::VK_RETURN {
            match vk {
                0xc1..=0xc4 => vk as usize + 0x10,
                0xd1..=0xd4 => vk as usize - 0x10,
                _ => vk as usize,
            }
        } else {
            vk as usize
        },
    ];
    let keys: &[usize] = match vk {
        0x10 => &[0x10, 0xa0, 0xa1],
        0x11 => &[0x11, 0xa2, 0xa3],
        0x12 => &[0x12, 0xa4, 0xa5],
        0xa0 => &[0xa0, 0x10],
        0xa1 => &[0xa1, 0x10],
        0xa2 => &[0xa2, 0x11],
        0xa3 => &[0xa3, 0x11],
        0xa4 => &[0xa4, 0x12],
        0xa5 => &[0xa5, 0x12],
        _ => &aliases,
    };
    let mut pressed = false;
    for &key in keys {
        pressed |= ctx.kernel.async_keys.take(key);
    }
    if ctx.kernel.gapi_keys_queried && vk == u32::from(ctx.kernel.gapi_action_key) {
        pressed |= ctx
            .kernel
            .async_keys
            .take(usize::from(pocket_kernel::gapi::VK_RETURN));
    }
    // Chix uses CE's unspecified low bit as a held-state flag on PocketPC.
    // Gizmondo uses Tab for its Shift button and tests the same bit while
    // handling a second button. A query must not consume the held modifier.
    let held_low_bit = ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN
        || (vk == 0x09 && ctx.kernel.is_gizmondo());
    let low = if held_low_bit { held != 0 } else { pressed };
    // Both key-state APIs return signed SHORT, sign-extended in the ABI
    // result register. Native RichEdit tests r0 < 0 while dragging; returning
    // a positive 0x8000 makes it release capture despite MK_LBUTTON being set.
    Ok(DispatchOutcome::ReturnedR0(
        (held | u32::from(low)) as i16 as i32 as u32,
    ))
}

pub(super) fn enable_hardware_keyboard(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.hardware_keyboard_disabled = ctx.arg_u32(0)? == 0;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn keybd_event(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    let vk = ctx.arg_u32(0)? as u16;
    let flags = ctx.arg_u32(2)?;
    let event = if flags & KEYEVENTF_KEYUP != 0 {
        InputEvent::KeyUp { vk }
    } else {
        InputEvent::KeyDown { vk }
    };
    if let Some((_, keyboard)) = ctx
        .kernel
        .window_aux
        .desktop_input
        .as_ref()
        .filter(|_| ctx.kernel.window_aux.keyboard_callback.is_some())
    {
        let _ = keyboard.inject(&[event]);
    } else if ctx.kernel.pending_input.len() < 256 {
        ctx.kernel.pending_input.push_back(event);
    }
    log::debug!("keybd_event(vk=0x{vk:02x}, flags=0x{flags:08x}) -> {event:?}");
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `HWND GetFocus()` — the focused control if the user has tapped one,
/// otherwise the top-level window.
pub(super) fn get_focus(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let focus = ctx.kernel.controls.focus;
    Ok(DispatchOutcome::ReturnedR0(if focus != 0 {
        focus::current(ctx.kernel)
    } else if ctx.kernel.window_aux.classic.enabled || ctx.kernel.pocket_pc_minimized() {
        0
    } else {
        FAKE_HWND
    }))
}

/// `HWND SetFocus(HWND hWnd)` — returns the previously focused window.
///
/// This used to be a constant `1` thunk. A dialog that focuses its edit
/// field on `WM_INITDIALOG` depends on it landing somewhere real, or the
/// caret sits on nothing and typed keys go to the application instead.
pub(super) fn set_focus(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    focus::set(ctx)
}

pub(super) fn notify_control_focus_change(kernel: &mut KernelState, previous: u32) {
    let current = kernel.controls.focus;
    if previous == current {
        return;
    }
    if kernel
        .controls
        .get(previous)
        .is_some_and(|c| c.edit.list_item.is_some())
        && kernel.posted_messages.len() < 256
    {
        kernel.posted_messages.push_front((previous, 8, current, 0));
    }
    for (hwnd, code) in [(previous, 4), (current, 3)] {
        if kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::ComboBox)
            && kernel.posted_messages.len() < 256
        {
            kernel
                .posted_messages
                .push_back((hwnd, COMBO_NOTIFICATION, code, 0));
        }
    }
}

pub(crate) fn set_focus_value(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
) -> Result<DispatchOutcome, KernelError> {
    let previous = ctx.kernel.controls.focus;
    if hwnd != 0 && !crate::window_enable::input_enabled(ctx.kernel, hwnd) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if ctx
        .kernel
        .controls
        .get(hwnd)
        .is_some_and(|c| c.is_focusable())
    {
        ctx.kernel.controls.focus = hwnd;
        repaint_controls(ctx);
    } else if hwnd == 0 || is_legacy_hwnd_namespace(hwnd) || window_exists(ctx.kernel, hwnd) {
        // Focus moved off the controls onto the top-level window.
        ctx.kernel.controls.focus = if ctx.kernel.window_procs.contains_key(&hwnd) {
            hwnd
        } else {
            0
        };
        if previous != ctx.kernel.controls.focus {
            repaint_controls(ctx);
        }
    }
    notify_control_focus_change(ctx.kernel, previous);
    remember_window_focus(ctx.kernel);
    crate::shell_keyboard::service(ctx);
    // No prior focus is NULL, not a fabricated previous window handle.
    Ok(DispatchOutcome::ReturnedR0(previous))
}

// Ordinary Pocket PC dialogs are positioned within the work area. Dialogs
// initialized by the shell already account for the navigation bar internally.
pub(super) fn dialog_work_area_top(kernel: &KernelState, hwnd: u32) -> Option<i32> {
    if kernel.pocket_pc_taskbar_visible()
        && !kernel
            .controls
            .panel(hwnd)
            .is_some_and(|panel| panel.uses_navigation_bar())
    {
        Some(pocket_kernel::shell_menu::HEIGHT)
    } else {
        None
    }
}

pub(super) fn get_capture(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel
            .controls
            .pointer_capture
            .get(&ctx.kernel.current_thread)
            .copied()
            .unwrap_or(0),
    ))
}

fn finish_capture(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let Some(index) = callback_frame_index(
        &ctx.kernel.controls.capture_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |(t, thunk, f, _)| (*t, *thunk, f.sp),
    ) else {
        return Ok(None);
    };
    let (_, _, f, result) = ctx.kernel.controls.capture_frames.remove(index);
    for (r, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(f.args)
    {
        ctx.cpu.write_reg(r, v)?;
    }
    ctx.cpu.write_reg(ArmReg::Sp, f.sp)?;
    ctx.cpu.write_reg(ArmReg::Lr, f.lr)?;
    Ok(Some(DispatchOutcome::ReturnedR0(result)))
}

fn change_capture(
    ctx: &mut CallCtx<'_>,
    target: u32,
    release: bool,
) -> Result<DispatchOutcome, KernelError> {
    let thread = ctx.kernel.current_thread;
    let old = ctx
        .kernel
        .controls
        .pointer_capture
        .get(&thread)
        .copied()
        .unwrap_or(0);
    if target != 0 {
        let known = ctx.kernel.window_classes.contains_key(&target)
            || ctx.kernel.window_rects.contains_key(&target)
            || ctx.kernel.controls.get(target).is_some()
            || ctx.kernel.controls.panel(target).is_some();
        if !known
            || ctx
                .kernel
                .window_threads
                .get(&target)
                .is_some_and(|t| *t != thread)
        {
            set_thread_error(ctx, 1400);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        ctx.kernel.controls.pointer_capture.insert(thread, target);
    } else {
        ctx.kernel.controls.pointer_capture.remove(&thread);
    }
    let result = if release { u32::from(old != 0) } else { old };
    if old != 0 && old != target {
        if let Some(proc) = ctx
            .kernel
            .window_procs
            .get(&old)
            .copied()
            .filter(|p| *p != 0)
        {
            let frame = GuestCallFrame {
                args: [
                    ctx.arg_u32(0)?,
                    ctx.arg_u32(1)?,
                    ctx.arg_u32(2)?,
                    ctx.arg_u32(3)?,
                ],
                sp: ctx.cpu.read_reg(ArmReg::Sp)?,
                lr: ctx.cpu.read_reg(ArmReg::Lr)?,
            };
            ctx.kernel
                .controls
                .capture_frames
                .push((thread, ctx.thunk.thunk_va, frame, result));
            ctx.cpu.write_reg(ArmReg::R0, old)?;
            ctx.cpu.write_reg(ArmReg::R1, 0x215)?;
            ctx.cpu.write_reg(ArmReg::R2, 0)?;
            ctx.cpu.write_reg(ArmReg::R3, target)?;
            ctx.cpu.write_reg(ArmReg::Lr, ctx.thunk.thunk_va)?;
            return Ok(DispatchOutcome::JumpTo(proc));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(result))
}

pub(super) fn set_capture(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(out) = finish_capture(ctx)? {
        return Ok(out);
    }
    let target = ctx.arg_u32(0)?;
    change_capture(ctx, target, false)
}

pub(super) fn release_capture(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(out) = finish_capture(ctx)? {
        return Ok(out);
    }
    change_capture(ctx, 0, true)
}

pub(crate) fn monotonic_ms() -> u64 {
    monotonic_micros() / 1000
}

pub(super) fn pointer_position(ev: InputEvent) -> Option<(i32, i32)> {
    match ev {
        InputEvent::PointerDown { x, y }
        | InputEvent::PointerMove { x, y }
        | InputEvent::PointerUp { x, y }
        | InputEvent::MouseMessage { x, y, .. } => Some((i32::from(x), i32::from(y))),
        _ => None,
    }
}

pub(super) fn update_key_state(ctx: &mut CallCtx<'_>, ev: pocket_kernel::InputEvent) {
    // Background keys belong to the shell. They must not arm a repeat
    // that outlives the taskbar interaction.
    if ev.key_edge().is_some() && ctx.kernel.pocket_pc_minimized() {
        return;
    }
    if let InputEvent::HotKey {
        registration,
        down,
        notify,
    } = ev
    {
        let vk = registration.key;
        if down && notify && ctx.kernel.window_aux.hotkeys.contains(&registration) {
            ctx.kernel.window_aux.held_hotkeys.insert(vk, registration);
        } else if !down {
            ctx.kernel.window_aux.held_hotkeys.remove(&vk);
        }
        let edge = if down {
            InputEvent::KeyDown { vk }
        } else {
            InputEvent::KeyUp { vk }
        };
        return update_key_state(ctx, edge);
    }
    if let Some(point) = pointer_position(ev) {
        ctx.kernel.controls.cursor_position = point;
    }
    match ev {
        InputEvent::MouseMessage { message, .. } => match message {
            0x204 => ctx.kernel.pressed_keys[2] = true,
            0x205 => ctx.kernel.pressed_keys[2] = false,
            0x207 => ctx.kernel.pressed_keys[4] = true,
            0x208 => ctx.kernel.pressed_keys[4] = false,
            _ => {}
        },

        pocket_kernel::InputEvent::KeyDown { vk } => {
            if vk == 0x0d && !ctx.kernel.pressed_keys[0x0d] {
                ctx.kernel
                    .controls
                    .recognized_holds
                    .retain(|(thread, _, _, _)| *thread != ctx.kernel.current_thread);
            }
            ctx.kernel.hold_key(vk, monotonic_ms());
        }
        pocket_kernel::InputEvent::KeyUp { vk } => {
            if vk == 0x0d {
                ctx.kernel
                    .controls
                    .recognized_holds
                    .retain(|(thread, _, _, _)| *thread != ctx.kernel.current_thread);
            }
            ctx.kernel.release_key(vk);
        }
        InputEvent::PointerDown { .. } => {
            ctx.kernel
                .controls
                .recognized_holds
                .retain(|(thread, _, _, _)| *thread != ctx.kernel.current_thread);
            ctx.kernel.pressed_keys[1] = true;
        }
        InputEvent::PointerUp { .. } => {
            ctx.kernel
                .controls
                .recognized_holds
                .retain(|(thread, _, _, _)| *thread != ctx.kernel.current_thread);
            ctx.kernel.pressed_keys[1] = false;
        }
        pocket_kernel::InputEvent::TouchSteeringPosition { .. }
        | pocket_kernel::InputEvent::StylusAim { .. }
        | pocket_kernel::InputEvent::KeyboardRotation { .. }
        | pocket_kernel::InputEvent::Text { .. }
        | pocket_kernel::InputEvent::PointerMove { .. }
        | InputEvent::HotKey { .. } => {}
    }
}

/// Keyboard input follows focus. Unclaimed pointer input belongs to the
/// native child under the pointer, in that child's client coordinates.
pub(super) fn pointer_window_at(kernel: &KernelState, x: i32, y: i32) -> Option<u32> {
    let window = classic_window::window_at(kernel, x, y);
    let control = kernel
        .controls
        .hit_test(x, y)
        .filter(|&h| kernel.window_region_contains(h, x, y));
    // A desktop's full-screen list view is behind unrelated windows,
    // including the taskbar. An intermediate native parent, such as the
    // desktop's ATL container, must still let its own list receive input.
    if let (Some(window), Some(control)) = (window, control) {
        if !focus_belongs_to_window(kernel, control, window)
            && kernel.window_rects.keys().any(|desktop| {
                kernel.is_desktop_window(*desktop)
                    && focus_belongs_to_window(kernel, control, *desktop)
            })
        {
            return Some(window);
        }
    }
    control.or(window)
}

fn native_control_at(kernel: &KernelState, x: i32, y: i32) -> Option<u32> {
    let hwnd = pointer_window_at(kernel, x, y)?;
    if !crate::window_enable::input_enabled(kernel, hwnd) {
        return None;
    }
    let proc = kernel.window_procs.get(&hwnd).copied()?;
    (proc != 0 && Some(proc) != builtin_window_proc(kernel, hwnd)).then_some(hwnd)
}

pub(super) fn addressed_input(
    kernel: &KernelState,
    event: InputEvent,
) -> Option<(u32, u32, u32, u32)> {
    addressed_input_for_thread(kernel, event, kernel.current_thread)
}

pub(super) fn translate_native_click(
    kernel: &mut KernelState,
    event: InputEvent,
    addressed: Option<(u32, u32, u32, u32)>,
) -> Option<(u32, u32, u32, u32)> {
    const GCL_STYLE: i32 = -26;
    const CS_DBLCLKS: u32 = 0x0008;
    if !matches!(
        event,
        InputEvent::PointerDown { .. }
            | InputEvent::PointerUp { .. }
            | InputEvent::PointerMove { .. }
    ) {
        return addressed;
    }
    if matches!(event, InputEvent::PointerMove { .. }) {
        kernel
            .controls
            .native_left_click(event, None, std::time::Instant::now());
        return addressed;
    }
    let target = addressed.map(|(hwnd, _, _, _)| hwnd).filter(|hwnd| {
        kernel.window_classes.get(hwnd).is_some_and(|name| {
            kernel
                .gdi
                .class_values
                .get(&(name.to_lowercase(), GCL_STYLE))
                .is_some_and(|style| style & CS_DBLCLKS != 0)
        })
    });
    if kernel
        .controls
        .native_left_click(event, target, std::time::Instant::now())
    {
        return addressed.map(|(hwnd, _, buttons, point)| (hwnd, WM_LBUTTONDBLCLK, buttons, point));
    }
    addressed
}

/// Modal loops retain the normal native-child input ABI, but cannot address
/// windows outside their own tree (including the disabled owner underneath).
pub(super) fn modal_native_input(
    kernel: &KernelState,
    modal: u32,
    event: InputEvent,
) -> Option<(u32, u32, u32, u32)> {
    let target = match event {
        InputEvent::PointerDown { x, y }
        | InputEvent::PointerMove { x, y }
        | InputEvent::PointerUp { x, y }
        | InputEvent::MouseMessage { x, y, .. } => kernel
            .controls
            .pointer_capture
            .get(&kernel.current_thread)
            .copied()
            .or_else(|| native_control_at(kernel, i32::from(x), i32::from(y)))
            .or_else(|| {
                let h = pointer_window_at(kernel, i32::from(x), i32::from(y))?;
                if let Some(c) = kernel
                    .controls
                    .get(h)
                    .filter(|c| c.class == ControlClass::Static && c.style & 0x100 == 0)
                {
                    return Some(c.parent);
                }
                (matches!(event, InputEvent::MouseMessage { .. })
                    || kernel.controls.panel(h).is_some())
                .then_some(h)
            })?,
        InputEvent::KeyDown { .. } | InputEvent::KeyUp { .. } => input_window(kernel),
        _ => return None,
    };
    let builtin_mouse =
        matches!(event, InputEvent::MouseMessage { .. }) && kernel.controls.get(target).is_some();
    let native = kernel
        .window_procs
        .get(&target)
        .is_some_and(|p| *p != 0 && Some(*p) != builtin_window_proc(kernel, target));
    if target == modal || kernel.controls.panel(target).is_some() {
        let (x, y) = match event {
            InputEvent::PointerDown { x, y }
            | InputEvent::PointerUp { x, y }
            | InputEvent::PointerMove { x, y }
            | InputEvent::MouseMessage { x, y, .. } => (i32::from(x), i32::from(y)),
            _ => return None,
        };
        let (ox, oy) = kernel.window_client_origin(target)?;
        let (w, h) = window_client_size(kernel, target)?;
        if x < ox || y < oy || x >= ox.saturating_add(w) || y >= oy.saturating_add(h) {
            return None;
        }
    }
    if !focus_belongs_to_window(kernel, target, modal)
        || !crate::window_enable::input_enabled(kernel, target)
        || (!builtin_mouse && !native)
    {
        return None;
    }
    addressed_input(kernel, event).filter(|m| m.0 == target)
}

pub(super) fn addressed_input_for_thread(
    kernel: &KernelState,
    event: InputEvent,
    thread: usize,
) -> Option<(u32, u32, u32, u32)> {
    if let InputEvent::HotKey {
        registration,
        down,
        notify,
    } = event
    {
        return (notify
            && registration.thread == thread
            && kernel.window_aux.hotkeys.contains(&registration))
        .then(|| registration.message(down));
    }
    let (message, wp, lp) = input_to_message(event)?;
    let (x, y) = match event {
        InputEvent::PointerDown { x, y }
        | InputEvent::PointerUp { x, y }
        | InputEvent::PointerMove { x, y }
        | InputEvent::MouseMessage { x, y, .. } => (i32::from(x), i32::from(y)),
        InputEvent::Text { .. }
            if kernel.shell_keyboard.sip && kernel.shell_keyboard.target != 0 =>
        {
            return Some((kernel.shell_keyboard.target, message, wp, lp))
        }
        _ => {
            let target = input_window(kernel);
            return crate::window_enable::input_enabled(kernel, target)
                .then_some((target, message, wp, lp));
        }
    };
    let left = match message {
        WM_LBUTTONDOWN => true,
        WM_LBUTTONUP => false,
        _ => kernel.pressed_keys[1],
    };
    let buttons = u32::from(left)
        | (u32::from(kernel.pressed_keys[2]) << 1)
        | (u32::from(kernel.pressed_keys[4]) << 4)
        | (u32::from(kernel.pressed_keys[0x10]) << 2)
        | (u32::from(kernel.pressed_keys[0x11]) << 3);
    let wp = (wp & 0xffff0000) | buttons;
    if message == 0x20a {
        return Some((input_window(kernel), message, wp, lp));
    }
    if let Some(hwnd) = kernel
        .controls
        .pointer_capture
        .get(&thread)
        .copied()
        .or_else(|| {
            kernel
                .controls
                .captured_list_view()
                .filter(|h| window_thread(kernel, *h) == thread)
        })
    {
        let (ox, oy) = coordinates::origin(kernel, hwnd).unwrap_or((0, 0));
        let local = coordinates::client_lparam(x.wrapping_sub(ox), y.wrapping_sub(oy));
        return Some((hwnd, message, wp, local));
    }
    let active = active_window(kernel);
    let pointer_target = native_control_at(kernel, x, y)
        .or_else(|| trackbar::at(kernel, x, y))
        .or_else(|| {
            pointer_window_at(kernel, x, y).filter(|h| {
                kernel
                    .controls
                    .get(*h)
                    .is_some_and(|c| c.class != ControlClass::Static || c.style & 0x100 != 0)
            })
        })
        .filter(|h| crate::window_enable::input_enabled(kernel, *h));
    if let Some(hwnd) = pointer_target.filter(|h| {
        kernel.controls.get(*h).is_some() || kernel.controls.panel_handles().next().is_none()
    }) {
        let (ox, oy) = coordinates::origin(kernel, hwnd)?;
        let local = coordinates::client_lparam(x.wrapping_sub(ox), y.wrapping_sub(oy));
        return Some((hwnd, message, wp, local));
    }
    let root = pointer_target.unwrap_or(active);
    let mut candidates = Vec::new();
    // Modeless dialogs live in Controls::panels, not necessarily in
    // window_rects. Their empty client area is still a real mouse target:
    // Snails handles its GAPI menu taps in the child dialog's DialogProc.
    // A native hit on the frame still has to resolve its child dialogs.
    let panel_z: std::collections::HashMap<_, _> = kernel
        .controls
        .panel_handles()
        .enumerate()
        .map(|(i, hwnd)| (hwnd, i + 1))
        .collect();
    let windows: std::collections::BTreeSet<_> = kernel
        .window_rects
        .keys()
        .copied()
        .chain(kernel.controls.panel_handles())
        .collect();
    for hwnd in windows {
        if kernel.controls.get(hwnd).is_some()
            || !focus_belongs_to_window(kernel, hwnd, root)
            || !window_is_visible(kernel, hwnd)
            || !crate::window_enable::input_enabled(kernel, hwnd)
        {
            continue;
        }
        let Some((ox, oy)) = coordinates::origin(kernel, hwnd) else {
            continue;
        };
        let (width, height) = if let Some(panel) = kernel.controls.panel(hwnd) {
            (
                panel.w - 2 * i32::from(panel.border),
                panel.h - 2 * i32::from(panel.border) - panel.caption_h(),
            )
        } else {
            let rect = &kernel.window_rects[&hwnd];
            (rect.2, rect.3)
        };
        if x < ox || y < oy || x >= ox.saturating_add(width) || y >= oy.saturating_add(height) {
            continue;
        }
        let mut depth = 0;
        let mut z = 0;
        let mut current = hwnd;
        for _ in 0..64 {
            z = z.max(panel_z.get(&current).copied().unwrap_or(0));
            if current == root {
                break;
            }
            let Some(parent) = kernel.window_parents.get(&current).copied() else {
                break;
            };
            if parent == current {
                break;
            }
            depth += 1;
            current = parent;
        }
        if pointer_target.is_some() && z == 0 {
            continue;
        }
        candidates.push((z, depth, hwnd, ox, oy));
    }
    candidates.sort_unstable();
    let (hwnd, ox, oy) = if let Some((_, _, hwnd, ox, oy)) = candidates.last().copied() {
        (hwnd, ox, oy)
    } else {
        let origin = coordinates::origin(kernel, root);
        let (ox, oy) = if pointer_target.is_some() {
            origin?
        } else {
            origin.unwrap_or((0, 0))
        };
        (root, ox, oy)
    };
    let local = coordinates::client_lparam(x.wrapping_sub(ox), y.wrapping_sub(oy));
    crate::window_enable::input_enabled(kernel, hwnd).then_some((hwnd, message, wp, local))
}

pub(super) fn pending_input_is_available(ctx: &CallCtx<'_>) -> bool {
    pending_input_is_available_for(ctx.kernel, ctx.kernel.current_thread, ctx.thunk.thunk_va)
}

fn pending_input_is_available_for(kernel: &KernelState, owner: usize, thunk: u32) -> bool {
    if let Some(modal) = &kernel.modal {
        return modal.interaction.owner == (owner, thunk);
    }
    if let Some(doc) = &kernel.local_document {
        return (doc.navigation.owner.0, doc.navigation.owner.1) == (owner, thunk);
    }
    if kernel
        .control_panel
        .as_ref()
        .is_some_and(|panel| panel.thread != owner || panel.thunk != thunk)
    {
        return false;
    }
    // Run starts Browse on a second UI thread. Its common dialog owns input
    // until it returns; the still-running Run modal pump must not consume it.
    if kernel
        .controls
        .file_dialog
        .as_ref()
        .is_some_and(|d| d.thread != owner)
    {
        return false;
    }
    // Explorer's folder pump stays alive while the taskbar tracks Start.
    // Only the tracking call may consume those events, including during
    // owner-draw callbacks that temporarily enter another message pump.
    kernel
        .gdi
        .shell_menus
        .tracking
        .as_ref()
        .is_none_or(|t| t.thread == owner && t.thunk == thunk)
}

/// Pop one queued host input event, rewriting its virtual key for GAPI
/// guests.
///
/// The legacy/Gizmondo profile maps confirm to the advertised vkA.
/// Pocket PC advertises VK_RETURN for the physical select button, so a
/// game can use the GAPI direction table and still bind Enter explicitly
/// (COD2 binds it to Fire). Apply the same device choice in both queue paths.
pub(super) fn take_pending_input(ctx: &mut CallCtx<'_>) -> Option<InputEvent> {
    if !pending_input_is_available(ctx) {
        return None;
    }
    if let Some(up) = ctx.kernel.touch_steering.take_release() {
        ctx.kernel.async_keys.observe(up);
        return Some(up);
    }
    let ev = loop {
        match ctx.kernel.pop_pending_input() {
            Some(event @ InputEvent::TouchSteeringPosition { x, y }) => {
                if ctx.kernel.touch_steering.enabled
                    && ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN
                    && !ctx.kernel.shell_keyboard.visible
                {
                    if let Some(up) = ctx.kernel.stylus_stick.cancel() {
                        ctx.kernel.requeue_pending_front(event);
                        break up;
                    }
                    if let Some(mapped) = ctx.kernel.touch_steering.position(
                        x,
                        y,
                        ctx.kernel.shell_keyboard.rotation,
                        ctx.kernel.framebuffer.width,
                        ctx.kernel.framebuffer.height,
                    ) {
                        ctx.kernel.async_keys.observe(mapped);
                        break mapped;
                    }
                }
            }
            Some(event @ InputEvent::StylusAim { x, y }) => {
                if ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN
                    && !ctx.kernel.shell_keyboard.visible
                {
                    if x != 0 || y != 0 {
                        if let Some(up) = ctx.kernel.touch_steering.cancel() {
                            ctx.kernel.requeue_pending_front(event);
                            break up;
                        }
                    }
                    ctx.kernel.stylus_stick.velocity(x, y);
                }
            }
            Some(event @ InputEvent::HotKey { .. }) => break event,
            Some(event @ InputEvent::PointerDown { .. }) => {
                if let Some(up) = ctx.kernel.touch_steering.cancel() {
                    ctx.kernel.requeue_pending_front(event);
                    break up;
                }
                // A real touch owns the single stylus. Release the emulated
                // stroke first and don't resume it without a fresh host axis.
                if let Some(up) = ctx.kernel.stylus_stick.cancel() {
                    ctx.kernel.requeue_pending_front(event);
                    break up;
                }
                break event;
            }
            Some(event @ InputEvent::KeyboardRotation { .. }) => {
                if let Some(up) = ctx.kernel.touch_steering.cancel() {
                    ctx.kernel.requeue_pending_front(event);
                    break up;
                }
                break event;
            }
            Some(event) => {
                if ctx.kernel.touch_steering.enabled
                    && ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN
                    && !ctx.kernel.shell_keyboard.visible
                {
                    if let Some(mapped) = ctx.kernel.touch_steering.input(
                        event,
                        ctx.kernel.shell_keyboard.rotation,
                        ctx.kernel.framebuffer.width,
                        ctx.kernel.framebuffer.height,
                    ) {
                        ctx.kernel.async_keys.observe(mapped);
                        break mapped;
                    }
                } else {
                    break event;
                }
            }
            None => {
                if ctx.kernel.shell_keyboard.visible {
                    break ctx
                        .kernel
                        .touch_steering
                        .cancel()
                        .or_else(|| ctx.kernel.stylus_stick.cancel())?;
                }
                let event = ctx.kernel.stylus_stick.tick(
                    std::time::Instant::now(),
                    ctx.kernel.framebuffer.width,
                    ctx.kernel.framebuffer.height,
                )?;
                ctx.kernel.async_keys.observe(event);
                break event;
            }
        }
    };
    ctx.kernel.refresh_control_visibility();
    if matches!(ev, InputEvent::KeyDown { .. }) {
        restore_active_dialog_focus(ctx.kernel);
    }
    Some(remap_input(
        user_input(ctx.kernel, ev),
        ctx.kernel.gapi_keys_queried,
        ctx.kernel.gapi_action_key,
    ))
}

/// Host events stay in panel pixels in the queue, including during PM_NOREMOVE.
/// Convert once before hit testing, capture and client-origin translation.
pub(super) fn user_input(kernel: &KernelState, ev: InputEvent) -> InputEvent {
    let scale = kernel.user_pixel_scale();
    if scale != 1 {
        return map_pointer(ev, |v| v / scale);
    }
    ev
}

fn map_pointer(mut ev: InputEvent, map: impl Fn(u16) -> u16) -> InputEvent {
    match &mut ev {
        InputEvent::PointerDown { x, y }
        | InputEvent::PointerMove { x, y }
        | InputEvent::PointerUp { x, y }
        | InputEvent::MouseMessage { x, y, .. } => {
            *x = map(*x);
            *y = map(*y);
        }
        _ => {}
    }
    ev
}

/// A modal return can leave the saved focus in an earlier popup. Do not
/// deliver the next console key to that popup's control. Prefer the last
/// explicit child focus, then the first tab stop used by dialog initialization.
/// Only repair focus outside the active child tree; retain a hidden control
/// inside the current page so its native parent still handles shortcuts.
pub(super) fn restore_active_dialog_focus(kernel: &mut KernelState) {
    if let Some(target) = active_dialog_focus(kernel) {
        kernel.controls.focus = target;
    }
}

pub(super) fn active_dialog_focus(kernel: &KernelState) -> Option<u32> {
    if kernel.active_window == 0 || focus_belongs_to_active(kernel, kernel.controls.focus) {
        return None;
    }
    if let Some(target) = kernel
        .window_extra
        .get(&(kernel.active_window, -1201))
        .copied()
    {
        if focus_belongs_to_active(kernel, target)
            && window_is_visible(kernel, target)
            && kernel
                .controls
                .get(target)
                .is_some_and(|c| c.enabled && c.is_focusable())
        {
            return Some(target);
        }
    }
    kernel
        .controls
        .children_of(kernel.active_window)
        .into_iter()
        .find(|h| {
            kernel.controls.get(*h).is_some_and(|c| {
                c.enabled
                    && c.style & 0x10000 != 0
                    && c.is_focusable()
                    && window_is_visible(kernel, *h)
            })
        })
}

/// Private dialog-manager slot, alongside the stored default button (-1200).
/// Remember explicit child focus even when the application omits WS_TABSTOP.
fn remember_window_focus(kernel: &mut KernelState) {
    let focus = kernel.controls.focus;
    if !kernel
        .controls
        .get(focus)
        .is_some_and(|c| c.enabled && c.is_focusable())
    {
        return;
    }
    let mut root = focus;
    for _ in 0..64 {
        let parent = if let Some(c) = kernel.controls.get(root) {
            Some(c.parent)
        } else if kernel
            .window_styles
            .get(&root)
            .is_some_and(|s| s.0 & 0x40000000 != 0)
        {
            kernel.window_parents.get(&root).copied()
        } else {
            kernel.window_extra.insert((root, -1201), focus);
            return;
        };
        match parent {
            Some(parent) if parent != 0 && parent != root => root = parent,
            _ => return,
        }
    }
}

pub(crate) fn remap_input(ev: InputEvent, queried: bool, action: u16) -> InputEvent {
    let remapped = match ev {
        InputEvent::KeyDown { vk } => InputEvent::KeyDown {
            vk: pocket_kernel::gapi::remap_host_key_with_action(vk, queried, action),
        },
        InputEvent::KeyUp { vk } => InputEvent::KeyUp {
            vk: pocket_kernel::gapi::remap_host_key_with_action(vk, queried, action),
        },
        other => other,
    };
    if remapped != ev {
        log::debug!("remapped host input {ev:?} to {remapped:?} for GAPI guest");
    }
    remapped
}

// ---------- Locale ----------

/// WinCE ShowCursor returns the new signed display count, not a BOOL.
/// https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453730(v=msdn.10)
pub(super) fn show_cursor(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let show = ctx.arg_u32(0)? != 0;
    let thread = current_thread_id(ctx);
    let count = ctx
        .kernel
        .controls
        .cursor_display_counts
        .entry(thread)
        .or_insert(-1);
    *count = if show {
        count.wrapping_add(1)
    } else {
        count.wrapping_sub(1)
    };
    Ok(DispatchOutcome::ReturnedR0(*count as u32))
}

pub(super) fn create_cursor(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0xDEAD_6801))
}

pub(super) fn destroy_cursor(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn inject_pointer_events(state: &mut KernelState, events: &[InputEvent]) {
    if let Some((_, desktop)) = state
        .window_aux
        .desktop_input
        .as_ref()
        .filter(|(_, desktop)| desktop.is_active())
    {
        let _ = desktop.inject(events);
    } else {
        // Guest injection starts in USER units. Queue it in the same units as host events.
        let scale = state.user_pixel_scale();
        state.pending_input.extend(
            events
                .iter()
                .copied()
                .map(|ev| map_pointer(ev, |v| v.saturating_mul(scale))),
        );
    }
}

/// Windows CE mouse injection; dwExtraInfo is unsupported by CE itself.
pub(super) fn mouse_event(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let flags = ctx.arg_u32(0)?;
    let dx = ctx.arg_u32(1)?;
    let dy = ctx.arg_u32(2)?;
    let data = ctx.arg_u32(3)?;
    let _extra = ctx.arg_u32(4)?;
    let (old_x, old_y) = ctx.kernel.controls.cursor_position;
    let (w, h) = screen_dims(ctx);
    let max_x = w.saturating_sub(1).min(u16::MAX as u32) as i64;
    let max_y = h.saturating_sub(1).min(u16::MAX as u32) as i64;
    let (x, y) = if flags & 0x8000 != 0 {
        (
            (i64::from(dx.min(65535)) * max_x + 32767) / 65535,
            (i64::from(dy.min(65535)) * max_y + 32767) / 65535,
        )
    } else if flags & 1 != 0 {
        // The emulated pointer has neutral speed/acceleration (1:1).
        (
            i64::from(old_x) + i64::from(dx as i32),
            i64::from(old_y) + i64::from(dy as i32),
        )
    } else {
        (i64::from(old_x), i64::from(old_y))
    };
    let x = x.clamp(0, max_x) as u16;
    let y = y.clamp(0, max_y) as u16;
    let mut events = Vec::with_capacity(8);
    if flags & 0x8001 != 0 {
        ctx.kernel.controls.cursor_position = (i32::from(x), i32::from(y));
    }
    if flags & 1 != 0 {
        events.push(InputEvent::PointerMove { x, y });
    }
    // Use the regular stylus route, including capture, native controls and
    // built-in controls. No foreground-window-only shortcut for left clicks.
    if flags & 2 != 0 {
        events.push(InputEvent::PointerDown { x, y });
    }
    if flags & 4 != 0 {
        events.push(InputEvent::PointerUp { x, y });
    }
    for (flag, message) in [(8, 0x204), (16, 0x205), (32, 0x207), (64, 0x208)] {
        if flags & flag != 0 {
            events.push(InputEvent::MouseMessage {
                message,
                x,
                y,
                data: 0,
            });
        }
    }
    if flags & 0x800 != 0 {
        events.push(InputEvent::MouseMessage {
            message: 0x20a,
            x,
            y,
            data: data as i16,
        });
    }
    inject_pointer_events(ctx.kernel, &events);
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn set_cursor_pos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let x = ctx.arg_u32(0)? as i32;
    let y = ctx.arg_u32(1)? as i32;
    let (w, h) = screen_dims(ctx);
    let max_x = w.saturating_sub(1).min(u16::MAX as u32) as i32;
    let max_y = h.saturating_sub(1).min(u16::MAX as u32) as i32;
    let position = (x.clamp(0, max_x), y.clamp(0, max_y));
    if ctx.kernel.controls.cursor_position != position {
        ctx.kernel.controls.cursor_position = position;
        // Share mouse_event/host motion routing, including capture and child
        // coordinate conversion. No fabricated foreground-only WM_MOUSEMOVE.
        inject_pointer_events(
            ctx.kernel,
            &[InputEvent::PointerMove {
                x: position.0 as u16,
                y: position.1 as u16,
            }],
        );
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn get_cursor_pos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let point = ctx.arg_u32(0)?;
    if point != 0 {
        let (x, y) = ctx.kernel.controls.cursor_position;
        ctx.cpu.write_mem(point, &x.to_le_bytes())?;
        ctx.cpu.write_mem(point + 4, &y.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(crate) fn set_cursor(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let cursor = ctx.arg_u32(0)?;
    let previous = std::mem::replace(&mut ctx.kernel.controls.cursor_handle, cursor);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn get_cursor(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel.controls.cursor_handle,
    ))
}

// ---------- Soft-Input-Panel ----------
//
// SIPINFO is 48 bytes on WinCE ARM; shell and COREDLL share its state.
pub(super) fn sip_show_im(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let show = ctx.arg_u32(0)? != 0;
    crate::shell_keyboard::sip_show(ctx, show);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn sip_get_info(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    crate::shell_keyboard::sip_info(ctx, p)
}
