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
        ("SetLocalTime", set_time),
        ("SetSystemTime", set_time),
    ] {
        d.register_handler("coredll.dll", n, h);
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
