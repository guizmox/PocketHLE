//! Dialog templates, modal callbacks, message boxes and shell paths.

use super::*;

/// Register the window metadata shared by built-in modal panels.
/// The caller controls when the panel takes focus and becomes active.
pub(super) fn register_modal_panel(
    kernel: &mut KernelState,
    hwnd: u32,
    owner: u32,
    rect: (i32, i32, i32, i32),
    caption: String,
    command: u32,
) {
    let (x, y, w, h) = rect;
    kernel
        .controls
        .add_panel(pocket_kernel::controls::DialogPanel {
            hwnd,
            x,
            y,
            w,
            h,
            visible: true,
            border: true,
            caption: Some(caption),
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(command),
            caption_help: false,
        });
    kernel.window_classes.insert(hwnd, "#32770".into());
    kernel.window_rects.insert(hwnd, rect);
    kernel.window_styles.insert(hwnd, (0x90000000, 0));
    kernel.window_parents.insert(hwnd, owner);
    kernel.window_threads.insert(hwnd, kernel.current_thread);
    kernel.window_visibility.insert(hwnd, true);
}

// The file picker and control panel consume keyboard input locally.
// Native dialogs additionally translate clicks and service shell bars.
pub(super) fn next_modal_input(ctx: &mut CallCtx<'_>) -> Option<InputEvent> {
    while let Some(event) = take_pending_input(ctx) {
        update_key_state(ctx, event);
        if !crate::shell_keyboard::input(ctx, event) {
            return Some(event);
        }
    }
    None
}

pub(super) fn finish_modal_window(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    previous_active: u32,
    previous_focus: u32,
    frame: GuestCallFrame,
) -> Result<(), KernelError> {
    discard_window_metadata(ctx, &hwnd)?;
    ctx.kernel.active_window = previous_active;
    ctx.kernel.controls.focus = previous_focus;
    frame.restore(ctx.cpu)?;
    queue_visible_window_paints(ctx.kernel, previous_active);
    repaint_controls(ctx);
    ctx.kernel.framebuffer.mark_dirty();
    Ok(())
}
/// A nested call on the same thread must not consume the suspended dialog.
pub(super) fn owns_modal_frame(
    ctx: &mut CallCtx<'_>,
    thread: usize,
    thunk: u32,
    sp: u32,
) -> Result<bool, KernelError> {
    Ok(thread == ctx.kernel.current_thread
        && thunk == ctx.thunk.thunk_va
        && sp == ctx.cpu.read_reg(ArmReg::Sp)?)
}

/// A worker can hand off the CPU. Otherwise resume this exact API thunk.
pub(super) fn retry_modal_call(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = wait_display_until(
        ctx,
        std::time::Instant::now() + std::time::Duration::from_millis(1),
    )? {
        return Ok(outcome);
    }
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

// Outside the 16-bit command ID range. Kept until DefDlgProc handles the return.
const DISPATCHED_CLOSE: u32 = 0x1_0000;

/// `DialogBoxIndirectParamW(hInstance, lpTemplate, hWndParent, lpDialogFunc, dwInitParam)`
/// and `DialogBoxParamW`, which reaches us with the template already
/// resolved to a pointer.
///
/// A *modal* dialog. Like `MessageBoxW` this call blocks: on a device it
/// runs its own message pump and returns only when the `DialogProc`
/// calls `EndDialog`, whose `nResult` is the return value. So the guest
/// is parked in its own API thunk while the host presents frames and the
/// dialog's controls take the stylus — see [`message_box_w`] for the
/// same technique spelled out.
///
/// This used to return `1` immediately without drawing anything, which
/// reads as "the user cancelled instantly". Solitaire's Options dialog
/// is one of these, and it is the only way to switch its Time and Score
/// readouts on: the app hides those statics with `ShowWindow(SW_HIDE)`
/// and shows them again when the dialog's checkboxes say so.
pub(super) fn dialog_box_indirect_param_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = tab_control::resume(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = begin_modal_dialog(ctx)? {
        return Ok(outcome);
    }

    // `WM_INITDIALOG` first, exactly once: the app fills its checkboxes
    // in from its preferences there, so the dialog is wrong until it has
    // run.
    let pending_init = matches!(ctx.kernel.modal_dialog.as_ref(), Some(d) if !d.initialised);
    if pending_init {
        return initialize_modal_dialog(ctx);
    }

    // A modal message loop must service synchronous sends from other threads.
    if let Some(outcome) = send_timeout::service(ctx)? {
        return Ok(outcome);
    }

    // EndDialog supplied a result or DestroyWindow retired the modal HWND.
    if let Some(result) = ctx.kernel.modal_dialog.as_ref().and_then(|d| d.result) {
        log::debug!("DialogBoxIndirectParamW answered with {result}");
        return finish_modal_dialog(ctx, result);
    }

    // `DefDlgProc` behaviour: an `IDOK` / `IDCANCEL` the DialogProc did
    // not act on ends the dialog with that id. Solitaire's Options
    // applies each setting as it is toggled and returns FALSE from
    // `WM_COMMAND(IDOK)` — on a device the default handler is what
    // actually closes it, so without this the dialog stays up forever.
    if let Some(id) = ctx
        .kernel
        .modal_dialog
        .as_mut()
        .and_then(|d| d.dispatched.take())
    {
        if ctx.cpu.read_reg(ArmReg::R0)? == 0 {
            use pocket_kernel::msgbox::id::{CANCEL, OK};
            if id == DISPATCHED_CLOSE {
                let hwnd = ctx.kernel.modal_dialog.as_ref().unwrap().hwnd;
                ctx.kernel
                    .posted_messages
                    .push_front((hwnd, WM_COMMAND, CANCEL, 0));
            } else if matches!(id, OK | CANCEL) {
                log::debug!("DialogBoxIndirectParamW: DefDlgProc ends the dialog with {id}");
                return finish_modal_dialog(ctx, id);
            }
        }
    }

    // A modal launcher can open a movie without returning to GetMessage.
    // Keep decoding while its private message pump owns the UI thread.
    crate::directshow::service(ctx)?;

    // Feed the dialog's controls every queued input event. It is modal,
    // so nothing here may reach the application underneath.
    let modal_hwnd = ctx
        .kernel
        .modal_dialog
        .as_ref()
        .map(|d| d.hwnd)
        .unwrap_or(FAKE_MODAL_HWND);
    if let Some(outcome) = pump_modal_input(ctx, modal_hwnd)? {
        return Ok(outcome);
    }
    if let Some(outcome) = dispatch_modal_messages(ctx, modal_hwnd)? {
        return Ok(outcome);
    }

    // A modal loop blocks its caller, not the other guest threads. In
    // particular a progress dialog may run on a worker while its creator
    // performs the operation it reports (Quake 3's memory partitioning).
    // Keep this exact thunk/register continuation when handing off the CPU;
    // returning from DialogBox here would prematurely dismiss the dialog.
    retry_modal_call(ctx)
}

fn begin_modal_dialog(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    // First pass: materialise the template and register the DialogProc.
    let nested = ctx.kernel.modal_dialog.as_ref().is_some_and(|d| {
        d.thread == ctx.kernel.current_thread
            && ctx.cpu.read_reg(ArmReg::Sp).is_ok_and(|sp| sp < d.frame.sp)
    });
    if ctx.kernel.modal_dialog.is_none() || nested {
        let lp_template = ctx.arg_u32(1)?;
        let dialog_proc = ctx.arg_u32(3)?;
        if dialog_proc == 0 {
            // Nothing to pump: behave as the old stub did rather than
            // park forever on a dialog that can never call `EndDialog`.
            return Ok(Some(DispatchOutcome::ReturnedR0(1)));
        }
        let previous_active = ctx.kernel.active_window;
        let previous_focus = ctx.kernel.controls.focus;
        // Each nested dialog owns its panel, children and procedure. Reusing
        // the outer handle overwrites both its controls and its continuation.
        let hwnd = if nested {
            let owner = ctx.arg_u32(2)?;
            let Some(hwnd) = (0xDEAD_1000..0xDEAD_2000).find(|h| {
                *h != owner
                    && !ctx.kernel.window_classes.contains_key(h)
                    && !ctx.kernel.window_rects.contains_key(h)
                    && !ctx.kernel.window_parents.values().any(|p| p == h)
                    && ctx.kernel.controls.get(*h).is_none()
                    && ctx.kernel.controls.panel(*h).is_none()
            }) else {
                return Ok(Some(DispatchOutcome::ReturnedR0(u32::MAX)));
            };
            hwnd
        } else {
            FAKE_MODAL_HWND
        };
        build_dialog_from_template_for(ctx, lp_template, hwnd, true)?;
        // A template we could not parse leaves no panel behind; without
        // controls the dialog can never be answered.
        if ctx.kernel.controls.panel(hwnd).is_none() {
            log::debug!("DialogBoxIndirectParamW: no panel materialised, reporting cancelled");
            return Ok(Some(DispatchOutcome::ReturnedR0(1)));
        }
        let frame = capture_callback_frame(ctx)?;
        ctx.kernel.window_parents.insert(hwnd, frame.args[2]);
        ctx.kernel.window_classes.insert(hwnd, "#32770".into());
        let mut windows = ctx.kernel.controls.children_of(hwnd);
        windows.push(hwnd);
        for hwnd in windows {
            ctx.kernel
                .window_threads
                .insert(hwnd, ctx.kernel.current_thread);
        }
        ctx.kernel.active_window = hwnd;
        let parent = ctx.kernel.modal_dialog.take().map(Box::new);
        ctx.kernel.modal_dialog = Some(ModalDialog {
            parent,
            thread: ctx.kernel.current_thread,
            previous_active,
            previous_focus,
            frame,
            hwnd,
            proc: dialog_proc,
            result: None,
            initialised: false,
            dispatched: None,
            spins: 0,
        });
        // Route `SendMessageW` / `DispatchMessageW` for this handle at
        // the DialogProc rather than the frame window's WndProc.
        ctx.kernel.window_procs.insert(hwnd, dialog_proc);
        ctx.kernel.publish_broadcast_window(hwnd);
        ctx.kernel.framebuffer.mark_dirty();
        log::debug!("DialogBoxIndirectParamW: modal dialog up, proc=0x{dialog_proc:08x}");
    }
    Ok(None)
}

fn initialize_modal_dialog(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (hwnd, proc) = {
        let d = ctx.kernel.modal_dialog.as_mut().expect("checked above");
        d.initialised = true;
        (d.hwnd, d.proc)
    };
    // This API owns its modal pump, so it must deliver the initial
    // paint after initialization rather than waiting for GetMessage.
    if ctx.kernel.posted_messages.len() < 256 {
        ctx.kernel.posted_messages.push_back((hwnd, WM_PAINT, 0, 0));
    }
    let init_param = ctx.arg_u32(4).unwrap_or(0);
    // Re-enter this handler when the DialogProc returns, so the pump
    // below picks up from the next pass.

    prepare_window_callback(
        ctx.cpu,
        ctx.thunk.thunk_va,
        [hwnd, WM_INITDIALOG, 0, init_param],
    )?;
    let template = ctx
        .kernel
        .modal_dialog
        .as_ref()
        .expect("initialized dialog")
        .frame
        .args[1];
    if dialog_children::has_custom(ctx, template) {
        return dialog_children::begin(ctx, hwnd, proc, template, init_param);
    }
    log::debug!("DialogBoxIndirectParamW -> WM_INITDIALOG at 0x{proc:08x}");
    Ok(DispatchOutcome::JumpTo(proc))
}

fn pump_modal_input(
    ctx: &mut CallCtx<'_>,
    modal_hwnd: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    crate::shell_keyboard::service(ctx);
    while let Some(ev) = take_pending_input(ctx) {
        update_key_state(ctx, ev);
        if crate::shell_keyboard::input(ctx, ev) {
            translate_native_click(ctx.kernel, ev, None);
            continue;
        }
        // Shell command bars lie outside the dialog's client rectangle.
        // They still belong to its modal tree and must use the same command
        // projection as GetMessage, before ordinary control hit testing.
        let modal_bar = ctx
            .kernel
            .shell_bar_for_input(ev)
            .and_then(|h| ctx.kernel.gdi.shell_menus.bars.get(&h))
            .is_some_and(|bar| focus_belongs_to_window(ctx.kernel, bar.owner, modal_hwnd));
        if modal_bar {
            if let Some(message) = crate::aygshell::menu_input(ctx, ev) {
                translate_native_click(ctx.kernel, ev, None);
                if let Some(message) = message {
                    ctx.kernel.posted_messages.push_back(message);
                }
                continue;
            }
        }
        if let InputEvent::Text { character } = ev {
            if crate::shell_keyboard::accepts_text(ctx) {
                let target = ctx.kernel.controls.focus;
                if focus_belongs_to_window(ctx.kernel, target, modal_hwnd)
                    && ctx.kernel.posted_messages.len() < 256
                {
                    ctx.kernel
                        .posted_messages
                        .push_back((target, 0x102, character as u32, 1));
                }
            }
            continue;
        }

        // Native custom children are not HLE controls. Use the same recipient,
        // capture and client-coordinate rules as GetMessage, then dispatch via
        // this modal tree's existing callback path. RichEdit's Symbol grid
        // otherwise paints normally but never receives its mouse/key messages.
        let addressed = modal_native_input(ctx.kernel, modal_hwnd, ev);
        if let Some(message) = translate_native_click(ctx.kernel, ev, addressed) {
            if ctx.kernel.posted_messages.len() < 256 {
                ctx.kernel.posted_messages.push_back(message);
            }
            continue;
        }

        // A modal tree may contain modeless child dialogs (property pages).
        // Their controls keep their own parent/procedure; the outer pump only
        // restricts input to descendants, rather than flattening the tree.
        let candidate = match ev {
            InputEvent::PointerDown { x, y } => ctx
                .kernel
                .controls
                .hit_test(i32::from(x), i32::from(y))
                .and_then(|h| ctx.kernel.controls.get(h).map(|c| c.parent)),
            InputEvent::PointerUp { .. } => ctx.kernel.controls.captured_control_parent(),
            InputEvent::KeyDown { .. } => ctx
                .kernel
                .controls
                .get(ctx.kernel.controls.focus)
                .map(|c| c.parent),
            _ => None,
        };
        let input_parent = candidate
            .filter(|h| focus_belongs_to_window(ctx.kernel, *h, modal_hwnd))
            .unwrap_or(modal_hwnd);
        let previous_focus = ctx.kernel.controls.focus;
        let action = match ev {
            InputEvent::PointerDown { x, y } => ctx.kernel.controls.pointer_down_in_with_fonts(
                input_parent,
                x as i32,
                y as i32,
                &ctx.kernel.gdi,
            ),
            InputEvent::PointerUp { x, y } => {
                ctx.kernel
                    .controls
                    .pointer_up_in(input_parent, x as i32, y as i32)
            }
            InputEvent::KeyDown { vk } => ctx.kernel.controls.key_down_in(input_parent, vk),
            _ => None,
        };
        notify_control_focus_change(ctx.kernel, previous_focus);
        log::trace!("modal dialog input {ev:?} -> {action:?}");
        repaint_controls(ctx);
        ctx.kernel.framebuffer.mark_dirty();
        // A click on one of the dialog's buttons is a `WM_COMMAND` for
        // its own DialogProc — which is where `EndDialog` gets called.
        if let Some(action @ ControlAction::Notify { .. }) = action {
            if let Some(Some(msg)) = control_action_message(ctx, action) {
                ctx.kernel.posted_messages.push_back(msg);
            }
        }
        if let Some(ControlAction::Clicked { parent, id, hwnd }) = action {
            let wparam = (id & 0xFFFF) | (BN_CLICKED << 16);
            let proc = ctx.kernel.window_procs.get(&parent).copied().unwrap_or(0);
            if proc != 0 {
                // The caption's OK box is chrome, not a child window:
                // the shell reports it with a null `lParam`, the same as
                // a menu command, and only a control passes its handle.
                let from_caption = hwnd == parent;
                let lparam = if from_caption { 0 } else { hwnd };
                log::debug!("modal dialog control id={id} clicked -> WM_COMMAND to DialogProc");
                if let Some(d) = ctx
                    .kernel
                    .modal_dialog
                    .as_mut()
                    .filter(|d| d.hwnd == parent)
                {
                    d.dispatched = Some(id);
                }
                prepare_window_callback(
                    ctx.cpu,
                    ctx.thunk.thunk_va,
                    [parent, WM_COMMAND, wparam, lparam],
                )?;
                return Ok(Some(DispatchOutcome::JumpTo(proc)));
            }
        }
    }
    Ok(None)
}

fn dispatch_modal_messages(
    ctx: &mut CallCtx<'_>,
    modal_hwnd: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    // Dispatch only this modal tree's posted traffic. Its native WM_PAINT
    // draws custom confirmation text, and child procedures draw icon buttons.
    // Leave the underlying application's queue intact until the modal ends.
    if let Some(index) = ctx
        .kernel
        .posted_messages
        .iter()
        .position(|m| focus_belongs_to_window(ctx.kernel, m.0, modal_hwnd))
    {
        let (hwnd, message, wp, lp) = take_posted_message_at(ctx.kernel, index).unwrap();
        if hwnd == modal_hwnd {
            if let Some(dialog) = ctx.kernel.modal_dialog.as_mut() {
                dialog.dispatched = match message {
                    WM_COMMAND if lp == 0 => Some(wp & 0xffff),
                    0x0010 => Some(DISPATCHED_CLOSE),
                    _ => None,
                };
            }
        }
        if let Some(outcome) = dispatch_control_message(ctx, hwnd, message, wp, lp, true)? {
            return Ok(Some(outcome));
        }
        let proc = ctx
            .kernel
            .window_procs
            .get(&hwnd)
            .copied()
            .or_else(|| builtin_window_proc(ctx.kernel, hwnd))
            .unwrap_or(0);
        if proc != 0 {
            prepare_window_callback(ctx.cpu, ctx.thunk.thunk_va, [hwnd, message, wp, lp])?;
            return Ok(Some(DispatchOutcome::JumpTo(proc)));
        }
    }

    if let Some((hwnd, message, id, callback)) =
        timer_message_in_scope_if_due(ctx, true, Some(modal_hwnd))
    {
        let proc = if callback != 0 {
            callback
        } else {
            ctx.kernel.window_procs.get(&hwnd).copied().unwrap_or(0)
        };
        if proc != 0 {
            ctx.cpu.write_reg(ArmReg::R0, hwnd)?;
            ctx.cpu.write_reg(ArmReg::R1, message)?;
            ctx.cpu.write_reg(ArmReg::R2, id)?;
            ctx.cpu.write_reg(
                ArmReg::R3,
                if callback != 0 {
                    monotonic_ms() as u32
                } else {
                    0
                },
            )?;
            ctx.cpu.write_reg(ArmReg::Lr, ctx.thunk.thunk_va)?;
            return Ok(Some(DispatchOutcome::JumpTo(proc)));
        }
    }
    Ok(None)
}

pub(super) fn finish_modal_dialog(
    ctx: &mut CallCtx<'_>,
    result: u32,
) -> Result<DispatchOutcome, KernelError> {
    let frame = ctx.kernel.modal_dialog.as_ref().map(|d| d.frame);
    close_modal_dialog(ctx)?;
    if let Some(frame) = frame {
        ctx.kernel.wait_deadlines.remove(&(
            ctx.kernel.current_thread,
            ctx.thunk.thunk_va,
            frame.sp,
        ));
        frame.restore(ctx.cpu)?;
    }
    Ok(DispatchOutcome::ReturnedR0(result))
}

/// Drop a finished modal dialog: its controls, its panel, its proc
/// registration, and the repaint that reveals what it was covering.
fn close_modal_dialog(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    let dialog = match ctx.kernel.modal_dialog.take() {
        Some(d) => d,
        None => return Ok(()),
    };
    // No posted paint may outlive its native button's user-data object.
    let mut windows = ctx.kernel.controls.children_of(dialog.hwnd);
    // Shell bars are owned popup windows, not entries in Controls. Retire
    // their USER/menu/bitmap owners through the ordinary teardown as well.
    windows.extend(
        ctx.kernel
            .gdi
            .shell_menus
            .bars
            .iter()
            .filter_map(|(&hwnd, bar)| (bar.owner == dialog.hwnd).then_some(hwnd)),
    );
    windows.sort_unstable();
    windows.dedup();
    // DestroyWindow may already have retired the entire tree.
    if ctx.kernel.window_classes.contains_key(&dialog.hwnd) {
        windows.push(dialog.hwnd);
    }
    for hwnd in windows {
        discard_window_metadata(ctx, &hwnd)?;
    }
    ctx.kernel.modal_dialog = dialog.parent.map(|parent| *parent);
    ctx.kernel.active_window = dialog.previous_active;
    ctx.kernel.controls.focus = dialog.previous_focus;
    repaint_controls(ctx);
    ctx.kernel.framebuffer.mark_dirty();
    Ok(())
}

/// `EndDialog(hDlg, nResult)`
///
/// Closes the modal dialog a parked [`dialog_box_indirect_param_w`] is
/// pumping, and hands it `nResult` to return. This was a
/// `register_constant` — a dispatcher-bypassing thunk that could never
/// have any effect — which is why a modal dialog had no way to close.
pub(super) fn end_dialog(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let result = ctx.arg_u32(1)?;
    log::debug!("EndDialog(hwnd=0x{hwnd:08x}, result={result})");
    // EndDialog names a dialog; never dismiss the innermost one merely
    // because a caller supplies another window's handle.
    let mut dialog = ctx.kernel.modal_dialog.as_mut();
    while let Some(current) = dialog {
        if current.hwnd == hwnd {
            current.result = Some(result);
            return Ok(DispatchOutcome::ReturnedR0(1));
        }
        dialog = current.parent.as_deref_mut();
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// How many times `MessageBoxW` may re-dispatch before it gives up and
/// answers itself.
///
/// A modal box on a device waits forever, and so would this one — which
/// is right in front of a user and wrong in a headless run, where there
/// is nobody to tap Yes and the emulator would spin until it was killed.
/// The cap keeps `--max-frames` runs and the test suite finite; at the
/// frontends' frame rate it is several seconds of real waiting, far
/// longer than a person needs to see the box and answer it.
pub(super) const MESSAGE_BOX_MAX_SPINS: u32 = 100_000;

/// `MessageBoxW` — a real, modal message box.
///
/// This is a *blocking* API: on a device it does not return until the
/// user has answered, and the answer is its return value. The guest is
/// therefore parked inside its own API thunk — the same trick
/// [`park_worker_and_reevaluate`] uses — so each pass through here either
/// finds the box still unanswered and re-dispatches, or takes the
/// answer down and returns it. Meanwhile the host keeps presenting
/// frames, and [`KernelState::composite_controls`] draws the box on top
/// of them, so the user actually sees what they are answering.
///
/// The returned id matters: Solitaire's Exit button only calls
/// `PostQuitMessage` when it gets `IDYES` back, so the old stub's
/// blanket `IDOK` meant Exit did nothing at all.
pub(crate) fn message_box_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // First pass: build the box from the arguments and show it.
    if ctx.kernel.modal.is_none() {
        let text_p = ctx.arg_u32(1)?;
        let caption_p = ctx.arg_u32(2)?;
        let u_type = ctx.arg_u32(3)?;
        let text = String::from_utf16_lossy(&read_wstr(ctx, text_p, 1024)?);
        let caption = if caption_p == 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&read_wstr(ctx, caption_p, 260)?)
        };
        start_message_box(ctx, &text, &caption, u_type);
    }
    poll_message_box(ctx)
}

pub(crate) fn start_message_box(ctx: &mut CallCtx<'_>, text: &str, caption: &str, style: u32) {
    let (sw, sh) = (
        ctx.kernel.framebuffer.width as i32,
        ctx.kernel.framebuffer.height as i32,
    );
    log::debug!("MessageBoxW(text={text:?}, caption={caption:?}, type=0x{style:08x})");
    if style & 0xf0 != 0 {
        if let Some(event) =
            pocket_kernel::system_sound::SystemEvent::from_message_beep(style & 0xf0)
        {
            system_sound::play_event(ctx.kernel, event);
        }
    }
    let mut modal = MessageBox::new(text, caption, style, sw, sh);
    modal.interaction.owner = (ctx.kernel.current_thread, ctx.thunk.thunk_va);
    modal.set_movable(ctx.kernel.window_aux.classic.enabled);
    ctx.kernel.modal = Some(modal);
    ctx.kernel.message_box_spins = 0;
    ctx.kernel.framebuffer.mark_dirty();
}

pub(crate) fn poll_message_box(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx
        .kernel
        .modal
        .as_ref()
        .is_some_and(|m| m.interaction.owner != (ctx.kernel.current_thread, ctx.thunk.thunk_va))
    {
        // Another thread's box must finish before this call can show its own.
        return Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va));
    }
    // Feed the box every input event the host has queued. These must not
    // reach the application: it is modal, and on a device its window
    // owns the stylus until it closes.
    while let Some(ev) = take_pending_input(ctx) {
        update_key_state(ctx, ev);
        let Some(modal) = ctx.kernel.modal.as_mut() else {
            break;
        };
        match ev {
            InputEvent::PointerDown { x, y } => modal.pointer_down(x as i32, y as i32),
            InputEvent::PointerUp { x, y } => modal.pointer_up(x as i32, y as i32),
            InputEvent::PointerMove { x, y } => {
                modal.pointer_move(x as i32, y as i32);
            }
            InputEvent::KeyDown { vk } => modal.key_down(vk),
            _ => {}
        }
        ctx.kernel.framebuffer.mark_dirty();
        if modal.result.is_some() {
            break;
        }
    }

    // Answered — take the box down and hand the id back.
    if let Some(result) = ctx.kernel.modal.as_ref().and_then(|m| m.result) {
        log::debug!("MessageBoxW answered with {result}");
        ctx.kernel.modal = None;
        // The box was covering guest pixels; the frame after this one has
        // to be drawn without it.
        repaint_controls(ctx);
        ctx.kernel.framebuffer.mark_dirty();
        return Ok(DispatchOutcome::ReturnedR0(result));
    }

    // Still waiting. Give up rather than hang a headless run forever.
    ctx.kernel.message_box_spins = ctx.kernel.message_box_spins.saturating_add(1);
    if ctx.kernel.message_box_spins >= MESSAGE_BOX_MAX_SPINS {
        let fallback = ctx
            .kernel
            .modal
            .as_ref()
            .map(|m| m.default_result())
            .unwrap_or(1);
        log::debug!(
            "MessageBoxW unanswered after {MESSAGE_BOX_MAX_SPINS} spins, taking {fallback}"
        );
        ctx.kernel.modal = None;
        repaint_controls(ctx);
        ctx.kernel.framebuffer.mark_dirty();
        return Ok(DispatchOutcome::ReturnedR0(fallback));
    }

    // Re-enter our own thunk: the call blocks, exactly as it does on the
    // device, and the run loop gets to present a frame in between.
    std::thread::sleep(std::time::Duration::from_millis(1));
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

/// `BOOL SHGetSpecialFolderPath(HWND, LPTSTR path, int csidl, BOOL create)`
///
/// The `csidl` actually matters: Sonic Unleashed asks for
/// `CSIDL_PROGRAM_FILES` (0x26) and then appends
/// `\Gameloft\<title>\data.bar`, so answering `\My Documents` for
/// every folder id sent it looking for its archive in the wrong place
/// and it threw before drawing anything. Return the documented Windows
/// Mobile location for each id instead.
pub(super) fn sh_get_special_folder_path(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let path = ctx.arg_u32(1)?;
    let csidl = ctx.arg_u32(2)? & 0xff;
    let create = ctx.arg_u32(3)? != 0;
    if path == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (name, fallback) = match csidl {
        0x00 | 0x10 => ("Desktop", "\\Windows\\Desktop"),
        0x02 => ("Programs", "\\Windows\\Start Menu\\Programs"),
        0x06 => ("Favorites", "\\Windows\\Favorites"),
        0x07 => ("StartUp", "\\Windows\\StartUp"),
        0x08 => ("Recent", "\\Windows\\Recent"),
        0x0b => ("Start Menu", "\\Windows\\Start Menu"),
        0x14 => ("Fonts", "\\Windows\\Fonts"),
        0x1a | 0x1c => ("Application Data", "\\Application Data"),
        0x24 | 0x25 => ("Windows", "\\Windows"),
        0x26 => ("Program Files", "\\Program Files"),
        0x27 => ("My Pictures", "\\My Documents\\My Pictures"),
        0x28 => ("Profile", "\\My Documents"),
        _ => ("My Documents", "\\My Documents"),
    };
    let folder = if csidl == 0x02 && ctx.kernel.is_ce2_or_3_image() {
        ctx.kernel.legacy_programs_path()
    } else {
        ctx.kernel
            .shell_folder_override(name)
            .unwrap_or_else(|| fallback.into())
    };
    if folder.encode_utf16().count() >= 260 {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !folder.starts_with('\\')
        || folder.contains('\0')
        || folder.contains(':')
        || folder
            .split(['\\', '/'])
            .any(|part| matches!(part, "." | ".."))
        || !crate::guest_memory::access(
            ctx,
            path,
            ((folder.encode_utf16().count() + 1) * 2) as u32,
            Prot::WRITE,
        )?
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if create {
        let mut directory = String::new();
        for component in folder.split(['\\', '/']).filter(|part| !part.is_empty()) {
            directory.push('\\');
            directory.push_str(component);
            match ctx.kernel.vfs.attributes(&directory) {
                Ok(attributes) if attributes & 0x10 != 0 => (),
                Ok(_) => {
                    set_thread_error(ctx, 267);
                    return Ok(DispatchOutcome::ReturnedR0(0));
                }
                Err(_) => {
                    if let Err(error) = ctx.kernel.vfs.create_directory(&directory) {
                        set_thread_error(ctx, error);
                        return Ok(DispatchOutcome::ReturnedR0(0));
                    }
                }
            }
        }
    }
    write_wide_str(ctx.cpu, path, 260, &folder)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn strip_mnemonics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
        } else if let Some('&') = chars.clone().next() {
            chars.next();
            out.push('&');
        }
    }
    out
}

/// Read and parse a classic dialog template using the shared bounded reader.
pub(crate) fn read_dialog_template(
    ctx: &mut CallCtx<'_>,
    lp_template: u32,
) -> Option<crate::dlgtemplate::DialogTemplate> {
    /// How much of the blob to read. A template is variable-length and
    /// nothing tells us where it ends, so take a window comfortably
    /// larger than any real dialog and let the parser stop at `cdit`.
    const TEMPLATE_WINDOW: u32 = 4096;

    if lp_template == 0 {
        return None;
    }
    // Templates live in the resource section, which may end before the
    // full window — back off until a read succeeds.
    let mut bytes = None;
    for len in [TEMPLATE_WINDOW, 1024, 256, 64] {
        if let Ok(b) = ctx.cpu.read_mem(lp_template, len) {
            bytes = Some(b);
            break;
        }
    }
    let Some(bytes) = bytes else {
        log::debug!("CreateDialogIndirectParamW: template at 0x{lp_template:08x} unreadable");
        return None;
    };
    let Some(tmpl) = crate::dlgtemplate::parse(&bytes) else {
        log::debug!("CreateDialogIndirectParamW: template at 0x{lp_template:08x} did not parse");
        return None;
    };

    Some(tmpl)
}

/// Create the panel and controls a `DLGTEMPLATE` describes.
///
/// On a device `USER` walks the template and creates every child before
/// `WM_INITDIALOG` is delivered, so the `DialogProc` can already reach
/// them with `GetDlgItem` — which is exactly what Solitaire does, calling
/// `GetDlgItem` ten times and `SetDlgItemTextW` four times for its Time
/// and Score readouts. Ignoring the template left the dialog an empty
/// rectangle and those calls addressing nothing.

/// Materialise a `DLGTEMPLATE` as a panel owned by `owner_hwnd`.
///
/// `modal` marks a `DialogBox*` dialog rather than a `CreateDialog*`
/// one, which changes three things. It is centred on screen: a modal
/// dialog is authored against the screen it was designed for, and unlike
/// Solitaire's docked button strip it has no code of its own to
/// reposition itself afterwards. It is shown whether or not the template
/// says `WS_VISIBLE`. And it gets the Windows CE caption bar, with the
/// OK box that is the only way to dismiss a dialog on that shell.
pub(crate) fn dialog_units(
    ctx: &mut CallCtx<'_>,
    tmpl: &crate::dlgtemplate::DialogTemplate,
) -> (Option<u32>, crate::dlgtemplate::Dlu) {
    let dialog_font = tmpl.font.as_ref().map(|(points, name)| {
        let mut raw = [0u8; 92];
        // WinCE reports 96 logical DPI. A dialog point size specifies EM height.
        let height = -((i32::from(*points).clamp(1, 192) * 96 + 36) / 72);
        raw[..4].copy_from_slice(&height.to_le_bytes());
        raw[16..20].copy_from_slice(&i32::from(tmpl.font_weight).to_le_bytes());
        raw[20] = u8::from(tmpl.font_italic);
        for (i, u) in name.encode_utf16().take(31).enumerate() {
            raw[28 + i * 2..30 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        let font = pocket_kernel::gdi::Font::from_logfont(raw);
        ctx.kernel.gdi.create_dialog_font(font)
    });
    let dlu = dialog_font
        .and_then(|handle| pocket_kernel::text::selected(&ctx.kernel.gdi, handle))
        .map_or_else(crate::dlgtemplate::Dlu::default, |font| {
            let alphabet: Vec<_> = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
                .encode_utf16()
                .collect();
            let line = pocket_kernel::text::layout(Some(&font), &alphabet);
            crate::dlgtemplate::Dlu {
                base_x: ((line.width / 26 + 1) / 2).max(1),
                base_y: line.height.max(1),
            }
        });
    (dialog_font, dlu)
}

pub(crate) fn fitted_dialog_units(
    ctx: &mut CallCtx<'_>,
    tmpl: &crate::dlgtemplate::DialogTemplate,
    hwnd: u32,
    modal: bool,
) -> (Option<u32>, crate::dlgtemplate::Dlu) {
    use pocket_kernel::controls::DialogPanel;
    let (font, units) = dialog_units(ctx, tmpl);
    if !modal && tmpl.style & 0x4000_0000 != 0 {
        return (font, units);
    }
    let (width, height) = screen_dims(ctx);
    let reserved_top = dialog_work_area_top(ctx.kernel, hwnd).unwrap_or(0);
    let caption_height =
        i32::from(tmpl.style & 0x00c0_0000 == 0x00c0_0000) * DialogPanel::CAPTION_H;
    let border = 2 * i32::from(tmpl.style & WS_BORDER != 0);
    let fitted = units.fit(
        tmpl.cx.into(),
        tmpl.cy.into(),
        width as i32 - border,
        height as i32 - border - caption_height - reserved_top,
    );
    if fitted.base_x == units.base_x && fitted.base_y == units.base_y {
        return (font, units);
    }
    let original = font.and_then(|id| pocket_kernel::text::selected(&ctx.kernel.gdi, id));
    let mut font = original.unwrap_or_else(|| pocket_kernel::gdi::Font::new(-units.base_y));
    let height = font.height.signum()
        * (font.height.abs() * fitted.base_x / units.base_x)
            .min(font.height.abs() * fitted.base_y / units.base_y)
            .max(1);
    font.height = height;
    font.logfont[..4].copy_from_slice(&height.to_le_bytes());
    (Some(ctx.kernel.gdi.create_dialog_font(font)), fitted)
}

pub(super) fn build_dialog_from_template_for(
    ctx: &mut CallCtx<'_>,
    lp_template: u32,
    owner_hwnd: u32,
    modal: bool,
) -> Result<(), KernelError> {
    use crate::dlgtemplate::{class_ordinal, ItemClass};
    use pocket_kernel::controls::{ControlClass, DialogPanel};

    let Some(tmpl) = read_dialog_template(ctx, lp_template) else {
        return Ok(());
    };

    ctx.kernel
        .window_styles
        .insert(owner_hwnd, (tmpl.style, tmpl.ex_style));
    ctx.kernel.window_visibility.insert(owner_hwnd, modal);
    let (dialog_font, dlu) = fitted_dialog_units(ctx, &tmpl, owner_hwnd, modal);
    ctx.kernel
        .window_aux
        .dialog_units
        .insert(owner_hwnd, [dlu.base_x, dlu.base_y]);
    let (px, py, pw, ph) = dlu.to_px(tmpl.x as i32, tmpl.y as i32, tmpl.cx as i32, tmpl.cy as i32);
    // Custom modal dialogs may deliberately omit the caption and draw
    // their own buttons. Modal ownership does not add window styles.
    // Dialog templates are another standard source of window captions (MFC).
    ctx.kernel
        .window_titles
        .insert(owner_hwnd, tmpl.title.clone());
    log::debug!(
        "Dialog template caption hwnd=0x{owner_hwnd:08x}: {:?}",
        tmpl.title
    );
    let caption = (tmpl.style & 0x00c0_0000 == 0x00c0_0000).then(|| tmpl.title.clone());
    let caption_h = i32::from(caption.is_some()) * DialogPanel::CAPTION_H;
    let border = tmpl.style & WS_BORDER != 0;
    let frame = 2 * i32::from(border);
    // The template's cx/cy describe the *client* area; the border and
    // caption sit outside it.
    let (win_w, win_h) = (pw + frame, ph + frame + caption_h);
    // A template is authored against the screen its dialog was designed
    // for. Solitaire's panel is positioned at 267 DLU, past the right
    // edge of a 480 px screen, and the app corrects it immediately by
    // reading the width back with `GetWindowRect` and `SetWindowPos`ing
    // the panel against the edge. Clamp so the panel is on screen even
    // if an app never does that.
    let (screen_w, screen_h) = screen_dims(ctx);
    let top = dialog_work_area_top(ctx.kernel, owner_hwnd).unwrap_or(0);
    let (x, y) = if !modal && ctx.kernel.window_aux.classic.enabled && tmpl.style & 0x4000_0000 != 0
    {
        (px, py)
    } else if modal || tmpl.style & 0x0800 != 0 {
        (
            ((screen_w as i32 - win_w) / 2).max(0),
            ((screen_h as i32 - win_h) / 2).max(top),
        )
    } else {
        (
            px.min(screen_w as i32 - win_w).max(0),
            py.min(screen_h as i32 - win_h).max(top),
        )
    };

    // Clear a previous incarnation first: this also drops the old panel,
    // so it has to happen before the new one is registered.
    let retired = ctx.kernel.controls.children_of(owner_hwnd);
    retire_window_system_owners(ctx, &retired)?;
    ctx.kernel.controls.destroy_children_of(owner_hwnd);
    let mut panel = DialogPanel {
        hwnd: owner_hwnd,
        x,
        y,
        w: win_w,
        h: win_h,
        // `DialogBox*` shows its dialog whether or not the template says
        // `WS_VISIBLE`; only a `CreateDialog*` panel starts hidden.
        // A modeless dialog is shown after WM_INITDIALOG returns. Its
        // procedure can still explicitly ShowWindow during initialization.
        visible: modal,
        border,
        caption,
        ok_pressed: false,
        caption_height: None,
        caption_command: Some(1),
        caption_help: false,
    };
    panel.set_caption_styles(tmpl.style, tmpl.ex_style);
    ctx.kernel.controls.add_panel(panel);

    if modal {
        ctx.kernel
            .window_rects
            .insert(owner_hwnd, (x, y, win_w, win_h));
    }
    let instance = ctx.arg_u32(0).unwrap_or(FAKE_MODULE_HANDLE);
    for item in &tmpl.items {
        let class = match &item.class {
            ItemClass::Ordinal(class_ordinal::BUTTON) => ControlClass::Button,
            ItemClass::Ordinal(class_ordinal::EDIT) => ControlClass::Edit,
            ItemClass::Ordinal(class_ordinal::STATIC) => ControlClass::Static,
            ItemClass::Ordinal(class_ordinal::LISTBOX) => ControlClass::ListBox,
            ItemClass::Ordinal(class_ordinal::COMBOBOX) => ControlClass::ComboBox,
            ItemClass::Ordinal(class_ordinal::SCROLLBAR) => ControlClass::ScrollBar,
            ItemClass::Named(name) if ControlClass::from_class_name(name).is_some() => {
                ControlClass::from_class_name(name).unwrap()
            }
            other => {
                // Registered guest classes are created by dialog_children
                // through CreateWindowExW before WM_INITDIALOG.
                log::debug!(
                    "dialog item id={} class {other:?} deferred to custom creation",
                    item.id
                );
                continue;
            }
        };
        let (ix, iy, iw, ih) =
            dlu.to_px(item.x as i32, item.y as i32, item.cx as i32, item.cy as i32);
        let hwnd = ctx.kernel.controls.create(
            owner_hwnd,
            class,
            item.id as u32,
            strip_mnemonics(&item.title),
            item.style,
            ix,
            iy,
            iw,
            ih,
        );
        // USER loads SS_BITMAP resources from the template before WM_INITDIALOG.
        // Discarding the ordinal title left SimCity's bitmap-based menu grey.
        if class == ControlClass::Static && item.style & 0x1f == 0x0e {
            let resource = match &item.title_resource {
                Some(ItemClass::Ordinal(id)) => Some(ResourceKey::Id(u32::from(*id))),
                Some(ItemClass::Named(name)) => Some(ResourceKey::Name(name.clone())),
                None => None,
            };
            if let Some(resource) = resource {
                if let Ok(image) = load_bitmap_resource(ctx, instance, &resource, true) {
                    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
                        child.image = image;
                    }
                    size_static_bitmap(ctx.kernel, hwnd);
                }
            }
        }
        if let Some(font) = dialog_font {
            if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
                child.font = font;
            }
        }
        ctx.kernel.controls.update_choice_fonts(&ctx.kernel.gdi);
        if modal {
            let bounds = ctx
                .kernel
                .controls
                .get(hwnd)
                .map(|c| (c.x, c.y, c.w, c.h))
                .unwrap_or((ix, iy, iw, ih));
            ctx.kernel.window_rects.insert(hwnd, bounds);
            ctx.kernel.window_parents.insert(hwnd, owner_hwnd);
        }
        ctx.kernel
            .window_threads
            .insert(hwnd, ctx.kernel.current_thread);
        updown::initialize(ctx, hwnd);
        log::debug!(
            "dialog item id={} {:?} \"{}\" at ({ix},{iy},{iw},{ih}) -> hwnd=0x{hwnd:08x}",
            item.id,
            class,
            strip_mnemonics(&item.title),
        );
    }
    log::debug!(
        "CreateDialogIndirectParamW: panel at ({x},{y},{win_w},{win_h}) with {} controls",
        tmpl.items.len()
    );
    repaint_controls(ctx);
    Ok(())
}

/// Complete the template's deferred show after the application's initializer.
/// ShowWindow during WM_INITDIALOG updates WS_VISIBLE, so an explicit hide
/// remains hidden and an explicit show remains visible. Destroyed dialogs
/// must not be resurrected by the callback return.
pub(super) fn finish_modeless_dialog_show(ctx: &mut CallCtx<'_>, hwnd: u32) {
    let Some(panel) = ctx.kernel.controls.panel_mut(hwnd) else {
        return;
    };
    let visible = ctx
        .kernel
        .window_styles
        .get(&hwnd)
        .is_some_and(|s| s.0 & WS_VISIBLE != 0);
    panel.visible = visible;
    ctx.kernel.window_visibility.insert(hwnd, visible);
    repaint_controls(ctx);
}

/// `CreateDialogIndirectParamW(hInstance, lpTemplate, hWndParent, lpDialogFunc, dwInitParam)`
///
/// Creates the dialog *and* delivers `WM_INITDIALOG` to `lpDialogFunc`
/// before returning, the way the real API does. The detour must not be
/// mistaken for the return value: a caller like Solitaire stores our
/// result in a global and then gates its whole message pump on it
/// (`if (g_hDlg) IsDialogMessageW(...)`), so handing back the
/// `DialogProc`'s `BOOL` — usually `FALSE` — leaves the pump fetching
/// and discarding every message, taps included, forever.
///
/// So use the same round-trip as [`create_window_ex_w`]: stash the
/// interrupted call, point `LR` at our own thunk so this handler
/// re-fires when the callback returns, then hand back the HWND.
pub(super) fn create_dialog_indirect_param_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    // Must come first: on re-entry R0..R3 hold the callback's result,
    // not our arguments.
    if let Some(frame) = ctx.kernel.dialog_frame {
        // A nested `CreateDialogIndirectParamW` from inside the
        // `DialogProc` runs on a deeper stack; only SP back at its
        // saved value means our callback has actually returned.
        if ctx.cpu.read_reg(ArmReg::Sp)? >= frame.sp {
            let hwnd = ctx.kernel.dialog_frame_hwnd;
            finish_modeless_dialog_show(ctx, hwnd);
            if ctx.cpu.read_reg(ArmReg::R0)? != 0 {
                let focus = ctx.kernel.controls.children_of(hwnd).into_iter().find(|h| {
                    ctx.kernel.controls.get(*h).is_some_and(|c| {
                        c.visible && c.enabled && c.style & 0x10000 != 0 && c.is_focusable()
                    })
                });
                // A new popup with no tab-stop child must not keep the
                // keyboard focus in its owner's still-existing dialog.
                if let Some(focus) = focus {
                    ctx.kernel.controls.focus = focus;
                } else if !focus_belongs_to_window(ctx.kernel, ctx.kernel.controls.focus, hwnd) {
                    ctx.kernel.controls.focus = hwnd;
                }
            }
            if window_is_visible(ctx.kernel, hwnd)
                && ctx
                    .kernel
                    .window_styles
                    .get(&hwnd)
                    .is_some_and(|s| s.0 & 0x4000_0000 == 0)
            {
                ctx.kernel.active_window = hwnd;
            }
            if let Some(panel) = ctx.kernel.controls.panel(hwnd) {
                // queue_window_size accepts the outer window dimensions and
                // removes non-client decoration. Passing the client size here
                // deducted a shell-managed caption twice after WM_INITDIALOG.
                let (w, h) = (panel.w, panel.h);
                queue_window_size(ctx.kernel, hwnd, w, h);
            }
            queue_window_paint(ctx.kernel, hwnd);
            if let Some((parent, parent_hwnd)) = ctx.kernel.dialog_frame_stack.pop() {
                ctx.kernel.dialog_frame = Some(parent);
                ctx.kernel.dialog_frame_hwnd = parent_hwnd;
            } else {
                ctx.kernel.dialog_frame = None;
                ctx.kernel.dialog_frame_hwnd = 0;
            }
            frame.restore_preserving_r0(ctx.cpu)?;
            log::debug!("CreateDialogIndirectParamW -> hwnd=0x{hwnd:08x}");
            return Ok(DispatchOutcome::ReturnedR0(hwnd));
        }
    }
    let dialog_proc = ctx.arg_u32(3)?;
    let init_param = ctx.arg_u32(4).unwrap_or(0);
    let lp_template = ctx.arg_u32(1)?;
    // The owner need not have a registered WNDCLASS entry yet (MFC).
    let parent = ctx.arg_u32(2)?;
    let hwnd = if parent != FAKE_DIALOG_HWND
        && !ctx.kernel.window_classes.contains_key(&FAKE_DIALOG_HWND)
        && !ctx
            .kernel
            .window_parents
            .values()
            .any(|h| *h == FAKE_DIALOG_HWND)
    {
        FAKE_DIALOG_HWND
    } else if let Some(hwnd) = next_top_level_hwnd(
        &ctx.kernel.window_classes,
        &ctx.kernel.window_parents,
        parent,
        ctx.kernel.window_aux.classic.enabled,
    ) {
        hwnd
    } else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    ctx.kernel.window_classes.insert(hwnd, "#32770".to_string());
    ctx.kernel.window_parents.insert(hwnd, parent);
    build_dialog_from_template_for(ctx, lp_template, hwnd, false)?;
    let custom_children = dialog_children::has_custom(ctx, lp_template);
    if dialog_proc == 0 && !custom_children {
        finish_modeless_dialog_show(ctx, hwnd);
        return Ok(DispatchOutcome::ReturnedR0(hwnd));
    }
    // Route later SendMessageW / DispatchMessageW for this handle to the
    // DialogProc rather than the frame window's WndProc.
    let default_proc = ctx
        .kernel
        .dynamic_exports
        .values()
        .find_map(|exports| exports.get("DefDlgProcW").copied())
        .unwrap_or(0);
    ctx.kernel
        .window_threads
        .insert(hwnd, ctx.kernel.current_thread);
    ctx.kernel.window_procs.insert(hwnd, default_proc);
    ctx.kernel.publish_broadcast_window(hwnd);
    ctx.kernel.window_extra.insert((hwnd, 4), dialog_proc);
    let frame = GuestCallFrame::capture(ctx.cpu)?;
    // DialogProc's four arguments all travel in registers, so the guest
    // stack needs no adjustment here.
    prepare_window_callback(
        ctx.cpu,
        ctx.thunk.thunk_va,
        [hwnd, WM_INITDIALOG, 0, init_param],
    )?;
    if let Some(parent) = ctx.kernel.dialog_frame.take() {
        ctx.kernel
            .dialog_frame_stack
            .push((parent, ctx.kernel.dialog_frame_hwnd));
    }
    ctx.kernel.dialog_frame_hwnd = hwnd;
    ctx.kernel.dialog_frame = Some(frame);
    if custom_children {
        return dialog_children::begin(ctx, hwnd, dialog_proc, lp_template, init_param);
    }
    log::debug!("CreateDialogIndirectParamW -> WM_INITDIALOG trampoline at 0x{dialog_proc:08x}");
    Ok(DispatchOutcome::JumpTo(dialog_proc))
}
