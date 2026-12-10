//! Native CE6 Explorer registers its desktop/taskbar with GWES during startup.
//! They remain guest windows; registration does not rewrite their parent or style.
use super::*;

pub(super) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", "RegisterDesktop", desktop);
    d.register_handler("coredll.dll", "RegisterTaskBar", taskbar);
    d.register_handler("coredll.dll", "RegisterTaskBarEx", taskbar_ex);
    d.register_handler("coredll.dll", "SignalStarted", signal_started);
    d.register_handler("coredll.dll", "SystemStarted", system_started);
}

fn system_started(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};

    let services = ctx
        .kernel
        .object_handles
        .services
        .legacy_system_services(ctx.kernel.object_handles.process_id())
        .map_err(|_| KernelError::SharedState("CE startup service metadata"))?;
    let pending = Frame::pending(ctx, WINCE)?;
    if services.is_empty() && !pending {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    let result = (|| {
        let next = if pending { frame.phase(ctx)? } else { 32 };
        for (&id, &target) in services.range(..next).rev() {
            if crate::guest_memory::access(ctx, target & !1, 2, Prot::EXEC)? {
                // PSL_NOTIFY_SYSTEM_STARTED, with no process or thread payload.
                return frame.call(ctx, id, target, [5, 0, 0, 0]).map(Some);
            }
        }
        Ok(None)
    })();
    match result {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => frame.finish(ctx, 0),
        Err(error) => {
            frame.finish(ctx, 0)?;
            Err(error)
        }
    }
}

fn valid(ctx: &mut CallCtx<'_>, hwnd: u32) -> bool {
    if hwnd == 0
        || ctx.kernel.window_classes.contains_key(&hwnd)
            && ctx
                .kernel
                .window_styles
                .get(&hwnd)
                .is_none_or(|s| s.0 & 0x4000_0000 == 0)
    {
        true
    } else {
        set_thread_error(ctx, 1400);
        false
    }
}

fn desktop(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    if !valid(ctx, hwnd) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.kernel.shell_registration.desktop = (hwnd != 0).then_some(hwnd);
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn taskbar(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let on_top = ctx
        .kernel
        .native_window_screen_rect(hwnd)
        .is_some_and(|r| r.1 == 0);
    set_taskbar(ctx, hwnd, on_top)
}
fn taskbar_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let on_top = ctx.arg_u32(1)? != 0;
    set_taskbar(ctx, hwnd, on_top)
}
fn set_taskbar(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    on_top: bool,
) -> Result<DispatchOutcome, KernelError> {
    if !valid(ctx, hwnd) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.kernel.shell_registration.taskbar = (hwnd != 0).then_some((hwnd, on_top));
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn signal_started(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    if ctx.kernel.shell_registration.started.len() >= 1024
        && !ctx.kernel.shell_registration.started.contains(&id)
    {
        return Err(KernelError::Dispatch(
            "Shell startup identifiers exceeded their limit".into(),
        ));
    }
    ctx.kernel.shell_registration.started.insert(id);
    Ok(DispatchOutcome::ReturnedR0(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};

    #[test]
    fn legacy_system_started_broadcasts_to_registered_psl_methods_in_order() {
        use crate::mfc::tests::{drive_with, framework_setup};
        use pocket_cpu::Cpu;
        use pocket_pe::ImportBinding;
        let (mut cpu, mut k, mut d) = framework_setup();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::EXEC)
            .unwrap();
        for (id, name, address) in [(21, *b"SHEL", 0x6000), (20, *b"W32A", 0x6100)] {
            let handle = k
                .object_handles
                .create_api_set(name, vec![address], vec![0], 32)
                .unwrap();
            k.object_handles.register_api_set(handle, id).unwrap();
        }
        let before = k.heap.free_bytes();
        let mut calls = Vec::new();
        let outcome = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            pocket_kernel::Thunk {
                thunk_va: 0x7000_2540,
                iat_va: 0,
                dll: "coredll.dll".into(),
                binding: ImportBinding::Name("SystemStarted".into()),
                friendly_name: None,
            },
            12,
            |pc, cpu, _, _| {
                assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 5);
                assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 0);
                assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 0);
                calls.push(pc);
                0
            },
        );
        assert_eq!(calls, [0x6000, 0x6100]);
        assert_eq!(outcome, 0);
        assert_eq!(k.heap.free_bytes(), before);
    }

    #[test]
    fn native_shell_windows_are_registered_without_reparenting_and_released_on_destroy() {
        let (mut cpu, mut k, mut d) = setup();
        k.window_aux.classic.enabled = true;
        k.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
        k.window_classes.insert(0x201, "Native desktop".into());
        k.window_rects.insert(0x201, (0, 0, 320, 220));
        k.window_styles.insert(0x201, (0x10000000, 0));
        k.window_parents.insert(0x201, FAKE_DESKTOP_HWND);
        k.window_classes.insert(0x202, "Native taskbar".into());
        k.window_rects.insert(0x202, (0, 220, 320, 20));
        k.window_styles.insert(0x202, (0x90000000, 0));
        k.window_parents.insert(0x202, FAKE_DESKTOP_HWND);
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetDesktopWindow",
                &[]
            ),
            DispatchOutcome::ReturnedR0(FAKE_DESKTOP_HWND)
        );
        assert!(!k.is_desktop_window(0x201));
        assert!(k.pocket_pc_taskbar_visible());
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RegisterDesktop",
                &[0x201]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(k.is_desktop_window(0x201));
        assert_eq!(k.window_parents[&0x201], FAKE_DESKTOP_HWND);
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetDesktopWindow",
                &[]
            ),
            DispatchOutcome::ReturnedR0(0x201)
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RegisterTaskBar",
                &[0x202]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(k.shell_registration.taskbar, Some((0x202, false)));
        assert!(!k.pocket_pc_taskbar_visible());
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RegisterTaskBarEx",
                &[0xbad, 1]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(k.shell_registration.taskbar, Some((0x202, false)));
        k.shell_registration.remove(0x202);
        k.window_classes.remove(&0x202);
        assert!(k.shell_registration.taskbar.is_none());
        assert!(k.pocket_pc_taskbar_visible());
        k.shell_registration.remove(0x201);
        k.window_classes.remove(&0x201);
        assert!(k.shell_registration.desktop.is_none());
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetDesktopWindow",
                &[]
            ),
            DispatchOutcome::ReturnedR0(FAKE_DESKTOP_HWND)
        );
    }
}
