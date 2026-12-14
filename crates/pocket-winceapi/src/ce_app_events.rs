//! Device notifications use the existing process-launch and named-event services.
use crate::{CallCtx, Handler, WinCeDispatcher};
use pocket_kernel::{DispatchOutcome, KernelError};
fn fail(ctx: &mut CallCtx<'_>, e: u32) -> Result<DispatchOutcome, KernelError> {
    crate::coredll::set_thread_error(ctx, e);
    Ok(DispatchOutcome::ReturnedR0(0))
}
pub fn register(d: &mut WinCeDispatcher) {
    for (n, h) in [
        ("CeRunAppAtEvent", subscribe as Handler),
        ("CeEventHasOccurred", emit),
        ("CeHandleAppNotifications", acknowledge),
        ("PegHandleAppNotifications", acknowledge),
        ("CeGetUserNotificationHandles", user_notification_handles),
        ("CeSetUserNotification", set_user_notification),
        ("PegSetUserNotification", set_user_notification),
        ("CeClearUserNotification", clear_user_notification),
        ("PegClearUserNotification", clear_user_notification),
        ("SetLocalTime", set_time),
        ("SetSystemTime", set_time),
    ] {
        d.register_handler("coredll.dll", n, h);
    }
}
fn application(ctx: &mut CallCtx<'_>, index: u8) -> Result<Option<String>, KernelError> {
    let pointer = ctx.arg_u32(index)?;
    Ok(crate::guest_memory::text(ctx, pointer, 1025)?.filter(|s| !s.is_empty()))
}

fn acknowledge(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(app) = application(ctx, 0)? else {
        return fail(ctx, 87);
    };
    match ctx
        .kernel
        .object_handles
        .services
        .acknowledge_user_alerts(&app)
    {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(error) => fail(ctx, error),
    }
}

fn user_notification_handles(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let buffer = ctx.arg_u32(0)?;
    let capacity = ctx.arg_u32(1)?;
    let needed = ctx.arg_u32(2)?;
    if !crate::guest_memory::access(ctx, needed, 4, pocket_cpu::Prot::WRITE)? {
        return fail(ctx, 87);
    }
    let handles = match ctx.kernel.object_handles.services.user_alert_handles() {
        Ok(handles) => handles,
        Err(error) => return fail(ctx, error),
    };
    // cHandles counts 32-bit handles, not bytes. Never size a host allocation
    // from guest capacity. The service limits the number of registered alerts.
    let count = handles.len() as u32;
    ctx.cpu.write_mem(needed, &count.to_le_bytes())?;
    if capacity < count {
        return fail(ctx, 122);
    }
    if count != 0 {
        if !crate::guest_memory::access(ctx, buffer, count * 4, pocket_cpu::Prot::WRITE)? {
            return fail(ctx, 87);
        }
        let bytes: Vec<_> = handles.into_iter().flat_map(u32::to_le_bytes).collect();
        ctx.cpu.write_mem(buffer, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn set_user_notification(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let Some(app) = application(ctx, 1)? else {
        return fail(ctx, 87);
    };
    let time = ctx.arg_u32(2)?;
    let options = ctx.arg_u32(3)?;
    if !crate::guest_memory::access(ctx, time, 16, pocket_cpu::Prot::READ)?
        || (options != 0 && !crate::guest_memory::access(ctx, options, 24, pocket_cpu::Prot::READ)?)
    {
        return fail(ctx, 87);
    }
    // The persistent record can be acknowledged by the application. Device
    // sound, LED, vibration and shell annunciator output require providers.
    if options != 0 && ctx.cpu.read_u32_le(options)? != 0 {
        return fail(ctx, 50);
    }
    let bytes = ctx.cpu.read_mem(time, 16)?;
    let st = std::array::from_fn(|i| u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
    let Some(deadline) = crate::datetime::checked_filetime(st) else {
        return fail(ctx, 87);
    };
    match ctx
        .kernel
        .object_handles
        .services
        .set_user_alert(handle, app, deadline)
    {
        Ok(handle) => Ok(DispatchOutcome::ReturnedR0(handle)),
        Err(error) => fail(ctx, error),
    }
}

fn clear_user_notification(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    match ctx.kernel.object_handles.services.clear_user_alert(handle) {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(error) => fail(ctx, error),
    }
}
fn subscribe(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let event = ctx.arg_u32(1)?;
    let Some(name) = crate::guest_memory::text(ctx, p, 1025)? else {
        return fail(ctx, 87);
    };
    if event != 0
        && !ctx.kernel.process_launch_enabled
        && pocket_kernel::ce_services::Context::named_event(&name.replace('/', "\\")).is_none()
    {
        return fail(ctx, 50);
    }
    match ctx
        .kernel
        .object_handles
        .services
        .register_event(name, event)
    {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(e) => fail(ctx, e),
    }
}
fn emit(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let event = ctx.arg_u32(0)?;
    let suffix = ctx.arg_u32(1)?;
    let suffix = if suffix == 0 {
        String::new()
    } else {
        let Some(s) = crate::guest_memory::text(ctx, suffix, 1025)? else {
            return fail(ctx, 87);
        };
        s
    };
    match ctx
        .kernel
        .object_handles
        .services
        .emit_with_suffix(event, &suffix)
    {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(e) => fail(ctx, e),
    }
}
fn set_time(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if !crate::guest_memory::access(ctx, p, 16, pocket_cpu::Prot::READ)? {
        return fail(ctx, 87);
    }
    let bytes = ctx.cpu.read_mem(p, 16)?;
    let st = std::array::from_fn(|i| u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
    let Some(time) = crate::datetime::checked_filetime(st) else {
        return fail(ctx, 87);
    };
    match ctx.kernel.object_handles.services.set_filetime(time) {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(e) => fail(ctx, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    fn wide(cpu: &mut dyn Cpu, p: u32, s: &str) {
        cpu.write_mem(
            p,
            &s.encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }
    #[test]
    fn notification_handles_support_count_queries_and_clear() {
        let (mut cpu, mut k, mut d) = setup();
        let service = k.object_handles.services.clone();
        macro_rules! query {
            ($ptr:expr, $capacity:expr, $out:expr, $expected:expr) => {
                assert_eq!(
                    call(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "coredll.dll",
                        "#1353",
                        &[$ptr, $capacity, $out]
                    ),
                    DispatchOutcome::ReturnedR0($expected)
                )
            };
        }
        cpu.write_mem(0x1100, &[0xff; 4]).unwrap();
        query!(0, 0, 0x1100, 1);
        assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 0);
        let a = service.set_user_alert(0, "a.exe".into(), 1).unwrap();
        let b = service.set_user_alert(0, "b.exe".into(), 2).unwrap();
        query!(0, 0, 0x1100, 0);
        assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 2);
        cpu.write_mem(0x1200, &[0xaa; 8]).unwrap();
        query!(0x1200, 1, 0x1100, 0);
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0xaaaaaaaa);
        query!(0x1200, 2, 0x1100, 1);
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), a);
        assert_eq!(cpu.read_u32_le(0x1204).unwrap(), b);
        service.clear_user_alert(a).unwrap();
        query!(0x1200, 2, 0x1100, 1);
        assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 1);
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), b);
        query!(0, 2, 0x1100, 0);
        query!(0x1200, 2, 0, 0);
    }

    #[test]
    fn clock_notifications_use_the_shared_launcher_and_restore_pending_requests() {
        let (mut cpu, mut k, mut d) = setup();
        k.process_launch_enabled = true;
        wide(&mut cpu, 0x1000, "\\Windows\\shell.exe");
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "CeRunAppAtEvent",
                &[0x1000, 1]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        let (_, child) = k.object_handles.new_child().unwrap();
        cpu.write_mem(
            0x1100,
            &[1969u16, 12, 3, 31, 12, 0, 0, 0]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SetLocalTime",
                &[0x1100]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetLocalTime",
            &[0x1200],
        );
        assert_eq!(
            cpu.read_mem(0x1200, 12).unwrap(),
            cpu.read_mem(0x1100, 12).unwrap()
        );
        assert!(child.services.has_notifications());
        assert_eq!(
            child.services.pending_event().unwrap().unwrap().1,
            "AppRunAfterTimeChange"
        );
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "coredll.dll", "time", &[0]),
            DispatchOutcome::ReturnedR0((-43200i32) as u32)
        );
    }
    #[test]
    fn named_notifications_work_without_process_launch_and_keep_unrelated_input() {
        let (mut cpu, mut k, mut d) = setup();
        wide(&mut cpu, 0x1000, r"\\.\Notifications\NamedEvents\Changed");
        wide(&mut cpu, 0x1100, "Changed");
        let DispatchOutcome::ReturnedR0(h) = call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "CreateEventW",
            &[0, 1, 0, 0x1100],
        ) else {
            panic!()
        };
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "CeRunAppAtEvent",
                &[0x1000, 1]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "CeEventHasOccurred",
            &[1, 0],
        );
        assert!(k.take_process_launch().is_none());
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "WaitForSingleObject",
                &[h, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
    }
}
