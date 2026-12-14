//! WinCE cooperative fibers use the existing call-context and heap services.
use super::*;
use crate::Handler;
use pocket_kernel::fibers::{Context, Fiber, Stack, IDENTITY_BYTES, LIMIT};

pub(super) fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("ConvertThreadToFiber", convert as Handler),
        ("CreateFiber", create as Handler),
        ("GetCurrentFiber", current as Handler),
        ("GetFiberData", data as Handler),
        ("SwitchToFiber", switch as Handler),
        ("DeleteFiber", delete as Handler),
        ("__fiber_return", returned as Handler),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
}
fn failed(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn identity(ctx: &mut CallCtx<'_>, parameter: u32) -> Result<u32, KernelError> {
    if ctx.kernel.fibers.objects.len() >= LIMIT {
        return Ok(0);
    }
    let pointer = ctx.kernel.heap.alloc(IDENTITY_BYTES).unwrap_or(0);
    if pointer == 0 {
        return Ok(0);
    }
    if let Err(error) = ctx.cpu.write_mem(
        pointer,
        &[parameter.to_le_bytes(), 0u32.to_le_bytes()].concat(),
    ) {
        ctx.kernel.heap.free(pointer);
        return Err(error.into());
    }
    Ok(pointer)
}
fn convert(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.cpu.arch() != pocket_cpu::Arch::Arm {
        return failed(ctx, 50);
    }
    let thread = ctx.kernel.current_thread;
    if ctx.kernel.fibers.active.contains_key(&thread) {
        return failed(ctx, 1280);
    }
    let parameter = ctx.arg_u32(0)?;
    let pointer = identity(ctx, parameter)?;
    if pointer == 0 {
        return failed(ctx, 8);
    }
    // The converted fiber now owns the original thread stack. Moving the lease
    // allows migration and keeps ExitThread from releasing an inactive fiber.
    let stack = if thread == 0 {
        ctx.kernel
            .main_thread
            .stack_region
            .take()
            .map(|(base, size)| Stack::Mapping { base, size })
    } else {
        ctx.kernel
            .threads
            .get_mut(thread - 1)
            .and_then(|thread| thread.stack_region.take())
            .map(|(base, size, private)| {
                if private {
                    Stack::Arena { base, size }
                } else {
                    Stack::Mapping { base, size }
                }
            })
    };
    ctx.kernel.fibers.objects.insert(
        pointer,
        Fiber {
            parameter,
            context: None,
            stack,
        },
    );
    ctx.kernel.fibers.active.insert(thread, pointer);
    log::debug!("Converted thread {thread} to fiber {pointer:#010x}");
    Ok(DispatchOutcome::ReturnedR0(pointer))
}
fn current(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel
            .fibers
            .active
            .get(&ctx.kernel.current_thread)
            .copied()
            .unwrap_or(0),
    ))
}
fn data(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let parameter = ctx
        .kernel
        .fibers
        .active
        .get(&ctx.kernel.current_thread)
        .and_then(|pointer| ctx.kernel.fibers.objects.get(pointer))
        .map_or(0, |fiber| fiber.parameter);
    Ok(DispatchOutcome::ReturnedR0(parameter))
}
fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.cpu.arch() != pocket_cpu::Arch::Arm {
        return failed(ctx, 50);
    }
    let (size, entry, parameter) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    if entry == 0
        || (entry & 1 == 0 && entry & 3 != 0)
        || ctx
            .cpu
            .check_guest_access(entry & !1, 2, Prot::EXEC)
            .is_err()
    {
        return failed(ctx, 87);
    }
    let returned = crate::guest_callbacks::service(ctx, "__fiber_return")?;
    let status = ctx.cpu.read_reg(ArmReg::Cpsr)?;
    let pointer = identity(ctx, parameter)?;
    if pointer == 0 {
        return failed(ctx, 8);
    }
    let size = if size == 0 {
        ctx.kernel.fibers.default_stack_size
    } else {
        size
    };
    let stack = match pocket_kernel::fibers::allocate_stack(&mut ctx.kernel.heap, ctx.cpu, size) {
        Ok(Some(stack)) => stack,
        Ok(None) => {
            ctx.kernel.heap.free(pointer);
            return failed(ctx, 8);
        }
        Err(error) => {
            ctx.kernel.heap.free(pointer);
            return Err(error);
        }
    };
    let (base, bytes) = stack.bounds();
    let mut registers = [0; 17];
    registers[0] = parameter;
    registers[13] = (base + bytes - 16) & !7;
    registers[14] = returned;
    registers[15] = entry & !1;
    registers[16] = (status & !0x20) | ((entry & 1) << 5);
    ctx.kernel.fibers.objects.insert(
        pointer,
        Fiber {
            parameter,
            stack: Some(stack),
            context: Some(Context {
                registers,
                fpscr: 0,
                nonvolatile_vfp: [0; 8],
            }),
        },
    );
    log::debug!("Created fiber {pointer:#010x} entry={entry:#010x} stack={base:#010x}+{bytes:#x}");
    Ok(DispatchOutcome::ReturnedR0(pointer))
}
fn switch(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.cpu.arch() != pocket_cpu::Arch::Arm {
        return failed(ctx, 50);
    }
    let target = ctx.arg_u32(0)?;
    let thread = ctx.kernel.current_thread;
    let Some(&source) = ctx.kernel.fibers.active.get(&thread) else {
        return failed(ctx, 1281);
    };
    if source == target
        || ctx
            .kernel
            .fibers
            .active
            .values()
            .any(|&value| value == target)
    {
        return failed(ctx, 87);
    }
    let Some(next) = ctx
        .kernel
        .fibers
        .objects
        .get(&target)
        .and_then(|fiber| fiber.context.as_ref())
        .cloned()
    else {
        return failed(ctx, 87);
    };
    let mut registers = read_guest_regs(ctx.cpu)?;
    let caller = registers[14];
    registers[15] = caller & !1;
    registers[16] = (registers[16] & !0x20) | ((caller & 1) << 5);
    let context = Context {
        registers,
        fpscr: ctx.cpu.read_fpscr()?,
        nonvolatile_vfp: ctx.cpu.read_nonvolatile_vfp()?,
    };
    log::trace!(
        "Switch fiber {source:#010x} -> {target:#010x} thread={thread} pc={:#010x} sp={:#010x}",
        next.registers[15],
        next.registers[13]
    );
    write_guest_regs(ctx.cpu, &next.registers)?;
    ctx.cpu.write_fpscr(next.fpscr)?;
    ctx.cpu.write_nonvolatile_vfp(&next.nonvolatile_vfp)?;
    ctx.kernel.fibers.objects.get_mut(&source).unwrap().context = Some(context);
    ctx.kernel.fibers.objects.get_mut(&target).unwrap().context = None;
    ctx.kernel.fibers.active.insert(thread, target);
    Ok(DispatchOutcome::JumpTo(guest_resume_pc(
        ctx.cpu,
        &next.registers,
    )))
}
fn delete(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if !ctx.kernel.fibers.objects.contains_key(&pointer) {
        return failed(ctx, 87);
    }
    if ctx.kernel.fibers.active.get(&ctx.kernel.current_thread) == Some(&pointer) {
        return returned(ctx);
    }
    if ctx
        .kernel
        .fibers
        .active
        .values()
        .any(|&value| value == pointer)
    {
        return failed(ctx, 87);
    }
    ctx.kernel
        .fibers
        .delete(&mut ctx.kernel.heap, ctx.cpu, pointer)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn returned(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.cpu.write_reg(ArmReg::R0, 0)?;
    exit_thread(ctx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bluetooth::tests::call, mfc::tests::framework_setup};
    use pocket_cpu::{stub::StubCpu, Cpu};
    fn value(result: DispatchOutcome) -> u32 {
        match result {
            DispatchOutcome::ReturnedR0(value) => value,
            other => panic!("{other:?}"),
        }
    }
    fn fixture() -> (StubCpu, KernelState, WinCeDispatcher) {
        let (mut cpu, mut kernel, dispatcher) = framework_setup();
        cpu.map_region(0x50010000, 0x80000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::EXEC)
            .unwrap();
        kernel.heap = pocket_kernel::Heap::new(0x50000000, 0x90000);
        (cpu, kernel, dispatcher)
    }
    fn invoke(
        cpu: &mut StubCpu,
        kernel: &mut KernelState,
        dispatcher: &mut WinCeDispatcher,
        name: &str,
        args: &[u32],
    ) -> DispatchOutcome {
        call(cpu, kernel, dispatcher, "coredll.dll", name, args)
    }
    #[test]
    fn fibers_preserve_arm_thumb_stack_registers_fp_and_thread_identity() {
        let (mut cpu, mut kernel, mut dispatcher) = fixture();
        let free = kernel.heap.free_bytes();
        let root = value(invoke(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "ConvertThreadToFiber",
            &[0x12345678],
        ));
        assert_ne!(root, 0);
        assert_eq!(cpu.read_u32_le(root).unwrap(), 0x12345678);
        assert_eq!(
            value(invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "GetFiberData",
                &[]
            )),
            0x12345678
        );
        assert_eq!(
            value(invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ConvertThreadToFiber",
                &[0]
            )),
            0
        );
        assert_eq!(kernel.recorded_error(0), Some(1280));
        let baseline = kernel.heap.free_bytes();
        let child = value(invoke(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "CreateFiber",
            &[0x2000, 0x6001, 0xdeadbeef],
        ));
        assert_ne!(child, 0);
        cpu.write_reg(ArmReg::R4, 0xabcd).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1801).unwrap();
        cpu.write_fpscr(0x02000000).unwrap();
        cpu.write_nonvolatile_vfp(&[9; 8]).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "SwitchToFiber",
                &[child]
            ),
            DispatchOutcome::JumpTo(0x6001)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0xdeadbeef);
        assert_ne!(cpu.read_reg(ArmReg::Cpsr).unwrap() & 0x20, 0);
        assert_eq!(cpu.read_fpscr().unwrap(), 0);
        assert_eq!(cpu.read_nonvolatile_vfp().unwrap(), [0; 8]);
        let child_sp = cpu.read_reg(ArmReg::Sp).unwrap();
        cpu.write_reg(ArmReg::R4, 0xface).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x6009).unwrap();
        cpu.write_fpscr(0x01000000).unwrap();
        cpu.write_nonvolatile_vfp(&[17; 8]).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "SwitchToFiber",
                &[root]
            ),
            DispatchOutcome::JumpTo(0x1801)
        );
        assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), 0x4000);
        assert_eq!(cpu.read_reg(ArmReg::R4).unwrap(), 0xabcd);
        assert_eq!(cpu.read_fpscr().unwrap(), 0x02000000);
        assert_eq!(cpu.read_nonvolatile_vfp().unwrap(), [9; 8]);
        assert_eq!(kernel.current_thread, 0);
        let bytes = serde_json::to_vec(&kernel.fibers).unwrap();
        kernel.fibers = serde_json::from_slice(&bytes).unwrap();
        assert!(kernel
            .fibers
            .validate(&kernel.heap.capture_snapshot(), &kernel.capture_schedule())
            .is_ok());
        cpu.write_reg(ArmReg::Lr, 0x1800).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "SwitchToFiber",
                &[child]
            ),
            DispatchOutcome::JumpTo(0x6009)
        );
        assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), child_sp);
        assert_eq!(cpu.read_reg(ArmReg::R4).unwrap(), 0xface);
        assert_eq!(cpu.read_nonvolatile_vfp().unwrap(), [17; 8]);
        cpu.write_reg(ArmReg::Lr, 0x6010).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "SwitchToFiber",
                &[root]
            ),
            DispatchOutcome::JumpTo(0x1800)
        );
        invoke(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "DeleteFiber",
            &[child],
        );
        assert_eq!(kernel.heap.free_bytes(), baseline);
        kernel.main_thread.exit_code = Some(0);
        kernel.reclaim_finished_stacks(&mut cpu).unwrap();
        assert!(kernel.fibers.objects.is_empty());
        assert_eq!(kernel.heap.free_bytes(), free);
    }
    #[test]
    fn fiber_migration_keeps_tls_on_the_running_thread_and_rejects_active_targets() {
        let (mut cpu, mut kernel, mut dispatcher) = fixture();
        let root = value(invoke(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "ConvertThreadToFiber",
            &[1],
        ));
        let child = value(invoke(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "CreateFiber",
            &[0x1000, 0x6000, 2],
        ));
        kernel.threads.push(pocket_kernel::GuestThread::new(
            0x6000, 0, 0x5000, 0x1000, 0, 0, 123, [0; 17],
        ));
        kernel.current_thread = 1;
        let other = value(invoke(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "ConvertThreadToFiber",
            &[3],
        ));
        assert_eq!(
            value(invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "SwitchToFiber",
                &[root]
            )),
            0
        );
        cpu.write_reg(ArmReg::Lr, 0x1800).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "SwitchToFiber",
                &[child]
            ),
            DispatchOutcome::JumpTo(0x6000)
        );
        assert_eq!(kernel.current_thread, 1);
        assert_eq!(
            value(invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "GetCurrentFiber",
                &[]
            )),
            child
        );
        assert_eq!(kernel.fibers.active[&0], root);
        assert_eq!(
            value(invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "DeleteFiber",
                &[root]
            )),
            0
        );
        assert!(kernel.fibers.objects.contains_key(&root));
        cpu.write_reg(ArmReg::Lr, 0x6020).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "SwitchToFiber",
                &[other]
            ),
            DispatchOutcome::JumpTo(0x1800)
        );
        invoke(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "DeleteFiber",
            &[child],
        );
        let free = kernel.heap.free_bytes();
        assert_eq!(
            value(invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "CreateFiber",
                &[u32::MAX, 0x6000, 0]
            )),
            0
        );
        assert_eq!(kernel.heap.free_bytes(), free);
    }
}
