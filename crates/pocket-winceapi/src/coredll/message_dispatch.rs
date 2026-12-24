//! WinCE message queues, dispatch, timers in the pump and message-aware waits.

use super::*;

/// A four-argument window procedure returns to the current thunk. The caller
/// owns stack adjustment and must save its continuation before entry.
pub(super) fn prepare_window_callback(
    cpu: &mut dyn pocket_cpu::Cpu,
    thunk: u32,
    args: [u32; 4],
) -> Result<(), KernelError> {
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(args)
    {
        cpu.write_reg(reg, value)?;
    }
    cpu.write_reg(ArmReg::Lr, thunk)?;
    Ok(())
}

/// Both modal and regular pumps must give native controls first refusal.
/// The modal flag selects the correct continuation if guest code runs.
pub(super) fn dispatch_control_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
    modal: bool,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if message == common_controls::CHANGE {
        if let Some(outcome) = common_controls::dispatch(ctx, hwnd, message, wp, lp, modal)? {
            return Ok(Some(outcome));
        }
    }
    if message == updown::CHANGE {
        if let Some(outcome) = updown::dispatch(ctx, hwnd, message, wp, lp, modal)? {
            return Ok(Some(outcome));
        }
    }
    tab_control::dispatch(ctx, hwnd, message, wp, modal)
}

/// `BOOL PostMessageW(HWND hWnd, UINT Msg, WPARAM wParam, LPARAM lParam)`
///
/// Unlike `SendMessageW` this must not run the window procedure
/// inline: the message goes on the queue and comes back out of
/// `GetMessageW` / `PeekMessageW` later. The wave-out driver uses the
/// same queue to report finished buffers, so a real implementation
/// here is what lets `MM_WOM_DONE` reach a game's message loop.
/// HWND_BROADCAST is a destination set, never a dispatchable window handle.
/// Snapshot the top-level recipients at posting time, including hidden/pop-up
/// windows, and let each recipient's owning thread retrieve its own copy.
pub(crate) fn notification_recipients(kernel: &KernelState, hwnd: u32) -> Vec<u32> {
    let mut recipients = if hwnd == 0xffff {
        let mut windows: Vec<u32> = kernel
            .window_procs
            .keys()
            .copied()
            .filter(|&window| kernel.is_broadcast_window(window))
            .collect();
        // Preserve the legacy single-window representation until a real HWND
        // is registered; never fall back when explicit recipients exist.
        if windows.is_empty() && kernel.window_procs.is_empty() && kernel.wnd_proc != 0 {
            windows.push(FAKE_HWND);
        }
        windows
    } else {
        vec![hwnd]
    };
    recipients.sort_unstable();
    recipients
}

pub(crate) fn enqueue_window_message(
    kernel: &mut KernelState,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> bool {
    // PostMessage(NULL, ...) targets the calling thread, not the main GUI
    // queue. CE6 Explorer wakes its property-sheet pump with WM_NULL after
    // Cancel; posting it to the desktop leaves the completed sheet open.
    if hwnd == 0 && kernel.current_thread != 0 {
        let Some(thread) = kernel.threads.get_mut(kernel.current_thread - 1) else {
            return false;
        };
        if thread.finished || thread.messages.len() >= 256 {
            return false;
        }
        thread.messages.push_back((message, wp, lp));
        return true;
    }
    let recipients = notification_recipients(kernel, hwnd);
    if kernel
        .posted_messages
        .len()
        .saturating_add(recipients.len())
        > 256
    {
        return false;
    }
    if hwnd == 0xffff
        && (0xc000..=0xffff).contains(&message)
        && !kernel
            .object_handles
            .post_registered_broadcast(message, wp, lp)
    {
        return false;
    }
    // An explicitly posted WM_PAINT must survive hiding the window. Replace
    // a coalesced generated paint before appending the caller's real message.
    if message == WM_PAINT {
        for &window in &recipients {
            cancel_generated_paint(kernel, window);
        }
    }
    kernel.posted_messages.extend(
        recipients
            .into_iter()
            .map(|window| (window, message, wp, lp)),
    );
    true
}

pub(super) fn post_message_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let message = ctx.arg_u32(1)?;
    let wparam = ctx.arg_u32(2)?;
    let lparam = ctx.arg_u32(3)?;
    if crate::shell::message(ctx, hwnd, message, wparam) {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if !enqueue_window_message(ctx.kernel, hwnd, message, wparam, lparam) {
        set_thread_error(ctx, 1816); // ERROR_NOT_ENOUGH_QUOTA; no partial broadcast.
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn post_thread_message_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let thread_id = ctx.arg_u32(0)?;
    let message = ctx.arg_u32(1)?;
    let wparam = ctx.arg_u32(2)?;
    let lparam = ctx.arg_u32(3)?;
    // A worker's queue is its own. Only messages aimed at the main
    // thread (or at an id we never handed out — a game that posts to
    // thread 0) fall back to the window queue, which is what every
    // title relied on before per-thread queues existed.
    let worker = ctx
        .kernel
        .threads
        .iter_mut()
        .find(|thread| thread.id == thread_id && thread_id != 0 && !thread.finished);
    match worker {
        Some(thread) => {
            // Same bound as `PostMessageW`: a guest that posts faster
            // than it pumps must not grow the queue without limit.
            if thread.messages.len() < 256 {
                thread.messages.push_back((message, wparam, lparam));
            }
            log::debug!("PostThreadMessageW(thread={thread_id}, msg=0x{message:04x}, wp=0x{wparam:08x}, lp=0x{lparam:08x}) -> worker queue");
        }
        None => {
            if ctx.kernel.posted_messages.len() < 256 {
                ctx.kernel
                    .posted_messages
                    .push_back((0, message, wparam, lparam));
            }
            log::debug!("PostThreadMessageW(thread=0x{thread_id:08x}, msg=0x{message:04x}, wp=0x{wparam:08x}, lp=0x{lparam:08x}) -> window queue");
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// AYGSHELL's void SHSendBackToFocusWindow(UINT, WPARAM, LPARAM).
/// Tail-call the normal synchronous SendMessage path, including native child
/// procedures. The guest caller's LR remains the return address.
pub(crate) fn send_back_to_focus_window(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = finish_control_notify(ctx)? {
        return Ok(outcome);
    }
    let message = ctx.arg_u32(0)?;
    let wparam = ctx.arg_u32(1)?;
    let lparam = ctx.arg_u32(2)?;
    let target = input_window(ctx.kernel);
    for (index, value) in [target, message, wparam, lparam].into_iter().enumerate() {
        ctx.cpu.write_arg(index as u8, value)?;
    }
    send_message_w(ctx)
}

/// A wrapper must resume its owned control callback before translating arguments.
pub(super) fn resume_stateful_control(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if let Some(outcome) = common_controls::resume(ctx)? {
        return Ok(Some(outcome));
    }
    if let Some(outcome) = updown::resume(ctx)? {
        return Ok(Some(outcome));
    }
    // Wrappers resume before translating arguments: callback returns leave
    // the parent's registers live, not the original control message.
    use crate::guest_callbacks::{self, Frame, WINCE};
    if Frame::pending(ctx, WINCE)? {
        let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
        let f = Frame::enter(ctx, WINCE, owner)?;
        if f.get(ctx, 1)? == list_sort::FRAME {
            return list_sort::resume(ctx, f).map(Some);
        }
        if f.get(ctx, 1)? == list_edit::FRAME {
            return list_edit::resume(ctx, f).map(Some);
        }
        if f.get(ctx, 1)? == LIST_SELECTION_FRAME {
            return list_selection_notification(ctx, 0, 0, 0).map(Some);
        }
        if f.get(ctx, 1)? == LIST_CONTEXT_FRAME {
            return list_view_context_menu(ctx).map(Some);
        }
        if f.get(ctx, 1)? == LIST_ACTIVATION_FRAME {
            return f.finish(ctx, 0).map(Some);
        }
    }
    Ok(None)
}

pub(crate) fn send_message_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = send_timeout::service(ctx)? {
        return Ok(outcome);
    }
    send_message_local(ctx)
}

/// Deliver a message after servicing the caller's synchronous queue. The queue
/// also uses this entry for built-in recipients without re-entering itself.
pub(super) fn send_message_local(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // A built-in procedure may have yielded to its parent (e.g. custom
    // drawing). Resume it before interpreting the parent's result as an HWND.
    if let Some(outcome) = resume_notify_builtin(ctx)? {
        return Ok(outcome);
    }
    let hwnd = ctx.arg_u32(0)?;
    let message = ctx.arg_u32(1)?;
    let wparam = ctx.arg_u32(2)?;
    let lparam = ctx.arg_u32(3)?;
    if pocket_kernel::taskbar::is_foreign_handle(hwnd) {
        let value = if message == 0x7f {
            ctx.kernel.taskbar_window_icon(hwnd).unwrap_or(0)
        } else {
            set_thread_error(
                ctx,
                if ctx
                    .kernel
                    .shell_registration
                    .taskbar_windows
                    .foreign
                    .contains_key(&hwnd)
                {
                    50
                } else {
                    1400
                },
            );
            0
        };
        return Ok(DispatchOutcome::ReturnedR0(value));
    }
    if hwnd == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if hwnd == pocket_kernel::shell_keyboard::HWND {
        return crate::shell_keyboard::message(ctx, message, wparam, lparam);
    }
    if ctx.kernel.gdi.shell_menus.bars.contains_key(&hwnd) {
        if let Some(value) = toolbar::message(ctx, hwnd, message, wparam, lparam)? {
            return Ok(DispatchOutcome::ReturnedR0(value));
        }
    }
    // Service Gizmondo shell requests before routing to guest windows.
    if crate::shell::message(ctx, hwnd, message, wparam)
        || crate::bluetooth::shell_message(ctx, hwnd, message, wparam)
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // The synthetic desktop is owned by WinCE, not by the application.
    // CoPilot sends WM_USER+0x268 to GetParent(hwnd), which currently yields
    // FAKE_DESKTOP_HWND. Falling back to the latest application WndProc for
    // that handle invokes CoPilot's CWnd dispatcher with no attached object
    // and dereferences a null pointer at 0x0007c744.
    if hwnd == FAKE_DESKTOP_HWND {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // The emulated status bar must never trampoline into the application's WndProc.
    if hwnd == FAKE_STATUSBAR_HWND {
        if let Some(r) = status_bar_message(ctx, message, wparam, lparam)? {
            return Ok(DispatchOutcome::ReturnedR0(r));
        }
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if let Some(outcome) = send_timeout::message_on_owner(ctx)? {
        return Ok(outcome);
    }
    // Likewise a built-in control: its window procedure lives in coredll,
    // so a message aimed at it must be answered here rather than handed
    // to the application.
    if let Some(proc) = ctx
        .kernel
        .window_procs
        .get(&hwnd)
        .copied()
        .filter(|p| *p != 0)
    {
        // Subclassed controls still receive their own messages, including
        // MFC's reflected OCM_NOTIFY. DefWindowProc owns the final OS fallback.
        ctx.cpu.write_reg(ArmReg::R0, hwnd)?;
        ctx.cpu.write_reg(ArmReg::R1, message)?;
        ctx.cpu.write_reg(ArmReg::R2, wparam)?;
        ctx.cpu.write_reg(ArmReg::R3, lparam)?;
        return Ok(DispatchOutcome::JumpTo(proc));
    }
    if Controls::is_child_hwnd(hwnd) {
        return def_window_proc_w(ctx);
    }
    let proc = message_window_proc(ctx.kernel, hwnd);
    if proc == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    use pocket_cpu::regs::ArmReg;
    ctx.cpu.write_reg(ArmReg::R0, hwnd)?;
    ctx.cpu.write_reg(ArmReg::R1, message)?;
    ctx.cpu.write_reg(ArmReg::R2, wparam)?;
    ctx.cpu.write_reg(ArmReg::R3, lparam)?;
    Ok(DispatchOutcome::JumpTo(proc))
}

pub(super) fn translate_message(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_CHAR: u32 = 0x0102;
    const VK_BACK: u32 = 0x08;
    const VK_TAB: u32 = 0x09;
    const VK_RETURN: u32 = 0x0d;
    const VK_SPACE: u32 = 0x20;

    let message_ptr = ctx.arg_u32(0)?;
    if message_ptr == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let message = match ctx.cpu.read_mem(message_ptr, 16) {
        Ok(message) => message,
        Err(_) => return Ok(DispatchOutcome::ReturnedR0(0)),
    };
    let hwnd = u32::from_le_bytes(message[0..4].try_into().unwrap());
    let message_id = u32::from_le_bytes(message[4..8].try_into().unwrap());
    let virtual_key = u32::from_le_bytes(message[8..12].try_into().unwrap());
    let lparam = u32::from_le_bytes(message[12..16].try_into().unwrap());
    if message_id != WM_KEYDOWN {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (shift_down, control_down) = edit_messages::modifiers(ctx.kernel);
    let character = if control_down && (0x41..=0x5a).contains(&virtual_key) {
        Some((virtual_key - 0x40) as u16)
    } else {
        match virtual_key {
            0x30..=0x39 => Some(virtual_key as u16),
            0x41..=0x5A => Some(if shift_down {
                virtual_key as u16
            } else {
                (virtual_key as u8).to_ascii_lowercase() as u16
            }),
            VK_BACK => Some(0x08),
            VK_TAB => Some(0x09),
            VK_RETURN => Some(0x0d),
            VK_SPACE => Some(b' ' as u16),
            _ => None,
        }
    };
    let Some(character) = character else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if ctx.kernel.posted_messages.len() >= 256 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // Chopper Fight's team picker uses letter shortcuts; translating WM_KEYDOWN here makes them reach its ordinary WM_CHAR path.
    ctx.kernel
        .posted_messages
        .push_back((hwnd, WM_CHAR, u32::from(character), lparam));
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn dispatch_message_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = tab_control::resume(ctx)? {
        return Ok(outcome);
    }
    // The WndProc returns through this thunk's address. On that second
    // entry the original MSG arguments have been replaced by the callback's
    // return registers, so restore the interrupted call instead of
    // dispatching the same message again.
    let owner = ctx.kernel.current_thread;
    if let Some(frame) = ctx
        .kernel
        .take_message_return(owner, ctx.cpu.read_reg(ArmReg::Sp)?)
    {
        frame.restore(ctx.cpu)?;
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // DispatchMessageW(const MSG *lpMsg) — pass the message into the
    // captured WndProc and trampoline guest execution into it. The
    // WndProc's epilogue will return to our LR (the message-loop
    // call site), so the loop continues normally.
    let lp_msg = ctx.arg_u32(0)?;
    let hwnd = if lp_msg != 0 {
        ctx.cpu.read_u32_le(lp_msg).unwrap_or(FAKE_HWND)
    } else {
        FAKE_HWND
    };
    let wnd_proc = message_window_proc(ctx.kernel, hwnd);
    if lp_msg == 0 {
        // No registered WndProc / no message → behave like the old
        // stub: return 0, control resumes from LR.
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let buf = match ctx.cpu.read_mem(lp_msg, 16) {
        Ok(b) => b,
        Err(_) => return Ok(DispatchOutcome::ReturnedR0(0)),
    };
    let hwnd = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let message = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let wparam = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let lparam = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
    if message == LIST_SELECTION_NOTIFY {
        return list_selection_notification(ctx, hwnd, wparam, lparam);
    }
    if let Some(outcome) = dispatch_control_message(ctx, hwnd, message, wparam, lparam, false)? {
        return Ok(outcome);
    }
    let timer_callback = message == WM_TIMER && lparam != 0;
    // Thread messages (hwnd == NULL) have no window procedure. CoPilot
    // reaches these after its startup dialogs; using the latest WndProc
    // here passes NULL into MFC's CWnd dispatcher and faults at 0x7c744.
    // Thread timers with a TIMERPROC are the documented exception.
    if hwnd == 0 && !timer_callback {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let wnd_proc = if timer_callback { lparam } else { wnd_proc };
    if wnd_proc == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let callback_arg = if timer_callback {
        ctx.cpu
            .read_u32_le(lp_msg.saturating_add(16))
            .unwrap_or(monotonic_ms() as u32)
    } else {
        lparam
    };
    if message == WM_QUIT {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    log::debug!(
        "DispatchMessageW trampoline -> WndProc(hwnd=0x{:x}, msg=0x{:x}, wp=0x{:x}, lp=0x{:x}) at 0x{:08x}",
        hwnd, message, wparam, lparam, wnd_proc
    );
    let frame = pocket_kernel::DispatchMessageFrame::capture(ctx.cpu, message)?;
    ctx.kernel
        .message_frames
        .entry(owner)
        .or_default()
        .push(frame);
    prepare_window_callback(
        ctx.cpu,
        ctx.thunk.thunk_va,
        [hwnd, message, wparam, callback_arg],
    )?;
    Ok(DispatchOutcome::JumpTo(wnd_proc))
}

/// Build a synthetic `MSG` blob (28 bytes on 32-bit Windows) and write
/// it into the guest pointer. `message` selects which window message
/// (e.g. `WM_PAINT = 0x000F` or `WM_QUIT = 0x0012`).
#[cfg(test)]
pub(super) fn write_synthetic_msg(
    cpu: &mut dyn pocket_cpu::Cpu,
    lp_msg: u32,
    message: u32,
    wparam: u32,
    lparam: u32,
) -> Result<(), KernelError> {
    write_synthetic_msg_for_hwnd(cpu, lp_msg, FAKE_HWND, message, wparam, lparam)
}

pub(super) fn write_synthetic_msg_for_hwnd(
    cpu: &mut dyn pocket_cpu::Cpu,
    lp_msg: u32,
    hwnd: u32,
    message: u32,
    wparam: u32,
    lparam: u32,
) -> Result<(), KernelError> {
    if lp_msg == 0 {
        return Ok(());
    }
    let mut msg = [0u8; 28];
    msg[0..4].copy_from_slice(&hwnd.to_le_bytes());
    msg[4..8].copy_from_slice(&message.to_le_bytes());
    msg[8..12].copy_from_slice(&wparam.to_le_bytes());
    msg[12..16].copy_from_slice(&lparam.to_le_bytes());
    msg[16..20].copy_from_slice(&(monotonic_ms() as u32).to_le_bytes());
    cpu.write_mem(lp_msg, &msg)?;
    Ok(())
}

/// MSG.pt and GetMessagePos use screen coordinates, independently of the
/// client-relative LPARAM delivered to a captured or child window.
pub(super) fn write_retrieved_message(
    ctx: &mut CallCtx<'_>,
    out: u32,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<(), KernelError> {
    write_message_at(ctx, out, (hwnd, message, wp, lp), None)
}

pub(super) fn write_message_at(
    ctx: &mut CallCtx<'_>,
    out: u32,
    (hwnd, message, wp, lp): (u32, u32, u32, u32),
    screen_point: Option<(i32, i32)>,
) -> Result<(), KernelError> {
    if ctx.kernel.current_thread == 0 {
        ctx.kernel.peek_idle_observed = false;
    }
    write_synthetic_msg_for_hwnd(ctx.cpu, out, hwnd, message, wp, lp)?;
    let point = if let Some(point) = screen_point {
        point
    } else if matches!(
        message,
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK
    ) {
        let (ox, oy) = coordinates::origin(ctx.kernel, hwnd).unwrap_or((0, 0));
        let x = i32::from(lp as u16 as i16);
        let y = i32::from((lp >> 16) as u16 as i16);
        (ox.wrapping_add(x), oy.wrapping_add(y))
    } else {
        ctx.kernel.controls.cursor_position
    };
    if out != 0 {
        ctx.cpu.write_mem(out + 20, &point.0.to_le_bytes())?;
        ctx.cpu.write_mem(out + 24, &point.1.to_le_bytes())?;
    }
    ctx.kernel
        .controls
        .message_positions
        .insert(ctx.kernel.current_thread, point);
    Ok(())
}

// Win32 window-message constants used by the message pump.
pub(super) const WM_CREATE: u32 = 0x0001;

pub(super) const WM_QUIT: u32 = 0x0012;

pub(super) const WM_PAINT: u32 = 0x000F;

pub(super) const WM_ERASEBKGND: u32 = 0x0014;

pub(super) const WM_TIMER: u32 = 0x0113;

pub(super) const WM_LBUTTONDOWN: u32 = 0x0201;

pub(super) const WM_LBUTTONUP: u32 = 0x0202;

pub(super) const WM_LBUTTONDBLCLK: u32 = 0x0203;

pub(super) const WM_MOUSEMOVE: u32 = 0x0200;

pub(super) const WM_KEYDOWN: u32 = 0x0100;

pub(super) const WM_KEYUP: u32 = 0x0101;

pub(super) const WM_SIZE: u32 = 0x0005;

// Window styles read off a `DLGTEMPLATE`.
pub(super) const WS_VISIBLE: u32 = 0x1000_0000;

pub(super) const WS_BORDER: u32 = 0x0080_0000;

/// `ShowWindow(SW_HIDE)`.
pub(super) const SW_HIDE: u32 = 0;

pub(super) const WM_ACTIVATE: u32 = 0x0006;

pub(super) const WM_SETFOCUS: u32 = 0x0007;

pub(super) const WM_SHOWWINDOW: u32 = 0x0018;

pub(super) const WM_INITDIALOG: u32 = 0x0110;

pub(super) const WM_DESTROY: u32 = 0x0002;

pub(super) const WM_COMMAND: u32 = 0x0111;
// Host-generated combo followups stay addressed to their sender until dequeue,
// so normal window teardown removes them if a parent callback destroys it.
pub(super) const COMBO_NOTIFICATION: u32 = 0x7fff_ff04;

pub(super) const LIST_SELECTION_NOTIFY: u32 = 0x7fff_ff05;

const LIST_SELECTION_FRAME: u32 = 0x4c56_5345;

/// Queue value records, not borrowed guest pointers. Each eventual callback
/// owns its NMLISTVIEW in the shared frame, including nested notifications.
pub(super) fn queue_list_selection_changes(kernel: &mut KernelState) {
    let changes = kernel.controls.take_list_state_changes();
    let mut pending: std::collections::HashMap<_, _> = kernel
        .posted_messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.1 == LIST_SELECTION_NOTIFY)
        .map(|(i, m)| ((m.0, m.2), i))
        .collect();
    let mut owners = std::collections::BTreeSet::new();
    for (hwnd, index, old, new) in changes {
        let key = (hwnd, index as u32);
        if let Some(&slot) = pending.get(&key) {
            // Moves may arrive faster than guest callbacks. Retain the first
            // old state and latest new state, with at most one pending record
            // per row rather than an allocation for every pointer sample.
            let m = &mut kernel.posted_messages[slot];
            m.3 = (m.3 & 3) | ((new & 3) << 16);
        } else {
            pending.insert(key, kernel.posted_messages.len());
            kernel.posted_messages.push_back((
                hwnd,
                LIST_SELECTION_NOTIFY,
                index as u32,
                (old & 3) | ((new & 3) << 16),
            ));
        }
        owners.insert(hwnd);
    }
    for hwnd in owners {
        queue_window_paint(kernel, hwnd);
    }
}

pub(super) fn list_selection_notification(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    index: u32,
    packed: u32,
) -> Result<DispatchOutcome, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let f = Frame::enter(ctx, WINCE, owner)?;
    if !f.fresh {
        return f.finish(ctx, 0);
    }
    f.set(ctx, 1, LIST_SELECTION_FRAME)?;
    if packed & 3 == packed >> 16 {
        return f.finish(ctx, 0);
    }
    let Some(c) = ctx
        .kernel
        .controls
        .get(hwnd)
        .filter(|c| c.class == ControlClass::ListView)
    else {
        return f.finish(ctx, 0);
    };
    let Some(item) = c.list_items.get(index as usize) else {
        return f.finish(ctx, 0);
    };
    let (parent, id, parameter) = (c.parent, c.id, item.1);
    let words = [
        hwnd,
        id,
        (-101i32) as u32,
        index,
        0,
        packed >> 16,
        packed & 3,
        8,
        0,
        0,
        parameter,
    ];
    ctx.cpu.write_mem(
        f.address + 128,
        &words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    f.call_service(ctx, 1, "SendMessageW", &[parent, 0x4e, id, f.address + 128])
}

pub(super) const LIST_CONTEXT_FRAME: u32 = 0x5243_4c4b;

pub(super) const LIST_ACTIVATION_FRAME: u32 = 0x4c43_4c4b;

pub(super) const MK_LBUTTON: u32 = 0x0001;
/// `BN_CLICKED` — the notification code a button packs into the high
/// half of `WM_COMMAND`'s `wParam`. Zero, so `LOWORD(wParam)` is the
/// bare control id, which is what BlankApp's handler switches on.
pub(super) const BN_CLICKED: u32 = 0;

/// Convert a host-driven [`pocket_kernel::InputEvent`] into the
/// `(msg, wParam, lParam)` triple a real Win32 window message
/// would carry. Returns `None` for events we don't currently model.
pub(super) fn input_to_message(ev: pocket_kernel::InputEvent) -> Option<(u32, u32, u32)> {
    match ev {
        InputEvent::Text { character } => Some((0x102, character as u32, 1)),
        InputEvent::MouseMessage {
            message,
            x,
            y,
            data,
        } => Some((
            message,
            (data as u16 as u32) << 16,
            (u32::from(y) << 16) | u32::from(x),
        )),
        InputEvent::TouchSteeringPosition { .. }
        | InputEvent::KeyboardRotation { .. }
        | InputEvent::StylusAim { .. } => None,
        pocket_kernel::InputEvent::PointerDown { x, y } => {
            let lparam = ((y as u32) << 16) | (x as u32);
            Some((WM_LBUTTONDOWN, MK_LBUTTON, lparam))
        }
        pocket_kernel::InputEvent::PointerUp { x, y } => {
            let lparam = ((y as u32) << 16) | (x as u32);
            // Chopper Fight uses this release edge; Win32 reports only buttons
            // still held, so MK_LBUTTON is clear after the stylus is lifted.
            Some((WM_LBUTTONUP, 0, lparam))
        }
        pocket_kernel::InputEvent::PointerMove { x, y } => {
            let lparam = ((y as u32) << 16) | (x as u32);
            Some((WM_MOUSEMOVE, MK_LBUTTON, lparam))
        }
        pocket_kernel::InputEvent::KeyDown { vk } => {
            Some((WM_KEYDOWN, vk as u32, virtual_key::key_lparam(vk)))
        }
        pocket_kernel::InputEvent::KeyUp { vk } => Some((
            WM_KEYUP,
            vk as u32,
            0xC000_0000 | virtual_key::key_lparam(vk),
        )),
        InputEvent::HotKey {
            registration,
            down,
            notify,
        } => {
            let (_, msg, wp, lp) = registration.message(down);
            notify.then_some((msg, wp, lp))
        }
    }
}

/// Pick which fake message to deliver next given the current count
/// and the timer the guest has registered (if any).
///
/// This only fabricates *idle* traffic so the run loop never sits
/// silent — `WM_PAINT` to drive redraws and `WM_TIMER` to drive
/// timer-based game ticks (the typical PPC2003 pattern: `WM_CREATE`
/// installs a `~5 ms` timer, `WM_TIMER` runs the per-frame logic).
///
/// Real user input — taps and key presses — is exclusively the
/// frontend's responsibility via [`KernelState::pending_input`]; we
/// never synthesise user input here. Doing so would mean the game
/// "presses buttons by itself" between real presses, which is exactly
/// the user-visible bug we want to avoid.
pub(super) fn synthetic_paint_target(k: &KernelState) -> u32 {
    // Classic CE windows repaint on invalidation. The legacy PocketPC game
    // heartbeat repeatedly erases/redraws idle Solitaire and FreeCell windows.
    if k.window_aux.classic.enabled {
        return 0;
    }
    let h = active_window(k);
    let target = if k.window_procs.contains_key(&h) && window_is_visible(k, h) {
        h
    } else if k.window_procs.is_empty()
        || (k.window_procs.contains_key(&FAKE_HWND) && window_is_visible(k, FAKE_HWND))
    {
        FAKE_HWND
    } else {
        k.window_procs
            .keys()
            .copied()
            .filter(|h| {
                window_is_visible(k, *h)
                    && k.window_styles
                        .get(h)
                        .map_or(true, |s| s.0 & 0x40000000 == 0)
            })
            .max()
            .unwrap_or(0)
    };
    // Gizmondo's retained shell dialogs repaint on real invalidations, not
    // on every idle tick. Unsolicited paints re-run CoPilot's menu setup and
    // restore the first icon. Keep PocketPC's legacy game ticks unchanged;
    // posted/invalidation paints still take their ordinary delivery path.
    if k.gapi_action_key != pocket_kernel::gapi::VK_RETURN && k.controls.panel(target).is_some() {
        0
    } else {
        target
    }
}

pub(super) fn active_draw_owns(k: &KernelState, hwnd: u32) -> bool {
    k.gx_draw_active && k.controls.direct_surface_hwnd == hwnd
}

/// A direct display owner renders its own frames. Idle polling must not
/// invent an invalidation that erases its independent animation. Explicit
/// Invalidations/posted paints keep their queue path; UpdateWindow sends directly.
pub(super) fn idle_paint_target(k: &KernelState) -> u32 {
    let target = synthetic_paint_target(k);
    if k.fb_mapped && k.controls.direct_surface_hwnd == target {
        0
    } else {
        target
    }
}

pub(super) fn synthetic_message_for(ctx: &mut CallCtx<'_>) -> (u32, u32, u32, u32) {
    let now = monotonic_ms();
    let timer_next = ctx
        .kernel
        .timers
        .iter()
        .filter(|(key, _)| key.0 == ctx.kernel.current_thread)
        .map(|(_, timer)| timer.1)
        .min();
    let timer_due = timer_next.is_some_and(|next| now >= next);
    let paint_due = now >= ctx.kernel.synthetic_paint_next_ms;
    if !timer_due && !paint_due {
        let next = timer_next
            .unwrap_or(u64::MAX)
            .min(ctx.kernel.synthetic_paint_next_ms);
        let wait_ms = next.saturating_sub(now);
        if wait_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(wait_ms.min(16)));
        }
    }
    if let Some(triple) = synthetic_message_if_due(ctx) {
        return triple;
    }
    // Keep the cooperative pump moving without inventing a window paint
    // for a direct display owner. A thread WM_NULL has no window procedure.
    ctx.kernel.synthetic_paint_next_ms = monotonic_ms().saturating_add(SYNTHETIC_PAINT_INTERVAL_MS);
    let target = idle_paint_target(ctx.kernel);
    (target, if target == 0 { 0 } else { WM_PAINT }, 0, 0)
}

/// Fabricate the next `WM_KEYDOWN` repeat for a key the host is still
/// holding, if one is due.
///
/// Real Windows CE repeats a held key; PocketHLE's frontends send one
/// `KeyDown` per press, so a game that reads `WM_KEYDOWN` (rather than
/// polling `GetAsyncKeyState`, which [`KernelState::pressed_keys`]
/// already answers correctly) moved one step per press no matter how
/// long the user held the key. That is the difference between a usable
/// menu and an unplayable game.
///
/// The repeat carries `lParam` bit 30 set — "the key
/// was already down" — exactly as Windows marks a repeat, so a game
/// that filters repeats out on purpose still can.
///
/// Repeats deliberately bypass [`controls_take_input`]: they are
/// synthesised, not user actions, and a held Enter must not press
/// Solitaire's button strip thirty times a second. While any built-in
/// control exists the guest is showing a dialog rather than playing, so
/// no repeats are produced at all.
pub(super) fn key_repeat_if_due(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32)> {
    ctx.kernel.key_repeat_deadline()?;
    let vk = ctx.kernel.take_key_repeat(monotonic_ms())?;
    Some((
        WM_KEYDOWN,
        vk as u32,
        0x4000_0000 | virtual_key::key_lparam(vk),
    ))
}

pub(super) fn repeat_message(kernel: &KernelState, vk: u16) -> Option<(u32, u32, u32, u32)> {
    if let Some(key) = kernel.window_aux.held_hotkeys.get(&vk) {
        return (key.thread == kernel.current_thread
            && key.modifiers & pocket_kernel::window_aux::MOD_NOREPEAT == 0)
            .then(|| key.message(true));
    }
    Some((
        input_window(kernel),
        WM_KEYDOWN,
        u32::from(vk),
        0x4000_0000 | virtual_key::key_lparam(vk),
    ))
}

fn next_key_repeat_message(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32, u32)> {
    let (_, vk, _) = key_repeat_if_due(ctx)?;
    repeat_message(ctx.kernel, vk as u16)
}

/// Interval between fabricated `WM_PAINT` messages, in milliseconds
/// (~60 Hz).
pub(super) const SYNTHETIC_PAINT_INTERVAL_MS: u64 = 16;

/// How far a synthetic-pump deadline may fall behind the wall clock
/// before [`advance_deadline`] gives up on catching it up.
const SYNTHETIC_PUMP_MAX_LAG_MS: u64 = 100;

/// Reschedule a synthetic-pump deadline on a fixed cadence rather than
/// from "now".
///
/// Zuma registers a 1 ms timer and runs its game logic from `WM_TIMER`,
/// pumping ~20 of them between two rendered frames. Rescheduling from
/// `now` meant the pump could never hand out more than one message per
/// real millisecond, so those 20 messages cost 20 ms of `sleep` *on top
/// of* the 22 ms the frame's emulation took — half of a 46 ms frame
/// spent idling on a clock we own. Advancing from the previous deadline
/// instead lets the messages the guest missed while it was busy be
/// delivered back to back, which is what a device fast enough to keep
/// up does implicitly.
///
/// [`SYNTHETIC_PUMP_MAX_LAG_MS`] bounds the catch-up so a genuinely
/// long stall — a level load, a first-frame asset decode — cannot queue
/// seconds' worth of `WM_TIMER`, matching WinCE's habit of coalescing
/// timer messages rather than letting them pile up.
pub(super) fn advance_deadline(previous: u64, interval: u64, now: u64) -> u64 {
    let interval = interval.max(1);
    let next = previous.saturating_add(interval);
    if now.saturating_sub(next) > SYNTHETIC_PUMP_MAX_LAG_MS {
        now.saturating_add(interval)
    } else {
        next
    }
}

/// USER coalesces missed window timer ticks. Keep the timer's phase and
/// schedule its next tick strictly after this poll.
pub(super) fn coalesced_timer_deadline(previous: u64, interval: u64, now: u64) -> u64 {
    let elapsed = now.saturating_sub(previous);
    now.saturating_add(interval - elapsed % interval)
}

/// Non-blocking variant of [`synthetic_message_for`]: hand back the
/// next fabricated message only when it is genuinely *due*, otherwise
/// `None` to mean "the queue is empty right now".
///
/// This distinction is what `PeekMessageW` needs and `GetMessageW`
/// does not. The canonical PPC2003 / Windows Mobile main loop renders
/// on the **idle** branch:
///
/// ```c
/// while (running) {
///     if (PeekMessage(&msg, NULL, 0, 0, PM_REMOVE)) {
///         TranslateMessage(&msg);
///         DispatchMessage(&msg);
///     } else {
///         RenderFrame();          /* GXBeginDraw ... GXEndDraw */
///     }
/// }
/// ```
///
/// A `PeekMessageW` that unconditionally claims a message is waiting
/// starves `RenderFrame()` forever, so the game pumps messages at full
/// speed and never draws a single pixel (Asphalt 2 3D behaved exactly
/// this way — 240 dispatched messages, `frame_counter=0`).
fn synthetic_message_if_due(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32, u32)> {
    if let Some(timer) = timer_message_if_due(ctx, true) {
        return Some(timer);
    }
    legacy_paint_if_due(ctx)
}

pub(super) fn legacy_paint_if_due(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32, u32)> {
    let target = idle_paint_target(ctx.kernel);
    due_paint_for_target(ctx, target)
}

fn due_paint_for_target(ctx: &mut CallCtx<'_>, target: u32) -> Option<(u32, u32, u32, u32)> {
    // A guest may retain GXBeginDraw across its entire message pump. Even
    // a PM_NOREMOVE preview would make GetMessage repaint over that buffer.
    if active_draw_owns(ctx.kernel, target) {
        return None;
    }
    let now = monotonic_ms();
    if now >= ctx.kernel.synthetic_paint_next_ms {
        ctx.kernel.synthetic_paint_next_ms = advance_deadline(
            ctx.kernel.synthetic_paint_next_ms,
            SYNTHETIC_PAINT_INTERVAL_MS,
            now,
        );
        return (target != 0).then_some((target, WM_PAINT, 0, 0));
    }
    None
}

pub(super) fn timer_message_if_due(
    ctx: &mut CallCtx<'_>,
    remove: bool,
) -> Option<(u32, u32, u32, u32)> {
    timer_message_in_scope_if_due(ctx, remove, None)
}

pub(super) fn timer_message_in_scope_if_due(
    ctx: &mut CallCtx<'_>,
    remove: bool,
    root: Option<u32>,
) -> Option<(u32, u32, u32, u32)> {
    let now = monotonic_ms();
    let due = ctx
        .kernel
        .timers
        .iter()
        .filter(|(key, timer)| {
            key.0 == ctx.kernel.current_thread
                && now >= timer.1
                && root.map_or(true, |hwnd| {
                    focus_belongs_to_window(ctx.kernel, key.1, hwnd)
                })
        })
        .min_by_key(|(key, timer)| (timer.1, **key))
        .map(|(key, _)| *key);
    if let Some(key) = due {
        let timer = ctx.kernel.timers.get_mut(&key).unwrap();
        if remove {
            let interval = u64::from(timer.0.max(1));
            timer.1 = if ctx.kernel.window_aux.classic.enabled {
                coalesced_timer_deadline(timer.1, interval, now)
            } else {
                advance_deadline(timer.1, interval, now)
            };
        }
        return Some((key.1, WM_TIMER, key.2, timer.2));
    }
    None
}

/// Pop the next message to deliver. Real user input from the host
/// frontend drains [`KernelState::pending_input`] first so that taps
/// and D-pad presses always win over the synthetic pump; once the
/// queue is empty we fall back to fabricated traffic so games never
/// see an idle window.
fn next_message(ctx: &mut CallCtx<'_>) -> (u32, u32, u32, u32) {
    if let Some(input) = next_routed_input(ctx) {
        return input;
    }
    // Same ordering as `next_message_if_due`: posted driver / guest
    // messages before the synthetic paint pump.
    if let Some(posted) = take_posted_message(ctx) {
        return posted;
    }
    // A held key repeats ahead of the synthetic paint/timer pump, but
    // behind real input and driver notifications.
    if let Some(message) = next_key_repeat_message(ctx) {
        return message;
    }
    synthetic_message_for(ctx)
}

/// Non-blocking counterpart of [`next_message`] for `PeekMessageW`:
/// real host input first, then a fabricated message only if one is
/// due, else `None` ("queue empty") so the guest can run its idle /
/// render path.
/// Pop the next posted message this thread is allowed to see.
///
/// `MM_WOM_DONE` needs routing. The usual Pocket PC streaming layout is
/// a dedicated mixer thread that loops on `PeekMessage` waiting for the
/// notification, while `waveOutOpen` itself is called from the main
/// thread during start-up. The main loop's `WndProc` ignores
/// `MM_WOM_DONE`, so if its pump takes the message the buffer is never
/// refilled and the music stops after the primed buffers. Give the
/// notification to the mixer thread whenever the game runs one, and to
/// the main thread otherwise.
pub(super) fn posted_message_belongs_to(
    kernel: &KernelState,
    message: &(u32, u32, u32, u32),
    owner: usize,
) -> bool {
    if message.1 == WM_PAINT
        && kernel.gdi.generated_window_paints.contains(&message.0)
        && kernel.gdi.pending_window_updates.contains_key(&message.0)
        && generated_paint_occluded(kernel, message.0)
    {
        return false;
    }
    if matches!(message.1, COMBO_NOTIFICATION | LIST_SELECTION_NOTIFY) {
        return window_thread(kernel, message.0) == owner;
    }
    if message.1 == MM_WOM_DONE {
        let mixer = kernel.threads.iter().any(|t| t.started && !t.finished);
        return !mixer || owner != 0;
    }
    kernel.window_threads.get(&message.0).copied().unwrap_or(0) == owner
}

pub(super) fn take_posted_message_at(
    kernel: &mut KernelState,
    index: usize,
) -> Option<(u32, u32, u32, u32)> {
    let message = kernel.posted_messages.remove(index)?;
    if message.1 == COMBO_NOTIFICATION {
        let Some(c) = kernel
            .controls
            .get(message.0)
            .filter(|c| c.class == ControlClass::ComboBox)
        else {
            return Some((0, 0, 0, 0));
        };
        let (parent, id, simple) = (c.parent, c.id, c.style & 3 == 1);
        let next = match message.2 {
            9 => Some((1, u32::from(!simple))),
            1 if message.3 != 0 => Some((8, 0)),
            _ => None,
        };
        if let Some((code, close)) = next {
            // One dequeued element produces at most one continuation: bounded
            // even when a native callback fills the ordinary message queue.
            kernel
                .posted_messages
                .push_front((message.0, COMBO_NOTIFICATION, code, close));
        }
        return Some((
            parent,
            WM_COMMAND,
            (message.2 << 16) | (id & 0xffff),
            message.0,
        ));
    }
    if message.1 == WM_PAINT && !kernel.gdi.pending_window_updates.contains_key(&message.0) {
        kernel.gdi.generated_window_paints.remove(&message.0);
    }
    Some(message)
}

pub(super) fn take_posted_message(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32, u32)> {
    let i = ctx
        .kernel
        .posted_messages
        .iter()
        .position(|m| posted_message_belongs_to(ctx.kernel, m, ctx.kernel.current_thread))?;
    let front = ctx.kernel.posted_messages[i];
    if front.1 == WM_PAINT
        && !ctx.kernel.pending_input.is_empty()
        && (ctx.kernel.current_thread == 0
            || (ctx.kernel.window_aux.classic.enabled
                && pending_input_is_available(ctx)
                && input_window_thread(ctx.kernel) == ctx.kernel.current_thread))
    {
        return None;
    }
    take_posted_message_at(ctx.kernel, i)
}

pub(super) fn input_window_thread(kernel: &KernelState) -> usize {
    if let Some(InputEvent::HotKey { registration, .. }) = kernel.pending_input.front() {
        return registration.thread;
    }
    if let Some(dialog) = kernel.controls.file_dialog.as_ref() {
        return dialog.thread;
    }

    let focus = input_window(kernel);
    let focused_thread = window_thread(kernel, focus);
    if let Some(menu) = kernel.gdi.shell_menus.tracking.as_ref() {
        return menu.thread;
    }
    let target = match kernel
        .pending_input
        .front()
        .copied()
        .map(|ev| input_dispatch::user_input(kernel, ev))
    {
        Some(
            InputEvent::PointerDown { x, y }
            | InputEvent::PointerUp { x, y }
            | InputEvent::PointerMove { x, y }
            | InputEvent::MouseMessage { x, y, .. },
        ) => {
            // Explorer's taskbar pumps on another GUI thread while its main
            // thread waits. Route by the pointer recipient before dequeuing:
            // waiting for focus first leaves the click permanently unclaimed.
            kernel
                .controls
                .pointer_capture
                .get(&focused_thread)
                .copied()
                .or_else(|| pointer_window_at(kernel, i32::from(x), i32::from(y)))
                .unwrap_or(focus)
        }
        _ => focus,
    };
    window_thread(kernel, target)
}

pub(super) fn next_host_input_message(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32, u32)> {
    if input_window_thread(ctx.kernel) != ctx.kernel.current_thread {
        return None;
    }
    next_routed_input(ctx)
}

pub(super) fn all_keys(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.all_keys = ctx.arg_u32(0)? != 0;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn local_hotkey(kernel: &KernelState, event: InputEvent) -> InputEvent {
    use pocket_kernel::window_aux::key_modifiers;
    if matches!(event, InputEvent::HotKey { .. }) {
        return event;
    }
    let Some((vk, down)) = event.key_edge() else {
        return event;
    };
    if kernel.captures_all_keys() && !kernel.window_aux.held_hotkeys.contains_key(&vk) {
        return event;
    }
    let modifiers = key_modifiers(|key| {
        if key == vk {
            down
        } else {
            kernel.pressed_keys[usize::from(key)]
        }
    });
    if let Some(&registration) = kernel
        .window_aux
        .hotkeys
        .iter()
        .find(|key| key.matches(vk, modifiers, down))
    {
        return InputEvent::HotKey {
            registration,
            down,
            notify: true,
        };
    }
    if !down {
        if let Some(&registration) = kernel.window_aux.held_hotkeys.get(&vk) {
            return InputEvent::HotKey {
                registration,
                down,
                notify: false,
            };
        }
    }
    event
}

fn next_routed_input(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32, u32)> {
    while let Some(ev) = take_pending_input(ctx) {
        let ev = local_hotkey(ctx.kernel, ev);
        update_key_state(ctx, ev);
        if matches!(ev, InputEvent::HotKey { .. }) {
            if let Some(message) = addressed_input(ctx.kernel, ev) {
                return Some(message);
            }
            continue;
        }
        if let Some(handled) = controls_take_input(ctx, ev) {
            translate_native_click(ctx.kernel, ev, None);
            match handled {
                Some(addressed) => return Some(addressed),
                None => continue,
            }
        }
        let addressed = addressed_input(ctx.kernel, ev);
        if let Some(addressed) = translate_native_click(ctx.kernel, ev, addressed) {
            return Some(addressed);
        }
    }
    None
}

fn next_queued_message_if_due(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32, u32)> {
    if let Some(input) = next_host_input_message(ctx) {
        return Some(input);
    }
    // Driver notifications (`MM_WOM_DONE`) outrank the synthetic
    // paint/timer pump: a game streaming music refills its buffer from
    // this message and would otherwise run dry.
    if let Some(posted) = take_posted_message(ctx) {
        return Some(posted);
    }
    if let Some(message) = next_key_repeat_message(ctx) {
        return Some(message);
    }
    None
}

pub(super) fn next_message_if_due(ctx: &mut CallCtx<'_>) -> Option<(u32, u32, u32, u32)> {
    next_queued_message_if_due(ctx)
        .or_else(|| invalidated_window_paint(ctx, 0, 0, 0))
        .or_else(|| synthetic_message_if_due(ctx))
}

/// A fabricated paint must not manufacture a permanently nonempty queue.
/// A paced WM_PAINT can take longer than the next legacy-paint interval;
/// without an idle opportunity PeekMessage then starves the application's
/// own update/render branch. Real input, posted traffic and timers still win.
/// A PM_NOREMOVE preview stays in pending_message until actually removed,
/// so repeated previews cannot consume this idle opportunity prematurely.
fn next_peek_message_if_due(ctx: &mut CallCtx<'_>, preview: bool) -> Option<(u32, u32, u32, u32)> {
    if let Some(message) = next_queued_message_if_due(ctx)
        .or_else(|| invalidated_window_paint(ctx, 0, 0, 0))
        .or_else(|| timer_message_if_due(ctx, true))
    {
        return Some(message);
    }
    let thread = ctx.kernel.current_thread;
    if ctx.kernel.synthetic_peek_paint_yield.remove(&thread) {
        return None;
    }
    // PM_NOREMOVE can be a readiness check before GetMessage. A
    // direct display owner using that pump still needs a paint to preview.
    // Keep suppressing idle paints for direct surfaces polled with PM_REMOVE.
    let paint = if preview {
        let target = synthetic_paint_target(ctx.kernel);
        due_paint_for_target(ctx, target)
    } else {
        legacy_paint_if_due(ctx)
    }?;
    ctx.kernel.synthetic_peek_paint_yield.insert(thread);
    Some(paint)
}

/// How many more times a guest may ask for a message after it has been
/// told to quit. A pump that honours `WM_QUIT` breaks out at once and
/// only comes back through here while it tears down, so this is slack,
/// not a budget.
pub(super) const QUIT_POLL_GRACE: u64 = 64;

/// Hand the guest the `WM_QUIT` that its spent message budget earned,
/// and stop the run once it is clear the quit is being ignored.
///
/// X-Forge (Ball Busters, Sticky Balls) only ever acts on a `WM_QUIT`
/// that arrived through `GetMessage`; the one its `PeekMessage` pump
/// gets is dispatched like any other message and dropped. Answering it
/// forever meant the game never reached its render branch again and
/// spun in the pump until `max_slices` ran out — Ball Busters froze on
/// the publisher logo at frame ~230 and burned the rest of the run at a
/// fortieth of its normal frame rate. Halting instead is what the
/// exhausted budget meant in the first place.
///
/// `found` is the "a message was written" return value, which differs
/// between the two pumps: `PeekMessage` reports TRUE, `GetMessage`
/// reports FALSE precisely because the message is `WM_QUIT`.
fn quit_or_halt(
    ctx: &mut CallCtx<'_>,
    lp_msg: u32,
    count: u64,
    budget: u64,
    found: u32,
) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.synthetic_message_count = count.saturating_add(1);
    if count >= budget.saturating_add(QUIT_POLL_GRACE) {
        log::info!(
            "message budget {budget} spent and WM_QUIT ignored for \
             {QUIT_POLL_GRACE} more polls; halting"
        );
        return Ok(DispatchOutcome::Halt);
    }
    write_retrieved_message(ctx, lp_msg, FAKE_HWND, WM_QUIT, 0, 0)?;
    Ok(DispatchOutcome::ReturnedR0(found))
}

/// `BOOL GetMessageW(LPMSG lpMsg, HWND hWnd, UINT wMsgFilterMin, UINT wMsgFilterMax)`
///
/// We have no real OS message queue. To drive an HLE'd Pocket PC game
/// to actually paint, we fabricate a series of `WM_PAINT` messages
/// interspersed with synthetic taps and key presses (up to
/// `synthetic_message_budget`), then signal `WM_QUIT` with a `0`
/// return so the loop tears down cleanly. Real user input from the
/// host frontend (mouse / D-pad / keyboard) is delivered before any
/// synthetic message; see [`next_message`].
pub(super) fn get_message_pos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (x, y) = ctx
        .kernel
        .controls
        .message_positions
        .get(&ctx.kernel.current_thread)
        .copied()
        .unwrap_or((0, 0));
    Ok(DispatchOutcome::ReturnedR0(
        (x as u32 & 0xffff) | ((y as u32 & 0xffff) << 16),
    ))
}

/// Cap the classic idle pump at 8 ms, shortened by known guest deadlines.
pub(super) fn classic_message_retry_delay(kernel: &KernelState, now: u64) -> std::time::Duration {
    let owner = kernel.current_thread;
    let timer = kernel
        .timers
        .iter()
        .filter(|(key, _)| key.0 == owner)
        .map(|(_, timer)| timer.1);
    let worker = kernel
        .threads
        .iter()
        .filter(|thread| thread.started && !thread.finished && thread.suspend_count == 0)
        .map(|thread| thread.sleep_until_ms)
        .chain(kernel.wait_deadlines.values().copied())
        .filter(|&deadline| deadline > now);
    let repeat = kernel.key_repeat_deadline();
    let cap = if kernel.internet.pending_notification(owner) || !kernel.wave_out.devices.is_empty()
    {
        1
    } else {
        8
    };
    let delay = timer
        .chain(worker)
        .chain(repeat)
        .map(|deadline| deadline.saturating_sub(now))
        .fold(cap, u64::min);
    std::time::Duration::from_millis(delay)
}

pub(super) fn get_message_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(out) = service_message_pump(ctx)? {
        return Ok(out);
    }
    let lp_msg = ctx.arg_u32(0)?;
    let filter = ctx.arg_u32(1)?;
    if filter != 0 && !window_exists(ctx.kernel, filter) {
        // CE .NET and later pumps use the result as a BOOL. The CE 4 shell's
        // folder worker exits on FALSE after its filter window is destroyed.
        // CE 3 documented -1. Leave the message and queue intact on error.
        set_thread_error(ctx, 1400);
        ctx.kernel.wait_deadlines.remove(&(
            ctx.kernel.current_thread,
            ctx.thunk.thunk_va,
            ctx.cpu.read_reg(ArmReg::Sp)?,
        ));
        let result = ctx.kernel.invalid_get_message_result();
        return Ok(DispatchOutcome::ReturnedR0(result));
    }
    let count = ctx.kernel.synthetic_message_count;
    let budget = ctx.kernel.synthetic_message_budget;
    if budget > 0 && count >= budget {
        return quit_or_halt(ctx, lp_msg, count, budget, 0);
    }
    // A worker running its own pump must never be handed the window
    // queue's synthetic paint/timer traffic: it would keep dispatching
    // forever and the main thread — the one that actually renders —
    // would never get the CPU back.
    if let Some(thread_index) = ctx.kernel.current_thread.checked_sub(1) {
        if let Some(result) = get_worker_message(ctx, thread_index, lp_msg)? {
            return Ok(result);
        }
    }
    if let Some((hwnd, create_lparam)) = ctx.kernel.pending_create.take() {
        write_retrieved_message(ctx, lp_msg, hwnd, WM_CREATE, 0, create_lparam)?;
        ctx.kernel.synthetic_message_count = count + 1;
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if let Some((msg, wp, lp)) = ctx.kernel.pending_startup.pop_front() {
        write_retrieved_message(ctx, lp_msg, FAKE_HWND, msg, wp, lp)?;
        ctx.kernel.synthetic_message_count = count + 1;
        return Ok(DispatchOutcome::ReturnedR0(u32::from(msg != WM_QUIT)));
    }
    if let Some((hwnd, msg, wp, lp)) = take_posted_message(ctx) {
        write_retrieved_message(ctx, lp_msg, hwnd, msg, wp, lp)?;
        ctx.kernel.synthetic_message_count = count + 1;
        return Ok(DispatchOutcome::ReturnedR0(u32::from(msg != WM_QUIT)));
    }
    if let Some((hwnd, msg, wp, lp)) = ctx.kernel.pending_message.take() {
        write_retrieved_message(ctx, lp_msg, hwnd, msg, wp, lp)?;
        ctx.kernel.synthetic_message_count += 1;
        return Ok(DispatchOutcome::ReturnedR0(u32::from(msg != WM_QUIT)));
    }
    // Anything already due (input, driver notifications, the synthetic
    // paint/timer pump) is delivered before the call is allowed to block.
    if let Some((hwnd, msg, wp, lp)) = next_message_if_due(ctx) {
        write_retrieved_message(ctx, lp_msg, hwnd, msg, wp, lp)?;
        ctx.kernel.synthetic_message_count += 1;
        return Ok(DispatchOutcome::ReturnedR0(u32::from(msg != WM_QUIT)));
    }
    // Now the call genuinely blocks - on a device this is where the OS
    // scheduler would run other threads. Rayman Ultimate's whole engine
    // lives on a worker thread and its main thread does nothing but pump
    // `GetMessageW`, so without this handoff the worker never executes a
    // single guest instruction and `frame_counter` stays 0 for the
    // entire run (invariant 10 made the symptom look like a graphics
    // bug; it was scheduling all along).
    if let Some(outcome) = resume_worker_reenter(ctx)? {
        return Ok(outcome);
    }
    if ctx.kernel.current_thread == 0 {
        // The worker handoff above already checked readiness. Keep the
        // original MSG pointer and filters live while the run loop waits
        // outside the shared execution gate.
        let delay = if ctx.kernel.window_aux.classic.enabled {
            Some(classic_message_retry_delay(ctx.kernel, monotonic_ms()))
        } else if ctx
            .kernel
            .threads
            .iter()
            .any(|thread| thread.started && !thread.finished && thread.worker_saved)
        {
            Some(std::time::Duration::from_millis(1))
        } else {
            None
        };
        if let Some(delay) = delay {
            ctx.kernel.wait_retry_delay = Some(delay);
            return Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va));
        }
    }
    let (hwnd, msg, wp, lp) = next_message(ctx);
    write_retrieved_message(ctx, lp_msg, hwnd, msg, wp, lp)?;
    ctx.kernel.synthetic_message_count += 1;
    Ok(DispatchOutcome::ReturnedR0(u32::from(msg != WM_QUIT)))
}

pub(super) fn peek_message_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(out) = service_message_pump(ctx)? {
        return Ok(out);
    }
    let lp_msg = ctx.arg_u32(0)?;
    let remove_mode = ctx.arg_u32(4)?;
    let count = ctx.kernel.synthetic_message_count;
    let budget = ctx.kernel.synthetic_message_budget;
    if budget > 0 && count >= budget {
        return quit_or_halt(ctx, lp_msg, count, budget, 1);
    }
    let window = ctx.arg_u32(1)?;
    let low = ctx.arg_u32(2)?;
    let high = ctx.arg_u32(3)?;
    if window != 0 || low != 0 || high != 0 {
        return message_queue::peek(ctx, lp_msg, window, low, high, remove_mode);
    }
    // Worker threads see only what was posted to them; an empty queue
    // is a yield back to the main thread, not a window message.
    if let Some(thread_index) = ctx.kernel.current_thread.checked_sub(1) {
        if let Some(result) =
            poll_worker_messages(ctx, thread_index, lp_msg, WorkerRead::Peek(remove_mode))?
        {
            return Ok(result);
        }
        if remove_mode & 2 == 0 {
            if let Some(outcome) = park_worker(ctx, 0)? {
                return Ok(outcome);
            }
        }
    }
    if let Some((hwnd, create_lparam)) = ctx.kernel.pending_create.take() {
        write_retrieved_message(ctx, lp_msg, hwnd, WM_CREATE, 0, create_lparam)?;
        ctx.kernel.synthetic_message_count = count + 1;
        if remove_mode & 1 == 0 {
            ctx.kernel.pending_message = Some((hwnd, WM_CREATE, 0, create_lparam));
        }
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let addressed = match ctx.kernel.pending_message.take().or_else(|| {
        ctx.kernel
            .pending_startup
            .pop_front()
            .map(|(msg, wp, lp)| (FAKE_HWND, msg, wp, lp))
    }) {
        Some(addressed) => addressed,
        // Nothing pending and nothing due: report an empty queue so
        // the guest falls through to its idle / render branch. An
        // empty queue is also the natural scheduling point — the main
        // loop is idle, so let a parked worker (typically the mixer
        // thread) run, and conversely park a worker that has drained
        // its own queue.
        None => match next_peek_message_if_due(ctx, remove_mode & 1 == 0) {
            Some(addressed) => addressed,
            None => {
                if remove_mode & 2 != 0 {
                    return Ok(DispatchOutcome::ReturnedR0(0));
                }
                if let Some(outcome) = park_worker(ctx, 0)? {
                    return Ok(outcome);
                }
                // Peek is a nonblocking observation. Let the first empty
                // readiness query return before a cooperative handoff: a
                // worker can enqueue paint before a caller's immediate second
                // query, starving native show-on-idle dialog loops forever.
                // A repeated empty query still schedules workers; PM_REMOVE
                // keeps its existing immediate handoff and PM_NOYIELD never
                // reaches this branch.
                if remove_mode & 1 == 0 && !ctx.kernel.peek_idle_observed {
                    ctx.kernel.peek_idle_observed = true;
                    return Ok(DispatchOutcome::ReturnedR0(0));
                }
                ctx.kernel.peek_idle_observed = false;
                if let Some(outcome) = resume_worker(ctx, 0)? {
                    return Ok(outcome);
                }
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        },
    };
    write_retrieved_message(
        ctx,
        lp_msg,
        addressed.0,
        addressed.1,
        addressed.2,
        addressed.3,
    )?;
    if remove_mode & 1 == 0 {
        // An invalid region remains pending independently of MSG storage.
        // Caching that generated paint would leave a stale preview after
        // BeginPaint/ValidateRect; explicit and legacy messages still cache.
        if addressed.1 != WM_PAINT
            || !ctx
                .kernel
                .gdi
                .generated_window_paints
                .contains(&addressed.0)
            || !ctx
                .kernel
                .gdi
                .pending_window_updates
                .contains_key(&addressed.0)
        {
            ctx.kernel.pending_message = Some(addressed);
        }
    } else {
        ctx.kernel.synthetic_message_count += 1;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn post_quit_message(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let exit_code = ctx.arg_u32(0)?;
    // WM_QUIT belongs to the caller's queue; it is not a process-wide
    // message budget. Other threads must finish their own cleanup/pumps.
    if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
        if let Some(thread) = ctx.kernel.threads.get_mut(index) {
            thread.messages.push_back((WM_QUIT, exit_code, 0));
        }
    } else {
        ctx.kernel
            .posted_messages
            .push_back((0, WM_QUIT, exit_code, 0));
    }
    log::info!(
        "PostQuitMessage({exit_code}) queued as WM_QUIT for thread {}",
        ctx.kernel.current_thread
    );
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Wait for objects or messages. The legacy and Ex APIs have different
/// argument layouts; neither may report an input event when its queue is empty.
pub(super) fn msg_wait_for_multiple_objects_legacy(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(out) = send_timeout::service(ctx)? {
        return Ok(out);
    }
    let count = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    let all = ctx.arg_u32(2)? != 0;
    let timeout = ctx.arg_u32(3)?;
    let mask = ctx.arg_u32(4)?;
    msg_wait(ctx, count, ptr, timeout, mask, all)
}

pub(super) fn msg_wait_for_multiple_objects(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(out) = send_timeout::service(ctx)? {
        return Ok(out);
    }
    let count = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    let timeout = ctx.arg_u32(2)?;
    let mask = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    if flags & !7 != 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    msg_wait(ctx, count, ptr, timeout, mask, flags & 1 != 0)
}

fn message_wake_class(message: u32) -> u32 {
    match message {
        0x100..=0x109 => 1,
        0x200 => 2,
        0x201..=0x20e => 4,
        WM_PAINT => 0x20,
        0x113 => 0x10,
        _ => 8,
    }
}
/// Readiness inspection never removes a message, consumes an event, or moves
/// a timer deadline. The scheduler and both MsgWait ABIs use this one policy.
pub(super) fn queued_message_ready(
    kernel: &KernelState,
    owner: usize,
    mask: u32,
    now: u64,
) -> bool {
    kernel
        .posted_messages
        .iter()
        .any(|m| posted_message_belongs_to(kernel, m, owner) && message_wake_class(m.1) & mask != 0)
        || (mask & 8 != 0
            && kernel
                .object_handles
                .broadcast_ready(&kernel.window_threads, owner))
        || if owner == 0 {
            kernel
                .pending_message
                .is_some_and(|m| message_wake_class(m.1) & mask != 0)
                || kernel
                    .pending_startup
                    .iter()
                    .any(|m| message_wake_class(m.0) & mask != 0)
        } else {
            kernel.threads.get(owner - 1).is_some_and(|t| {
                t.messages
                    .iter()
                    .any(|m| message_wake_class(m.0) & mask != 0)
            })
        }
        || kernel.pending_input.iter().any(|&e| {
            addressed_input_for_thread(kernel, input_dispatch::user_input(kernel, e), owner)
                .is_some_and(|m| {
                    window_thread(kernel, m.0) == owner && message_wake_class(m.1) & mask != 0
                })
        })
        || (mask & 0x10 != 0
            && kernel
                .timers
                .iter()
                .any(|(k, t)| k.0 == owner && t.1 <= now))
}

fn fail_message_wait(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    ctx.kernel.timed_send.masks.remove(&key);
    ctx.kernel.wait_deadlines.remove(&key);
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(u32::MAX))
}

fn msg_wait(
    ctx: &mut CallCtx<'_>,
    count: u32,
    ptr: u32,
    timeout: u32,
    mask: u32,
    all: bool,
) -> Result<DispatchOutcome, KernelError> {
    if count > 63 || (count != 0 && ptr == 0) {
        return fail_message_wait(ctx, ERROR_INVALID_PARAMETER);
    }
    let raw = if count == 0 {
        Vec::new()
    } else {
        match ctx.cpu.read_mem(ptr, count * 4) {
            Ok(v) => v,
            Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => return Err(error.into()),
            Err(_) => return fail_message_wait(ctx, ERROR_INVALID_PARAMETER),
        }
    };
    let handles: Vec<_> = raw
        .chunks_exact(4)
        .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    if handles.iter().any(|&h| invalid_wait_handle(ctx.kernel, h)) {
        return fail_message_wait(ctx, ERROR_INVALID_HANDLE);
    }
    ctx.kernel.sync_power_notifications();
    crate::shell::service(ctx);
    let owner = ctx.kernel.current_thread;
    if owner == 0 && mask != 0 && ctx.kernel.pending_message.is_none() {
        if let Some(message) = next_message_if_due(ctx) {
            ctx.kernel.pending_message = Some(message);
        }
    }
    let queued = queued_message_ready(ctx.kernel, owner, mask, monotonic_ms());
    if !all {
        if let Some(index) = handles
            .iter()
            .position(|&h| waitable_is_signalled(ctx.kernel, h))
        {
            let result = acquire_wait_signal(ctx.kernel, handles[index]);
            return finish_wait(ctx, result + index as u32);
        }
    }
    if queued
        && (!all
            || handles
                .iter()
                .all(|&h| waitable_is_signalled(ctx.kernel, h)))
    {
        let mut result = count;
        if all {
            for (index, &h) in handles.iter().enumerate() {
                if acquire_wait_signal(ctx.kernel, h) == 0x80 {
                    result = 0x80 + index as u32;
                }
            }
        }
        return finish_wait(ctx, result);
    }
    let key = (owner, ctx.thunk.thunk_va, ctx.cpu.read_reg(ArmReg::Sp)?);
    if timeout == 0 {
        return finish_wait(ctx, 0x102);
    }
    if timeout != u32::MAX {
        let now = monotonic_ms();
        let deadline = *ctx
            .kernel
            .wait_deadlines
            .entry(key)
            .or_insert_with(|| now.saturating_add(timeout as u64));
        if now >= deadline {
            return finish_wait(ctx, 0x102);
        }
    }
    // Reevaluate both the queue and handles after each cooperative handoff.
    // Parking solely on handles would miss a message arriving first.
    if let Some(outcome) = park_worker_and_reevaluate(ctx)? {
        let thread = &mut ctx.kernel.threads[owner - 1];
        thread.parked_wait_handles = handles;
        thread.parked_wait_all = all;
        ctx.kernel.timed_send.masks.insert(key, mask);
        return Ok(outcome);
    }
    if let Some(outcome) = resume_worker_reenter(ctx)? {
        return Ok(outcome);
    }
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

/// A satisfied wait is still a cooperative scheduling boundary. A worker
/// looping on a permanently signalled event must not monopolise the CPU.
/// Save the completed result and continue after the call when it next runs.
fn complete_satisfied_wait(
    ctx: &mut CallCtx<'_>,
    result: u32,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = park_worker(ctx, result)? {
        return Ok(outcome);
    }
    Ok(DispatchOutcome::ReturnedR0(result))
}

pub(super) fn finish_wait(
    ctx: &mut CallCtx<'_>,
    result: u32,
) -> Result<DispatchOutcome, KernelError> {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    ctx.kernel.wait_deadlines.remove(&key);
    ctx.kernel.timed_send.masks.remove(&key);
    complete_satisfied_wait(ctx, result)
}

pub(super) fn block_on_wait(
    ctx: &mut CallCtx<'_>,
    handles: &[u32],
    wait_all: bool,
    timeout: u32,
) -> Result<DispatchOutcome, KernelError> {
    // A zero timeout is a poll; a positive timeout belongs to the entire
    // call, not to each cooperative handoff. Never return a guessed timeout
    // just because the signalling thread yielded before it could signal.
    const INFINITE: u32 = u32::MAX;
    const WAIT_TIMEOUT: u32 = 0x102;
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    if timeout == 0 {
        // This poll has completed; yielding a worker preserves fairness
        // without parking it on an unsignalled object or inventing a delay.
        return finish_wait(ctx, WAIT_TIMEOUT);
    }
    if timeout != INFINITE {
        let now = monotonic_ms();
        let deadline = *ctx
            .kernel
            .wait_deadlines
            .entry(key)
            .or_insert_with(|| now.saturating_add(u64::from(timeout)));
        if now >= deadline {
            return finish_wait(ctx, WAIT_TIMEOUT);
        }
    }
    if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
        if let Some(outcome) = park_worker_and_reevaluate(ctx)? {
            ctx.kernel.threads[index].parked_wait_handles = handles.to_vec();
            ctx.kernel.threads[index].parked_wait_all = wait_all;
            return Ok(outcome);
        }
    }
    if let Some(outcome) = resume_worker_reenter(ctx)? {
        return Ok(outcome);
    }
    // No guest thread can run until a signal or a timeout. Retry the same
    // call after yielding outside the shared execution gate so other
    // processes can run and signal it.
    ctx.kernel.wait_retry_delay = Some(std::time::Duration::from_millis(1));
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

pub(super) fn wait_for_multiple_objects(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_FAILED: u32 = 0xffff_ffff;

    service_mas_audio(ctx.kernel);
    ctx.kernel.sync_power_notifications();
    crate::shell::service(ctx);
    let count = ctx.arg_u32(0)?;
    let handles_ptr = ctx.arg_u32(1)?;
    let wait_all = ctx.arg_u32(2)? != 0;
    let timeout = ctx.arg_u32(3)?;
    if count == 0 || count > 64 || handles_ptr == 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(WAIT_FAILED));
    }

    let raw = match ctx.cpu.read_mem(handles_ptr, count * 4) {
        Ok(raw) => raw,
        Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => return Err(error.into()),
        Err(_) => {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(WAIT_FAILED));
        }
    };
    let handles: Vec<u32> = raw
        .chunks_exact(4)
        .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .collect();
    if handles.len() != count as usize {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(WAIT_FAILED));
    }

    if handles
        .iter()
        .any(|&handle| invalid_wait_handle(ctx.kernel, handle))
    {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(WAIT_FAILED));
    }

    if wait_all {
        let mut objects = Vec::new();
        for &handle in &handles {
            if let Some(object) = handle_object(ctx.kernel, handle) {
                if objects.contains(&object) {
                    set_thread_error(ctx, ERROR_INVALID_PARAMETER);
                    return Ok(DispatchOutcome::ReturnedR0(WAIT_FAILED));
                }
                objects.push(object);
            }
        }
    }

    let ready_index = handles
        .iter()
        .position(|&handle| waitable_is_signalled(ctx.kernel, handle));
    let ready = if wait_all {
        handles
            .iter()
            .all(|&handle| waitable_is_signalled(ctx.kernel, handle))
    } else {
        ready_index.is_some()
    };
    if ready {
        if wait_all {
            let mut result = WAIT_OBJECT_0;
            for (index, &handle) in handles.iter().enumerate() {
                if acquire_wait_signal(ctx.kernel, handle) == 0x80 && result == WAIT_OBJECT_0 {
                    result = 0x80 + index as u32;
                }
            }
            return finish_wait(ctx, result);
        }
        let index = ready_index.expect("ready implies one signalled handle");
        let result = acquire_wait_signal(ctx.kernel, handles[index]);
        return finish_wait(ctx, result + index as u32);
    }
    block_on_wait(ctx, &handles, wait_all, timeout)
}

pub(super) fn register_hot_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::window_aux::{HotKey, HOTKEY_MODIFIERS, MAX_HOTKEYS};
    let (window, id, modifiers, key) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    let thread = ctx.kernel.current_thread;
    if window != 0 && ctx.kernel.window_threads.get(&window).copied() != Some(thread) {
        set_thread_error(ctx, 1400);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if key == 0 || key > 255 || modifiers & !u32::from(HOTKEY_MODIFIERS) != 0 {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let registration = HotKey {
        window,
        thread,
        id,
        modifiers: modifiers as u16,
        key: key as u16,
    };
    let hotkeys = &mut ctx.kernel.window_aux.hotkeys;
    if hotkeys.iter().any(|entry| {
        entry.chord() == registration.chord()
            || (entry.window, entry.thread, entry.id) == (window, thread, id)
    }) {
        set_thread_error(ctx, 1409); // ERROR_HOTKEY_ALREADY_REGISTERED
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if hotkeys.len() >= MAX_HOTKEYS {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    hotkeys.push(registration);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn unregister_hot_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (window, id) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let thread = ctx.kernel.current_thread;
    let aux = &mut ctx.kernel.window_aux;
    let Some(index) = aux
        .hotkeys
        .iter()
        .position(|key| (key.window, key.thread, key.id) == (window, thread, id))
    else {
        set_thread_error(ctx, 1419); // ERROR_HOTKEY_NOT_REGISTERED
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let removed = aux.hotkeys.remove(index);
    aux.held_hotkeys.retain(|_, key| *key != removed);
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `UINT RegisterWindowMessageW(LPCWSTR name)`
///
/// The contract is that the same string always maps to the same ID and
/// two different strings never share one, system-wide. A constant made
/// the first half true and the second half false, which matters to any
/// guest that registers more than one: Ball Busters registers eight
/// Gizmondo shell messages — card, USB, call, battery and so on — and
/// routes them by comparing the incoming `msg` against each stored ID in
/// turn, so with every ID equal the first comparison answered for all
/// eight and the game acted on the wrong event.
///
/// Derived from the name by hash rather than from a table, so the ID is
/// stable across runs and across processes without any state to keep.
/// `RegisterWindowMessage` IDs live in the `0xC000..=0xFFFF` string
/// atom range.
pub(super) fn register_window_message_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let name_p = ctx.arg_u32(0)?;
    let name = if name_p == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&read_wstr(ctx, name_p, 260).unwrap_or_default())
    };
    if name.is_empty() {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // FNV-1a over the name, folded into the atom range. Registered
    // message names are compared case-sensitively by Windows, so hash
    // the string as given.
    let id = registered_window_message_id(&name);
    ctx.kernel.battery_alerts.register(&name, id);
    log::debug!("RegisterWindowMessageW({name:?}) -> 0x{id:04x}");
    Ok(DispatchOutcome::ReturnedR0(id))
}

pub(crate) fn registered_window_message_id(name: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    0xC000 + (hash % 0x4000)
}

// Both pumps must yield to callbacks in the same order. Message filtering
// and wait policy begin only after every service has declined the call.
fn service_message_pump(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    if let Some(out) = keyboard_hook::service(ctx)? {
        return Ok(Some(out));
    }
    if let Some(out) = crate::ce_api_sets::legacy_shel::service(ctx)? {
        return Ok(Some(out));
    }
    if let Some(out) = crate::ce_file_changes::service(ctx)? {
        return Ok(Some(out));
    }
    if let Some(out) = crate::wininet::service(ctx)? {
        return Ok(Some(out));
    }
    if let Some(out) = send_timeout::service(ctx)? {
        return Ok(Some(out));
    }
    ctx.kernel.sync_power_notifications();
    ctx.kernel
        .object_handles
        .pump_broadcasts(&mut ctx.kernel.posted_messages);
    crate::ce_database::pump_notifications(ctx.kernel, ctx.cpu)?;
    crate::shell::service(ctx);
    // A real driver retires wave buffers on its own thread; the
    // message pump is our equivalent "time has passed" hook, so do it
    // before handing the guest its next message.
    service_wave_out(ctx)?;
    let thunk_va = ctx.thunk.thunk_va;
    if let Some(outcome) = wave_out_enter_callback(ctx, thunk_va)? {
        return Ok(Some(outcome));
    }
    // Publish retained GAPI pixels at the next event-loop boundary, after
    // wave_out_enter_callback has restored the original call on reentry.
    // Mini Kayak copies scanlines from WM_TIMER without GXEndDraw/Sleep.
    if let Some(outcome) = crate::gx::publish_held_framebuffer(ctx)? {
        return Ok(Some(outcome));
    }
    Ok(None)
}

fn get_worker_message(
    ctx: &mut CallCtx<'_>,
    thread_index: usize,
    lp_msg: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let wait_key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    ctx.kernel.wait_deadlines.remove(&wait_key);
    if let Some(result) = poll_worker_messages(ctx, thread_index, lp_msg, WorkerRead::Get)? {
        return Ok(Some(result));
    }
    // GetMessageW blocks with lpMsg still live. Re-entering the thunk
    // must preserve r0-r3; otherwise r0 becomes NULL and the queued
    // message is consumed into address 0 when the worker wakes.
    if let Some(next) = ctx
        .kernel
        .timers
        .iter()
        .filter(|(key, _)| key.0 == ctx.kernel.current_thread)
        .map(|(_, timer)| timer.1)
        .min()
    {
        ctx.kernel.wait_deadlines.insert(wait_key, next);
        if let Some(thread) = ctx.kernel.threads.get_mut(thread_index) {
            thread.sleep_until_ms = next;
        }
    }
    if ctx
        .kernel
        .internet
        .pending_notification(ctx.kernel.current_thread)
    {
        if let Some(outcome) = park_worker_for_retry(ctx, monotonic_ms().saturating_add(5))? {
            return Ok(Some(outcome));
        }
    }
    park_worker_and_reevaluate(ctx)
}

#[derive(Clone, Copy)]
enum WorkerRead {
    Get,
    Peek(u32),
}

// Keep the priority order identical across both APIs. Get defers posted
// paints behind input and reports WM_QUIT as false. Peek can retain a message.
fn poll_worker_messages(
    ctx: &mut CallCtx<'_>,
    thread_index: usize,
    lp_msg: u32,
    read: WorkerRead,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let blocking = matches!(read, WorkerRead::Get);
    let remove = match read {
        WorkerRead::Get => true,
        WorkerRead::Peek(flags) => flags & 1 != 0,
    };
    let posted = if blocking {
        take_posted_message(ctx)
    } else {
        let index = ctx
            .kernel
            .posted_messages
            .iter()
            .position(|m| posted_message_belongs_to(ctx.kernel, m, ctx.kernel.current_thread));
        index.map(|i| {
            if remove {
                take_posted_message_at(ctx.kernel, i).unwrap()
            } else {
                ctx.kernel.posted_messages[i]
            }
        })
    };
    let queued = posted.or_else(|| {
        let queued = ctx.kernel.threads.get_mut(thread_index).and_then(|thread| {
            if remove {
                thread.messages.pop_front()
            } else {
                thread.messages.front().copied()
            }
        });
        queued.map(|(msg, wp, lp)| (0, msg, wp, lp))
    });
    if let Some((hwnd, msg, wp, lp)) = queued {
        write_retrieved_message(ctx, lp_msg, hwnd, msg, wp, lp)?;
        return Ok(Some(DispatchOutcome::ReturnedR0(u32::from(
            !blocking || msg != WM_QUIT,
        ))));
    }
    if let Some(message @ (hwnd, msg, wp, lp)) = next_host_input_message(ctx) {
        if !remove {
            ctx.kernel.posted_messages.push_front(message);
        }
        write_retrieved_message(ctx, lp_msg, hwnd, msg, wp, lp)?;
        return Ok(Some(DispatchOutcome::ReturnedR0(1)));
    }
    if let Some((hwnd, msg, wp, lp)) = invalidated_window_paint(ctx, 0, 0, 0) {
        write_retrieved_message(ctx, lp_msg, hwnd, msg, wp, lp)?;
        return Ok(Some(DispatchOutcome::ReturnedR0(1)));
    }
    if let Some((hwnd, msg, wp, lp)) = timer_message_if_due(ctx, remove) {
        write_retrieved_message(ctx, lp_msg, hwnd, msg, wp, lp)?;
        // A timer may be due every time the pump runs. Yield at the
        // completed GetMessage boundary, with the MSG and BOOL intact,
        // instead of waiting for an empty queue that may never occur.
        if blocking && monotonic_ms() >= ctx.kernel.worker_preempt_after_ms {
            if let Some(outcome) = park_worker(ctx, 1)? {
                return Ok(Some(outcome));
            }
        }
        return Ok(Some(DispatchOutcome::ReturnedR0(1)));
    }
    Ok(None)
}

#[cfg(test)]
mod callback_contract_tests {
    use super::*;
    use pocket_cpu::{stub::StubCpu, Cpu};

    #[test]
    fn full_and_current_stack_restores_differ_only_in_stack_ownership() {
        let mut cpu = StubCpu::new();
        let saved = GuestCallFrame {
            args: [4, 3, 2, 1],
            sp: 0x2000,
            lr: 0x1235,
        };
        for restore_stack in [false, true] {
            cpu.write_reg(ArmReg::Sp, 0x1f00).unwrap();
            prepare_window_callback(&mut cpu, 0x3000, [0; 4]).unwrap();
            if restore_stack {
                saved.restore(&mut cpu).unwrap();
            } else {
                saved.restore_on_current_stack(&mut cpu).unwrap();
            }
            let actual = GuestCallFrame::capture(&mut cpu).unwrap();
            assert_eq!(actual.args, saved.args);
            assert_eq!(actual.lr, saved.lr);
            assert_eq!(actual.sp, if restore_stack { saved.sp } else { 0x1f00 });
        }
    }

    #[test]
    fn nested_callbacks_unwind_in_order_and_return_the_result_in_r0() {
        let mut cpu = StubCpu::new();
        cpu.write_reg(ArmReg::Sp, 0x2000).unwrap();
        prepare_window_callback(&mut cpu, 0x1000, [10, 20, 30, 40]).unwrap();
        let outer = GuestCallFrame::capture(&mut cpu).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x1fc0).unwrap();
        prepare_window_callback(&mut cpu, 0x1010, [1, 2, 3, 4]).unwrap();
        let inner = GuestCallFrame::capture(&mut cpu).unwrap();
        prepare_window_callback(&mut cpu, 0x1020, [99, 0, 0, 0]).unwrap();
        inner.restore_preserving_r0(&mut cpu).unwrap();
        let current = GuestCallFrame::capture(&mut cpu).unwrap();
        assert_eq!(
            (current.args, current.lr, current.sp),
            ([99, 2, 3, 4], 0x1010, 0x1fc0)
        );
        outer.restore_preserving_r0(&mut cpu).unwrap();
        let current = GuestCallFrame::capture(&mut cpu).unwrap();
        assert_eq!(
            (current.args, current.lr, current.sp),
            ([99, 20, 30, 40], 0x1000, 0x2000)
        );
    }

    #[test]
    fn message_dispatch_restores_the_original_result_and_nonvolatile_registers() {
        let mut cpu = StubCpu::new();
        prepare_window_callback(&mut cpu, 0x1000, [1, 2, 3, 4]).unwrap();
        cpu.write_reg(ArmReg::R11, 123).unwrap();
        let frame = pocket_kernel::DispatchMessageFrame::capture(&mut cpu, 42).unwrap();
        cpu.write_reg(ArmReg::R0, 99).unwrap();
        cpu.write_reg(ArmReg::R11, 0).unwrap();
        frame.restore(&mut cpu).unwrap();
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 1);
        assert_eq!(cpu.read_reg(ArmReg::R11).unwrap(), 123);
    }
}
