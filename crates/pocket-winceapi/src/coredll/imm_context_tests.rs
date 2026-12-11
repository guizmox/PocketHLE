use super::tests::{dummy_thunk, fresh_kernel};
use super::*;
use pocket_cpu::stub::StubCpu;

#[test]
fn detach_restore_is_per_window_and_context_is_per_thread() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    for (hwnd, owner) in [(FAKE_HWND, 0), (FAKE_DIALOG_HWND, 0), (0xdead0010, 1)] {
        kernel.window_procs.insert(hwnd, 0x10000);
        kernel.window_threads.insert(hwnd, owner);
    }
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let default = imm_default_context(ctx.kernel, FAKE_HWND).unwrap();
    assert_eq!(
        imm_default_context(ctx.kernel, FAKE_DIALOG_HWND),
        Some(default)
    );
    assert_ne!(imm_default_context(ctx.kernel, 0xdead0010), Some(default));
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    assert_eq!(
        imm_get_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(default)
    );
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        imm_associate_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(default)
    );
    assert_eq!(
        imm_get_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        imm_associate_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.cpu.write_reg(ArmReg::R0, FAKE_DIALOG_HWND).unwrap();
    assert_eq!(
        imm_get_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(default)
    );
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, default).unwrap();
    assert_eq!(
        imm_associate_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        imm_get_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(default)
    );
    assert_eq!(
        imm_release_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        imm_get_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(default)
    );
    // CE rejects arbitrary HIMCs; failure must not alter the association.
    ctx.cpu.write_reg(ArmReg::R1, default + 1).unwrap();
    assert_eq!(
        imm_associate_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        imm_get_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(default)
    );
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        imm_associate_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(!ctx.kernel.window_input_contexts.contains_key(&0));
    discard_window_metadata(&mut ctx, &FAKE_HWND).unwrap();
    assert!(!ctx.kernel.window_input_contexts.contains_key(&FAKE_HWND));
    assert_eq!(imm_default_context(ctx.kernel, FAKE_HWND), None);
    ctx.kernel.window_procs.insert(FAKE_HWND, 0x10000);
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    assert_eq!(
        imm_get_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(default)
    );
}
