//! Enumerate the actual shared HLE input method through the WinCE callback ABI.
use crate::{
    guest_callbacks::{self, Frame, WINCE},
    CallCtx, WinCeDispatcher,
};
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};
const KEYBOARD: [u8; 16] = [
    0x67, 0x96, 0x42, 0x42, 0x04, 0xae, 0xd0, 0x11, 0xa4, 0xf8, 0, 0xaa, 0, 0xa7, 0x49, 0xb9,
];
pub fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", "SipEnumIM", enumerate);
    d.register_handler("coredll.dll", "SipGetCurrentIM", current);
    d.register_handler("coredll.dll", "SipSetCurrentIM", select);
    d.register_handler("coredll.dll", "SipStatus", status);
    d.register_handler(
        "coredll.dll",
        "SipSetDefaultRect",
        crate::shell_keyboard::sip_default_rect,
    );
}
fn fail(ctx: &mut CallCtx<'_>, e: u32, v: u32) -> Result<DispatchOutcome, KernelError> {
    crate::coredll::set_thread_error(ctx, e);
    Ok(DispatchOutcome::ReturnedR0(v))
}
fn status(_: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn current(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if !crate::guest_memory::access(ctx, p, 16, Prot::WRITE)? {
        return fail(ctx, 87, 0);
    }
    ctx.cpu.write_mem(p, &KEYBOARD)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn select(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if !crate::guest_memory::access(ctx, p, 16, Prot::READ)? {
        return fail(ctx, 87, 0);
    }
    if ctx.cpu.read_mem(p, 16)? != KEYBOARD {
        return fail(ctx, 1168, 0);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn enumerate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pending = Frame::pending(ctx, WINCE)?;
    if !pending {
        let callback = ctx.arg_u32(0)?;
        if !crate::guest_memory::access(ctx, callback & !1, 2, Prot::EXEC)? {
            return fail(ctx, 87, u32::MAX);
        }
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let f = Frame::enter(ctx, WINCE, owner)?;
    if !f.fresh {
        return f.finish(ctx, 1);
    }
    let callback = f.arg(ctx, 0)?;
    let scratch = match crate::coredll::do_alloc(ctx, 536)? {
        DispatchOutcome::ReturnedR0(p) if p != 0 => p,
        _ => {
            crate::coredll::set_thread_error(ctx, 8);
            return f.finish(ctx, u32::MAX);
        }
    };
    if let Err(e) = f.own(ctx, scratch) {
        ctx.kernel.heap.free(scratch);
        return Err(e);
    }
    let mut bytes = [0u8; 536];
    for (i, u) in "Keyboard".encode_utf16().enumerate() {
        bytes[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
    }
    bytes[520..].copy_from_slice(&KEYBOARD);
    ctx.cpu.write_mem(scratch, &bytes)?;
    f.call(ctx, 1, callback, [scratch, 0, 0, 0])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "unicorn-tests")]
    use pocket_cpu::regs::ArmReg;
    use pocket_cpu::Cpu;
    use pocket_kernel::Dispatcher;
    use pocket_kernel::Thunk;
    use pocket_pe::ImportBinding;
    fn thunk(name: &str, va: u32) -> Thunk {
        Thunk {
            thunk_va: va,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: ImportBinding::Name(name.into()),
            friendly_name: None,
        }
    }
    #[test]
    fn invalid_callback_does_not_allocate_or_publish_a_frame() {
        let (mut cpu, mut k, mut d) = crate::bluetooth::tests::setup();
        let before = k.heap.free_bytes();
        for p in [0, 0xfffffff8, 0x5000] {
            assert_eq!(
                crate::bluetooth::tests::call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "SipEnumIM",
                    &[p]
                ),
                DispatchOutcome::ReturnedR0(u32::MAX)
            );
        }
        assert_eq!(k.heap.free_bytes(), before);
    }
    #[test]
    fn forced_thread_exit_reclaims_sip_frame_and_scratch_before_unmapping_stack() {
        let (mut cpu, mut k, mut d) = crate::mfc::tests::framework_setup();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::EXEC)
            .unwrap();
        cpu.map_region(0x800000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        let before = k.heap.free_bytes();
        cpu.write_arg(0, 0x6000).unwrap();
        assert_eq!(
            d.dispatch(&mut cpu, &thunk("SipEnumIM", 0x70000000), &mut k)
                .unwrap(),
            DispatchOutcome::JumpTo(0x6000)
        );
        k.main_thread.stack_region = Some((0x800000, 0x1000));
        k.main_thread.exit_code = Some(0);
        k.reclaim_finished_stacks(&mut cpu).unwrap();
        assert_eq!(k.heap.free_bytes(), before);
        assert!(k
            .dynamic_exports
            .values()
            .all(|e| e.keys().all(|n| !n.starts_with(WINCE.root))));
        assert!(k.main_thread.stack_region.is_none());
    }
    #[cfg(feature = "unicorn-tests")]
    #[test]
    fn sip_callback_cold_restores_through_common_frames_and_releases_scratch() {
        use pocket_cpu::{unicorn::UnicornCpu, StopReason};
        use pocket_snapshot::fields::{FieldSet, Plan};
        let (_, mut k, mut d) = crate::mfc::tests::framework_setup();
        k.heap = pocket_kernel::Heap::new(0x50000000, 0x10000);
        let mut cpu = UnicornCpu::new().unwrap();
        cpu.map_region(0x1000, 0x6000, Prot::ALL).unwrap();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(
            0x6000,
            &[0xe3a00000u32, 0xe12fff1e]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let continuation = k.dynamic_exports[&1][WINCE.continue_name];
        cpu.map_region(continuation & !0xfff, 0x1000, Prot::ALL)
            .unwrap();
        cpu.add_code_hook(continuation).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x4000).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1234).unwrap();
        cpu.write_arg(0, 0x6000).unwrap();
        let entry = thunk("SipEnumIM", 0x70000000);
        let before = k.heap.free_bytes();
        assert_eq!(
            d.dispatch(&mut cpu, &entry, &mut k).unwrap(),
            DispatchOutcome::JumpTo(0x6000)
        );
        let scratch = cpu.read_reg(ArmReg::R0).unwrap();
        assert_eq!(cpu.read_mem(scratch + 520, 16).unwrap(), KEYBOARD);
        k.shell_keyboard.update_sip_rect([20, 120, 220, 220]);
        let saved = k.capture_snapshot().unwrap();
        let mut records = Vec::new();
        Plan::new(&saved).unwrap().write(&mut records).unwrap();
        let memory = serde_json::to_vec(&cpu.capture_arm_memory().unwrap()).unwrap();
        let regs = [
            ArmReg::R0,
            ArmReg::R1,
            ArmReg::R2,
            ArmReg::R3,
            ArmReg::R4,
            ArmReg::R5,
            ArmReg::R6,
            ArmReg::R7,
            ArmReg::R8,
            ArmReg::R9,
            ArmReg::R10,
            ArmReg::R11,
            ArmReg::R12,
            ArmReg::Sp,
            ArmReg::Lr,
            ArmReg::Pc,
            ArmReg::Cpsr,
        ];
        let values = regs.map(|r| cpu.read_reg(r).unwrap());
        drop(saved);
        drop(k);
        drop(cpu);
        let (_, mut k, mut d) = crate::mfc::tests::framework_setup();
        pocket_kernel::KernelSnapshot::read_archive(&mut records.as_slice())
            .unwrap()
            .restore(&mut k)
            .unwrap();
        assert_eq!(
            k.shell_keyboard.default_sip_rect(),
            Some([20, 120, 220, 220])
        );
        let mut cpu = UnicornCpu::new().unwrap();
        cpu.restore_arm_memory(
            serde_json::from_slice(&memory).unwrap(),
            k.heap.image_page_budget(),
        )
        .unwrap();
        for (r, v) in regs.into_iter().zip(values) {
            cpu.write_reg(r, v).unwrap();
        }
        cpu.add_code_hook(continuation).unwrap();
        assert_eq!(
            cpu.run_until_hook(0x6000, 64).unwrap(),
            StopReason::Hook(continuation)
        );
        assert_eq!(
            d.dispatch(&mut cpu, &thunk(WINCE.continue_name, continuation), &mut k)
                .unwrap(),
            DispatchOutcome::JumpTo(entry.thunk_va)
        );
        assert_eq!(
            d.dispatch(&mut cpu, &entry, &mut k).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(k.heap.free_bytes(), before);
        assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x1234);
    }
}
