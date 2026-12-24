//! A hook can point at a CE service, a continuation, an import or a watch.
use super::*;

pub(super) fn dispatch(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    dispatcher: &mut dyn Dispatcher,
    addr: u32,
    main_entry: u32,
    legacy_shell: bool,
) -> Result<Step, KernelError> {
    if let Some(target) = ce_method(cpu, process, addr)? {
        return Ok(Step::Resume(target));
    }
    if addr == CE_TERMINATE_PROCESS_TRAP {
        return terminate(cpu, &mut process.state);
    }
    if addr == PROCESS_EXIT_TRAMPOLINE_VA {
        // The next slice runs process detach notifications before exit.
        return Ok(Step::Resume(addr));
    }
    if addr == STATIC_DLL_ATTACH_RETURN_VA {
        let next = dispatcher
            .continue_static_attach(cpu, &mut process.state)?
            .unwrap_or(main_entry);
        return Ok(Step::Resume(next));
    }
    if addr == dll_lifecycle::DLL_NOTIFICATION_RETURN_VA {
        return Ok(process
            .state
            .next_dll_notification(cpu)?
            .map_or(Step::Stop, Step::Resume));
    }
    if addr == KERNEL_TRAP_BASE {
        if let Some(target) = message_return(cpu, &mut process.state)? {
            return Ok(Step::Resume(target));
        }
    }
    if let Some(thread_index) = process
        .state
        .threads
        .iter()
        .position(|thread| thread.exit_va == addr && !thread.finished)
    {
        return worker_exit(cpu, process, thread_index, addr);
    }
    dispatch_import(cpu, process, dispatcher, addr, legacy_shell)
}

fn ce_method(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    addr: u32,
) -> Result<Option<u32>, KernelError> {
    let method_call = if process.state.is_ce6_image() {
        decode_ce_method(addr, CE6_METHOD_BASE, CE6_FIRST_METHOD)
    } else if process.state.is_ce4_image()
        && (CE4_NATIVE_TRAPS_START..CE4_NATIVE_TRAPS_END).contains(&addr)
    {
        decode_ce_method(addr, KERNEL_TRAP_BASE, CE_FIRST_METHOD)
    } else {
        None
    };
    let Some((id, method)) = method_call else {
        return Ok(None);
    };
    let handles = &process.state.object_handles;
    let object =
        handles.local_api_object_entry(cpu.read_reg(ArmReg::R0)?, Some(id), method as usize);
    let registration = object
        .ok()
        .flatten()
        .map(|(entry, handler, data)| (entry, handler, Some(data)))
        .or_else(|| {
            handles
                .local_api_set_entry(id, method as usize)
                .ok()
                .flatten()
                .map(|(entry, handler)| (entry, handler, None))
        });
    // Legacy code also targets soft-return slots. Calls into
    // these slots keep their original fallback unless a
    // native service has claimed them.
    let (entry, error_handler, data) = registration.unwrap_or_default();
    let executable =
        |cpu: &dyn Cpu, target: u32| cpu.check_guest_access(target & !1, 2, Prot::EXEC).is_ok();
    if let Some(entry) = entry.filter(|target| executable(cpu, *target)) {
        log::trace!("CE API set {id:#x}, method {method:#x} -> {entry:#x}");
        if let Some(data) = data {
            cpu.write_reg(ArmReg::R0, data)?;
        }
        return Ok(Some(entry));
    } else if let Some(handler) = error_handler.filter(|target| executable(cpu, *target)) {
        cpu.write_reg(ArmReg::R0, method)?;
        return Ok(Some(handler));
    } else if registration.is_some() || process.state.is_ce6_image() {
        log::warn!("Unavailable CE API set {id:#x}, method {method:#x}");
        process.state.set_last_error(120);
        cpu.write_reg(ArmReg::R0, 120)?;
        return Ok(Some(cpu.read_reg(ArmReg::Lr)?));
    }
    Ok(None)
}

fn terminate(cpu: &mut dyn Cpu, state: &mut KernelState) -> Result<Step, KernelError> {
    let handle = cpu.read_reg(ArmReg::R0)?;
    if handle == CE_CURRENT_PROCESS_HANDLE
        || handle == FAKE_CURRENT_PROCESS_HANDLE
        || state.object_handles.get(handle) == Some(handles::HandleObject::CurrentProcess)
    {
        let code = cpu.read_reg(ArmReg::R1)?;
        state.record_process_exit(code);
        log::info!("WinCE implicit TerminateProcess -> exit code 0x{code:08x}");
        return Ok(Step::Stop);
    }
    // This API is not a WndProc-return trampoline. Even failure
    // must leave an in-flight message continuation untouched.
    state.set_last_error(6);
    cpu.write_reg(ArmReg::R0, 0)?;
    Ok(Step::Resume(cpu.read_reg(ArmReg::Lr)?))
}

fn worker_exit(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    thread_index: usize,
    addr: u32,
) -> Result<Step, KernelError> {
    let exit_code = cpu.read_reg(ArmReg::R0)?;
    if process.state.main_thread.exit_code.is_some()
        && process
            .state
            .threads
            .iter()
            .enumerate()
            .all(|(index, thread)| index == thread_index || thread.finished)
    {
        if let Some(entry) = process.state.begin_dll_notifications(
            cpu,
            0,
            dll_lifecycle::DllContinuation::ExitProcess(exit_code),
        )? {
            return Ok(Step::Resume(entry));
        }
        process.state.finish_dll_process_exit(cpu, exit_code)?;
        return Ok(Step::Stop);
    }
    if !process.state.threads[thread_index].dll_thread_detach_delivered {
        process.state.threads[thread_index].dll_thread_detach_delivered = true;
        if let Some(entry) = process.state.begin_dll_notifications(
            cpu,
            3,
            dll_lifecycle::DllContinuation::Resume(addr),
        )? {
            return Ok(Step::Resume(entry));
        }
    }
    process.state.main_thread.last_exit_code = Some(exit_code);
    process.state.threads[thread_index].exit_code = Some(exit_code);
    process.state.threads[thread_index].finished = true;
    process.state.reclaim_finished_stacks(cpu)?;
    process.state.message_frames.remove(&(thread_index + 1));
    let state = &mut process.state;
    let parked = state.main_thread.exit_code.is_some()
        || state.main_thread.suspend_count != 0
        || state.main_thread.saved_regs.is_some();
    let (from, next) = if parked {
        (thread_index + 1, THREAD_SCHEDULER_IDLE_VA)
    } else {
        let thread = &state.threads[thread_index];
        guest_registers::restore(cpu, &thread.saved_regs)?;
        if thread.worker_saved {
            cpu.write_reg(ArmReg::R0, thread.handle)?;
        }
        (state.current_thread, thread.resume_pc)
    };
    switch_thread_fp(
        cpu,
        &mut state.guest_fpscr,
        &mut state.guest_nonvolatile_vfp,
        from,
        0,
    )?;
    state.switch_dialog_callbacks(0);
    state.current_thread = 0;
    if !parked {
        log::debug!(
            "guest thread {} returned; resuming main at 0x{:08x}",
            thread_index,
            next
        );
    }
    Ok(Step::Resume(next))
}

fn dispatch_import(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    dispatcher: &mut dyn Dispatcher,
    addr: u32,
    legacy_shell: bool,
) -> Result<Step, KernelError> {
    let runtime_thunk = process
        .state
        .runtime_thunks
        .get(&addr)
        .cloned()
        .or_else(|| {
            (legacy_shell && addr == CE_LEGACY_SHELL_TRAP).then(|| Thunk {
                thunk_va: addr,
                iat_va: 0,
                dll: "coredll.dll".into(),
                binding: ImportBinding::Name(LEGACY_SHELL_OPEN_HANDLER.into()),
                friendly_name: None,
            })
        });
    let outcome = if addr == THREAD_SCHEDULER_IDLE_VA {
        dispatcher.schedule_idle(cpu, &mut process.state)?
    } else {
        match process.find_thunk_and_state(addr) {
            Some((thunk, state)) => {
                // Split borrow: `thunk` borrows
                // `process.thunks` immutably and `state`
                // borrows `process.state` mutably. No clone,
                // and no per-call heap allocation — that
                // matters because this branch fires on every
                // single emulated WinCE API call.
                let outcome = dispatcher.dispatch(cpu, thunk, state)?;
                if matches!(outcome, DispatchOutcome::Halt) && log::log_enabled!(log::Level::Info) {
                    log::info!("dispatcher requested halt at {}", thunk.label());
                }
                outcome
            }
            None => match runtime_thunk {
                Some(thunk) => dispatcher.dispatch(cpu, &thunk, &mut process.state)?,
                None => return unmapped_hook(cpu, &mut process.state, addr),
            },
        }
    };
    apply_outcome(cpu, outcome)
}

fn apply_outcome(cpu: &mut dyn Cpu, outcome: DispatchOutcome) -> Result<Step, KernelError> {
    match outcome {
        DispatchOutcome::Halt => return Ok(Step::Stop),
        DispatchOutcome::JumpTo(target) => return Ok(Step::Present(target)),
        DispatchOutcome::ReturnedR0(value) => cpu.write_return(value)?,
        DispatchOutcome::ReturnedR0R1(low, high) => cpu.write_return_pair(low, high)?,
        DispatchOutcome::Unimplemented => cpu.write_return(0)?,
    }
    Ok(Step::Present(cpu.read_reg(ArmReg::Lr)?))
}

fn message_return(cpu: &mut dyn Cpu, state: &mut KernelState) -> Result<Option<u32>, KernelError> {
    let owner = state.current_thread;
    let Some(frame) = state.take_message_return(owner, cpu.read_reg(ArmReg::Sp)?) else {
        return Ok(None);
    };
    frame.restore(cpu)?;
    Ok(Some(frame.lr))
}

fn unmapped_hook(
    cpu: &mut dyn Cpu,
    state: &mut KernelState,
    addr: u32,
) -> Result<Step, KernelError> {
    // Unclaimed kernel slots behave like bx lr. Keep the Thumb bit intact.
    if (KERNEL_TRAP_BASE..KERNEL_TRAP_BASE.saturating_add(KERNEL_TRAP_SIZE)).contains(&addr) {
        if let Some(target) = message_return(cpu, state)? {
            return Ok(Step::Resume(target));
        }
        log::debug!(
            "kernel-trap soft-return at 0x{addr:08x} (R0=0x{r0:08x}, LR=0x{lr:08x})",
            r0 = cpu.read_reg(ArmReg::R0).unwrap_or(0),
            lr = cpu.read_reg(ArmReg::Lr).unwrap_or(0),
        );
        return Ok(Step::Resume(cpu.read_reg(ArmReg::Lr)?));
    }
    // Some other host-installed hook (e.g.
    // `--watch` from the CLI). Dump CPU state
    // and halt cleanly.
    log::warn!(
        "watch hit at 0x{addr:08x}\n{regs}{mem}",
        regs = dump_regs(cpu),
        mem = dump_mem_around(cpu, addr, 64),
    );
    Ok(Step::Stop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::stub::StubCpu;

    #[test]
    fn returns_preserve_the_callers_thumb_bit() {
        let mut cpu = StubCpu::new();
        cpu.write_reg(ArmReg::Lr, 0x2001).unwrap();
        for (outcome, low, high) in [
            (DispatchOutcome::ReturnedR0(5), 5, 7),
            (DispatchOutcome::ReturnedR0R1(12, 13), 12, 13),
            (DispatchOutcome::Unimplemented, 0, 7),
        ] {
            cpu.write_reg(ArmReg::R1, 7).unwrap();
            assert_eq!(
                apply_outcome(&mut cpu, outcome).unwrap(),
                Step::Present(0x2001)
            );
            assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), low);
            assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), high);
        }
    }

    #[test]
    fn halt_and_jump_do_not_synthesize_a_return() {
        let mut cpu = StubCpu::new();
        cpu.write_reg(ArmReg::R0, 42).unwrap();
        assert_eq!(
            apply_outcome(&mut cpu, DispatchOutcome::JumpTo(0x3001)).unwrap(),
            Step::Present(0x3001)
        );
        assert_eq!(
            apply_outcome(&mut cpu, DispatchOutcome::Halt).unwrap(),
            Step::Stop
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 42);
    }
}
