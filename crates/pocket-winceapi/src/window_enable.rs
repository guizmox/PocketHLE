//! Window enable transitions share native state, synchronous callbacks and guest frames.
use crate::guest_callbacks::{self, Frame, WINCE};
use crate::{CallCtx, WinCeDispatcher};
use pocket_kernel::{DispatchOutcome, KernelError, KernelState};
const WS_DISABLED: u32 = 0x08000000;
const PREVIOUS: u32 = 0;
const ENABLED: u32 = 1;
const LOST_FOCUS: u32 = 2;
const CAPTURED: u32 = 3;
pub(crate) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", "EnableWindow", enable);
}
pub(crate) fn locally_enabled(kernel: &KernelState, hwnd: u32) -> bool {
    if let Some(c) = kernel.controls.get(hwnd) {
        c.enabled
    } else if let Some(&(style, _)) = kernel.window_styles.get(&hwnd) {
        style & WS_DISABLED == 0
    } else {
        crate::coredll::window_exists(kernel, hwnd)
    }
}
pub(crate) fn input_enabled(kernel: &KernelState, mut hwnd: u32) -> bool {
    for _ in 0..128 {
        if hwnd == 0 {
            return true;
        }
        if !locally_enabled(kernel, hwnd) {
            return false;
        }
        if let Some(c) = kernel.controls.get(hwnd) {
            hwnd = c.parent;
        } else if kernel
            .window_styles
            .get(&hwnd)
            .is_some_and(|s| s.0 & 0x40000000 != 0)
        {
            hwnd = kernel.window_parents.get(&hwnd).copied().unwrap_or(0);
        } else {
            return true;
        }
    }
    false
}
fn call(
    ctx: &mut CallCtx<'_>,
    f: &Frame,
    phase: u32,
    name: &str,
    args: &[u32],
) -> Result<DispatchOutcome, KernelError> {
    let target = guest_callbacks::service(ctx, name)?;
    f.call_args(ctx, phase, target, args)
}
fn notify(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let hwnd = f.arg(ctx, 0)?;
    let enabled = f.get(ctx, ENABLED)?;
    if !crate::coredll::window_exists(ctx.kernel, hwnd) {
        let previous = f.get(ctx, PREVIOUS)?;
        return f.finish(ctx, previous);
    }
    call(ctx, &f, 3, "SendMessageW", &[hwnd, 0x0a, enabled, 0])
}
fn after_cancel(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let focus = f.get(ctx, LOST_FOCUS)?;
    if focus != 0 && crate::coredll::window_exists(ctx.kernel, focus) {
        return call(ctx, &f, 2, "SendMessageW", &[focus, 8, 0, 0]);
    }
    notify(ctx, f)
}
pub(crate) fn enable(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !Frame::pending(ctx, WINCE)? {
        if let Some(outcome) = crate::coredll::send_timeout::enable_on_owner(ctx)? {
            return Ok(outcome);
        }
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let f = Frame::enter(ctx, WINCE, owner)?;
    let hwnd = f.arg(ctx, 0)?;
    if !f.fresh {
        return match f.phase(ctx)? {
            1 if f.get(ctx, CAPTURED)? != 0 => {
                let capture = f.get(ctx, CAPTURED)?;
                if ctx
                    .kernel
                    .controls
                    .pointer_capture
                    .get(&ctx.kernel.current_thread)
                    == Some(&capture)
                {
                    return call(ctx, &f, 4, "ReleaseCapture", &[]);
                }
                after_cancel(ctx, f)
            }
            1 | 4 => after_cancel(ctx, f),
            2 => notify(ctx, f),
            3 => {
                let previous = f.get(ctx, PREVIOUS)?;
                f.finish(ctx, previous)
            }
            _ => Err(KernelError::Dispatch(
                "Invalid window-enable continuation".into(),
            )),
        };
    }
    if !crate::coredll::window_exists(ctx.kernel, hwnd) {
        crate::coredll::set_thread_error(ctx, 1400);
        return f.finish(ctx, 0);
    }
    let enabled = f.arg(ctx, 1)? != 0;
    let was_enabled = locally_enabled(ctx.kernel, hwnd);
    let previous = u32::from(!was_enabled);
    if enabled == was_enabled {
        return f.finish(ctx, previous);
    }
    f.set(ctx, PREVIOUS, previous)?;
    f.set(ctx, ENABLED, u32::from(enabled))?;
    let style = ctx.kernel.window_styles.entry(hwnd).or_insert((0, 0));
    if enabled {
        style.0 &= !WS_DISABLED;
    } else {
        style.0 |= WS_DISABLED;
    }
    if let Some(control) = ctx.kernel.controls.get_mut(hwnd) {
        control.enabled = enabled;
        if enabled {
            control.style &= !WS_DISABLED;
        } else {
            control.style |= WS_DISABLED;
        }
    }
    if enabled {
        crate::coredll::repaint_controls(ctx);
        return notify(ctx, f);
    }
    let controls: Vec<_> = ctx
        .kernel
        .controls
        .window_handles()
        .filter(|h| crate::coredll::focus_belongs_to_window(ctx.kernel, *h, hwnd))
        .collect();
    for control in controls {
        ctx.kernel.controls.cancel_input(control);
    }
    let capture = ctx
        .kernel
        .controls
        .pointer_capture
        .get(&ctx.kernel.current_thread)
        .copied()
        .unwrap_or(0);
    if capture != 0 && crate::coredll::focus_belongs_to_window(ctx.kernel, capture, hwnd) {
        f.set(ctx, CAPTURED, capture)?;
    }
    let focus = ctx.kernel.controls.focus;
    if focus != 0 && crate::coredll::focus_belongs_to_window(ctx.kernel, focus, hwnd) {
        f.set(ctx, LOST_FOCUS, focus)?;
        crate::coredll::set_focus_value(ctx, 0)?;
    }
    crate::coredll::repaint_controls(ctx);
    call(ctx, &f, 1, "SendMessageW", &[hwnd, 0x1f, 0, 0])
}

#[cfg(test)]
mod tests {
    use crate::mfc::drive;
    use crate::mfc::tests::framework_setup;
    use pocket_cpu::{regs::ArmReg, Cpu};
    use pocket_kernel::Thunk;
    use pocket_pe::ImportBinding;
    fn entry() -> Thunk {
        Thunk {
            thunk_va: 0x70000000,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: ImportBinding::Name("EnableWindow".into()),
            friendly_name: None,
        }
    }
    #[test]
    fn foreign_enable_runs_on_the_window_thread_and_survives_a_checkpoint() {
        use crate::mfc::tests::drive_with;
        use crate::CallCtx;
        use pocket_kernel::{DispatchOutcome, GuestThread};
        use pocket_snapshot::fields::{FieldSet, Plan};
        let (mut cpu, mut k, mut d) = framework_setup();
        k.window_rects.insert(0x111, (0, 0, 100, 100));
        k.window_classes.insert(0x111, "Native UI".into());
        k.window_styles.insert(0x111, (0x10000000, 0));
        k.window_procs.insert(0x111, 0x6100);
        k.window_threads.insert(0x111, 1);
        k.threads.push(GuestThread::new(
            0x6100, 0, 0x9000, 0x1000, 0x6200, 0, 0xdead7c00, [0; 17],
        ));
        cpu.write_arg(0, 0x111).unwrap();
        cpu.write_arg(1, 0).unwrap();
        let thunk = entry();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &thunk,
        };
        assert_eq!(
            super::enable(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(thunk.thunk_va)
        );
        let saved = ctx.kernel.capture_snapshot().unwrap();
        let mut archive = Vec::new();
        Plan::new(&saved).unwrap().write(&mut archive).unwrap();
        pocket_kernel::KernelSnapshot::read_archive(&mut archive.as_slice())
            .unwrap()
            .restore(ctx.kernel)
            .unwrap();
        assert_eq!(k.timed_send.pending.len(), 1);
        assert_eq!(k.timed_send.pending[0].recipient, 1);
        assert_eq!(
            k.timed_send.pending[0].operation,
            pocket_kernel::timed_send::Operation::EnableWindow
        );
        assert_eq!(k.window_threads.get(&0x111), Some(&1));
        assert_eq!(k.window_procs.get(&0x111), Some(&0x6100));
        assert!(super::locally_enabled(&k, 0x111));
        k.current_thread = 1;
        let mut receiver = entry();
        receiver.thunk_va += 32;
        receiver.binding = ImportBinding::Name("PeekMessageW".into());
        for (i, value) in [0x1800, 0, 0, 0, 1].into_iter().enumerate() {
            if i < 4 {
                cpu.write_arg(i as u8, value).unwrap();
            } else {
                let sp = cpu.read_reg(ArmReg::Sp).unwrap();
                cpu.write_mem(sp + (i as u32 - 4) * 4, &value.to_le_bytes())
                    .unwrap();
            }
        }
        k.posted_messages.push_back((0x111, 0x8001, 0, 0));
        let mut messages = Vec::new();
        drive_with(&mut cpu, &mut k, &mut d, receiver, 1024, |pc, cpu, k, _| {
            assert_eq!(pc, 0x6100, "unexpected jump after {messages:?}");
            assert_eq!(k.current_thread, 1);
            messages.push(cpu.read_arg(1).unwrap());
            0
        });
        assert_eq!(
            messages,
            [0x1f, 0xa],
            "pending={:?} callbacks={:?}",
            k.timed_send.pending,
            k.timed_send.callbacks
        );
        k.current_thread = 0;
        cpu.write_arg(0, 0x111).unwrap();
        cpu.write_arg(1, 0).unwrap();
        assert_eq!(
            drive_with(&mut cpu, &mut k, &mut d, thunk, 256, |_, _, _, _| panic!(
                "Sender must not execute the receiver's procedure"
            )),
            0
        );
        assert!(!super::locally_enabled(&k, 0x111));
        assert!(k.timed_send.pending.is_empty());
        assert!(k.timed_send.callbacks.is_empty());
    }

    #[test]
    fn modal_owner_without_a_procedure_never_enters_another_windows_dispatcher() {
        let (mut cpu, mut k, mut d) = framework_setup();
        let owner = super::super::coredll::FAKE_HWND;
        k.wnd_proc = 0x6200;
        k.window_classes.insert(7, "Dialog".into());
        k.window_styles.insert(7, (0x10000000, 0));
        k.window_procs.insert(7, 0x6100);
        k.window_parents.insert(7, owner);
        let baseline = k.heap.free_bytes();
        for (enabled, previous) in [(0, 0), (1, 1)] {
            cpu.write_arg(0, owner).unwrap();
            cpu.write_arg(1, enabled).unwrap();
            assert_eq!(
                drive(&mut cpu, &mut k, &mut d, entry(), |pc, _| {
                    panic!("Unbound modal owner entered guest procedure {pc:x}")
                }),
                previous
            );
            assert_eq!(super::locally_enabled(&k, owner), enabled != 0);
            assert!(super::locally_enabled(&k, 7));
            assert_eq!(k.heap.free_bytes(), baseline);
            assert!(!k.window_procs.contains_key(&owner));
        }
        // The dialog still receives its own synchronous notifications rather
        // than inheriting the process's most recently registered procedure.
        cpu.write_arg(0, 7).unwrap();
        cpu.write_arg(1, 0).unwrap();
        let mut messages = Vec::new();
        drive(&mut cpu, &mut k, &mut d, entry(), |pc, cpu| {
            assert_eq!(pc, 0x6100);
            assert_eq!(cpu.read_arg(0).unwrap(), 7);
            messages.push(cpu.read_arg(1).unwrap());
            0
        });
        assert_eq!(messages, [0x1f, 0xa]);
        assert_eq!(k.heap.free_bytes(), baseline);
    }

    #[test]
    fn send_and_dispatch_keep_legacy_single_window_routing_without_claiming_unknown_windows() {
        use crate::bluetooth::tests::call;
        use pocket_kernel::DispatchOutcome;
        let (mut cpu, mut k, mut d) = framework_setup();
        let owner = super::super::coredll::FAKE_HWND;
        k.wnd_proc = 0x6200;
        assert!(matches!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SendMessageW",
                &[owner, 10, 1, 0]
            ),
            DispatchOutcome::JumpTo(0x6200)
        ));
        k.window_procs.insert(7, 0x6100);
        for hwnd in [owner, 0xdead1004] {
            assert!(matches!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "SendMessageW",
                    &[hwnd, 10, 1, 0]
                ),
                DispatchOutcome::ReturnedR0(0)
            ));
            for (offset, value) in [(0, hwnd), (4, 10), (8, 1), (12, 0)] {
                cpu.write_mem(0x1800 + offset, &value.to_le_bytes())
                    .unwrap();
            }
            assert!(matches!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "DispatchMessageW",
                    &[0x1800]
                ),
                DispatchOutcome::ReturnedR0(0)
            ));
        }
    }

    #[test]
    fn enable_transitions_send_synchronously_return_previous_disabled_state_and_release_frames() {
        let (mut cpu, mut k, mut d) = framework_setup();
        k.window_classes.insert(7, "Window".into());
        k.window_styles.insert(7, (0, 0));
        k.window_procs.insert(7, 0x6100);
        k.window_threads.insert(7, 0);
        let baseline = k.heap.free_bytes();
        assert_eq!(pocket_kernel::Dispatcher::constant_for(&d, &entry()), None);
        for (enabled, expected, messages) in
            [(0, 0, vec![0x1f, 0xa]), (0, 1, vec![]), (1, 1, vec![0xa])]
        {
            cpu.write_arg(0, 7).unwrap();
            cpu.write_arg(1, enabled).unwrap();
            let mut seen = Vec::new();
            assert_eq!(
                drive(&mut cpu, &mut k, &mut d, entry(), |pc, cpu| {
                    assert_eq!(pc, 0x6100);
                    assert_eq!(cpu.read_arg(0).unwrap(), 7);
                    let message = cpu.read_arg(1).unwrap();
                    seen.push(message);
                    if message == 0xa {
                        assert_eq!(cpu.read_arg(2).unwrap(), enabled);
                    }
                    123
                }),
                expected
            );
            assert_eq!(seen, messages);
            assert_eq!(super::locally_enabled(&k, 7), enabled != 0);
            assert_eq!(k.heap.free_bytes(), baseline);
            assert!(!k.dynamic_exports[&1]
                .keys()
                .any(|key| key.starts_with("__PocketHLE_WinCE_Frame:")));
            assert!(!k.dynamic_exports[&1].contains_key("__PocketHLE_MFC_ModuleState"));
        }
    }
    #[test]
    fn disabled_parent_blocks_child_input_but_keeps_owned_popups_and_local_bits_independent() {
        let (_, mut k, _) = framework_setup();
        k.window_classes.insert(7, "Root".into());
        k.window_styles.insert(7, (0x08000000, 0));
        let child = k.controls.create(
            7,
            pocket_kernel::controls::ControlClass::Button,
            10,
            "Child".into(),
            0x50000000,
            0,
            0,
            40,
            20,
        );
        k.window_classes.insert(8, "Popup".into());
        k.window_styles.insert(8, (0x80000000, 0));
        k.window_parents.insert(8, 7);
        assert!(super::locally_enabled(&k, child));
        assert!(!super::input_enabled(&k, child));
        assert!(super::input_enabled(&k, 8));
        k.window_styles.get_mut(&7).unwrap().0 = 0;
        assert!(super::input_enabled(&k, child));
    }
    #[test]
    fn disabling_a_parent_clears_descendant_focus_and_notifies_focus_loss_before_enable() {
        let (mut cpu, mut k, mut d) = framework_setup();
        k.window_classes.insert(7, "Root".into());
        k.window_styles.insert(7, (0, 0));
        k.window_procs.insert(7, 0x6100);
        let child = k.controls.create(
            7,
            pocket_kernel::controls::ControlClass::Edit,
            10,
            "Text".into(),
            0x50000000,
            0,
            0,
            40,
            20,
        );
        k.window_procs.insert(child, 0x6200);
        k.controls.focus = child;
        cpu.write_reg(ArmReg::R0, 7).unwrap();
        cpu.write_reg(ArmReg::R1, 0).unwrap();
        let mut messages = Vec::new();
        assert_eq!(
            drive(&mut cpu, &mut k, &mut d, entry(), |pc, cpu| {
                let msg = cpu.read_arg(1).unwrap();
                messages.push((pc, msg));
                0
            }),
            0
        );
        assert_eq!(messages, [(0x6100, 0x1f), (0x6200, 8), (0x6100, 0xa)]);
        assert_eq!(k.controls.focus, 0);
        assert!(k.controls.get(child).unwrap().enabled);
    }
}
