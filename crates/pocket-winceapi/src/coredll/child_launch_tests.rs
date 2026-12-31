//! Exercise the guest calls in a controlled order, without host sleeps.
use super::super::tests::{arm_launch_image, dummy_thunk, fresh_kernel, scanf_cpu};
use super::super::*;
use pocket_cpu::Cpu;

const INFO: u32 = 0x2000;
const STACK: u32 = 0x9000;

fn invoke(
    ctx: &mut CallCtx<'_>,
    handler: crate::Handler,
    first: u32,
    second: u32,
) -> DispatchOutcome {
    ctx.cpu.write_reg(ArmReg::R0, first).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, second).unwrap();
    handler(ctx).unwrap()
}

#[test]
fn startup_gate_and_guest_suspension_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("child.exe"), arm_launch_image()).unwrap();
    for flags in [0, CREATE_SUSPENDED] {
        let mut kernel = fresh_kernel();
        kernel.vfs.mount_read_only("\\Apps\\", dir.path());
        kernel.launches.enable();
        let mut cpu = scanf_cpu();
        let thunk = dummy_thunk();
        write_wide_str(&mut cpu, 0x1000, 100, "\\Apps\\child.exe").unwrap();
        cpu.write_mem(STACK + 4, &flags.to_le_bytes()).unwrap();
        cpu.write_mem(STACK + 20, &INFO.to_le_bytes()).unwrap();
        cpu.write_mem(INFO, &[0xa5; 16]).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            invoke(&mut ctx, create_process_w, 0x1000, 0),
            DispatchOutcome::JumpTo(thunk.thunk_va)
        );
        let launch = ctx.kernel.launches.take_pending().unwrap();
        let handle = launch.process_handle;
        let child = ctx.kernel.object_handles.child(handle).unwrap();
        assert!(!child.start_allowed());
        assert_eq!(ctx.cpu.read_mem(INFO, 16).unwrap(), [0xa5; 16]);
        assert!(ctx.kernel.object_handles.get(handle).is_none());
        ctx.kernel
            .launches
            .reply(launch.call_key.unwrap(), Ok(handle));
        // No child CPU is running. The parent can still finish the call.
        assert_eq!(
            create_process_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(child.start_allowed());
        assert!(ctx.kernel.wait_retry_delay.is_none());
        assert_eq!(
            ctx.cpu.read_u32_le(INFO + 12).unwrap(),
            child.thread_id(0).unwrap()
        );
        assert_eq!(
            invoke(&mut ctx, wait_for_single_object, handle, 0),
            DispatchOutcome::ReturnedR0(0x102)
        );
        assert_eq!(
            invoke(&mut ctx, resume_thread, handle + 1, 0),
            DispatchOutcome::ReturnedR0(u32::from(flags == CREATE_SUSPENDED))
        );
        assert_eq!(
            invoke(&mut ctx, resume_thread, handle + 1, 0),
            DispatchOutcome::ReturnedR0(0)
        );
    }
}

#[test]
fn immediate_wait_observes_thread_exit_before_process_teardown() {
    let mut kernel = fresh_kernel();
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let (handle, child) = kernel.object_handles.new_child().unwrap();
    child.hold_start();
    child.defer_process_exit();
    kernel
        .launches
        .reply((0, thunk.thunk_va, STACK), Ok(handle));
    cpu.write_mem(STACK + 20, &INFO.to_le_bytes()).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        create_process_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    child.set_exit(Some(0), 42);
    child.set_exit(None, 42);
    assert_eq!(
        invoke(&mut ctx, wait_for_single_object, handle + 1, 0),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        invoke(&mut ctx, wait_for_single_object, handle, 0),
        DispatchOutcome::ReturnedR0(0x102)
    );
    assert_eq!(
        invoke(&mut ctx, get_exit_code_thread, handle + 1, INFO),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_u32_le(INFO).unwrap(), 42);
    for expected in [259, 42] {
        if expected == 42 {
            child.complete_process_exit(42);
            child.mark_inactive();
            assert_eq!(
                invoke(&mut ctx, wait_for_single_object, handle, 0),
                DispatchOutcome::ReturnedR0(0)
            );
        }
        assert_eq!(
            invoke(&mut ctx, get_exit_code_process, handle, INFO),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.cpu.read_u32_le(INFO).unwrap(), expected);
    }
}

#[test]
fn bad_reply_or_loader_error_does_not_publish_handles() {
    let thunk = dummy_thunk();
    for (reply, error) in [(Err(193), 193), (Ok(77), ERROR_INVALID_HANDLE)] {
        let mut kernel = fresh_kernel();
        let mut cpu = scanf_cpu();
        cpu.write_mem(STACK + 20, &INFO.to_le_bytes()).unwrap();
        cpu.write_mem(INFO, &[0xa5; 16]).unwrap();
        kernel.launches.reply((0, thunk.thunk_va, STACK), reply);
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            create_process_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(ctx.kernel.recorded_error(0), Some(error));
        assert!(ctx.kernel.launches.replies().is_empty());
        assert!(ctx.kernel.child_processes.is_empty());
        assert_eq!(ctx.cpu.read_mem(INFO, 16).unwrap(), [0xa5; 16]);
    }
}

#[test]
fn failed_publication_cancels_the_held_child_on_every_return_path() {
    let thunk = dummy_thunk();
    for (shell, sp, output) in [
        (true, STACK, 0x4ffc),
        (false, STACK, 0x4ffc),
        (false, u32::MAX - 4, INFO),
        (false, STACK, 0x10000),
    ] {
        let mut kernel = fresh_kernel();
        let mut cpu = scanf_cpu();
        let (handle, child) = kernel.object_handles.new_child().unwrap();
        child.hold_start();
        kernel.launches.reply((0, thunk.thunk_va, sp), Ok(handle));
        cpu.write_reg(ArmReg::Sp, sp).unwrap();
        cpu.write_reg(ArmReg::R0, output).unwrap();
        cpu.write_mem(STACK + 20, &output.to_le_bytes()).unwrap();
        cpu.write_mem(0x4ffc, &[0xa5; 4]).unwrap();
        if output == 0x10000 {
            crate::guest_memory::map_unfunded_page(&mut cpu, output);
        }
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let result = if shell {
            shell_execute::execute(&mut ctx)
        } else {
            create_process_w(&mut ctx)
        };
        if output == 0x10000 {
            assert!(matches!(
                result,
                Err(KernelError::Cpu(
                    pocket_cpu::CpuError::ImageOutOfMemory { .. }
                ))
            ));
        } else {
            assert_eq!(result.unwrap(), DispatchOutcome::ReturnedR0(0));
            assert_eq!(ctx.kernel.recorded_error(0), Some(ERROR_INVALID_PARAMETER));
        }
        assert!(child.start_allowed());
        assert_eq!(child.take_process_termination(), Some(0xc0000001));
        assert!(ctx.kernel.launches.replies().is_empty());
        assert!(ctx.kernel.child_processes.is_empty());
        assert!(ctx.kernel.object_handles.get(handle).is_none());
        assert!(ctx.kernel.object_handles.get(handle + 1).is_none());
        assert_eq!(ctx.cpu.read_mem(0x4ffc, 4).unwrap(), [0xa5; 4]);
    }
}

#[test]
fn already_exited_child_remains_queryable_when_parent_consumes_reply() {
    let mut kernel = fresh_kernel();
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let (handle, child) = kernel.object_handles.new_child().unwrap();
    // A service launcher can release the child before returning its reply.
    child.set_exit(Some(0), 17);
    child.complete_process_exit(23);
    child.mark_inactive();
    kernel
        .launches
        .reply((0, thunk.thunk_va, STACK), Ok(handle));
    cpu.write_mem(STACK + 20, &INFO.to_le_bytes()).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        create_process_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    for (target, query, expected) in [
        (handle, get_exit_code_process as crate::Handler, 23),
        (handle + 1, get_exit_code_thread as crate::Handler, 17),
    ] {
        assert_eq!(
            invoke(&mut ctx, wait_for_single_object, target, 0),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            invoke(&mut ctx, query, target, INFO),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.cpu.read_u32_le(INFO).unwrap(), expected);
    }
}

#[test]
fn invalid_command_line_cannot_launch_a_truncated_command() {
    let mut kernel = fresh_kernel();
    kernel.launches.enable();
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    write_wide_str(&mut cpu, 0x1000, 100, "\\Apps\\child.exe").unwrap();
    cpu.write_mem(0x2000, &[0x41; 2048]).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        invoke(&mut ctx, create_process_w, 0x1000, 0x2000),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.recorded_error(0), Some(ERROR_INVALID_PARAMETER));
    assert!(ctx.kernel.launches.pending().is_none());
}
