//! Thread startup, CPU execution, recoverable faults and stop reasons.
use super::*;

impl Slices<'_> {
    pub(super) fn execute(
        &mut self,
        cpu: &mut dyn Cpu,
        process: &mut Process,
        dispatcher: &mut dyn Dispatcher,
        pc: u32,
    ) -> Result<Step, KernelError> {
        let Some(pc) = self.prepare_thread(cpu, process, pc)? else {
            return Ok(Step::Stop);
        };
        // Unicorn stops with its PC parked on the hook that fired. The
        // continuation address is kept separately in `pc`, so restore it
        // explicitly before each new slice; otherwise a return from one
        // API thunk re-enters that same thunk forever.
        framebuffer::gapi_memory::before_resume(cpu, &mut process.state)?;
        cpu.write_reg(ArmReg::Pc, pc)?;
        // Refresh the host-managed tick page so the native
        // `GetTickCount` thunk's plain `LDR` returns a fresh
        // millisecond count for any guest call inside this slice. Timed-out
        // API-free slices reach this refresh as well.
        // `tick_written` lets it skip the guest write when the
        // millisecond has not turned over yet, which is the common
        // case at ~280 slices per millisecond.
        native_thunks::refresh_tick_page(cpu, &mut self.tick_written);
        // Native GetTickCount reads the tick page without trapping. Hit & Myth
        // (May 2005) spins on it at the Texas splash before audio starts: without
        // preemption this loop can neither refresh time nor service Exit/input.
        // Bound every slice by host time, retaining the shorter audio quantum
        // and Unicorn's translation-block chaining (no instruction counter).
        let audio_worker_pending = !process.state.wave_out.live_loops.is_empty()
            && process
                .state
                .threads
                .iter()
                .any(|thread| thread.started && !thread.finished && thread.suspend_count == 0);
        cpu.set_slice_timeout_us(if audio_worker_pending { 5_000 } else { 20_000 })?;
        let stop = if pc == THREAD_SCHEDULER_IDLE_VA {
            Ok(StopReason::Hook(pc))
        } else {
            // Shared file views expose aliased host pages to guest instructions.
            // With only private CPU mappings, serialize the WinCE API boundaries
            // but let separate guests execute their instruction slices in parallel.
            let _guard = (!process.state.mapped_views.is_empty())
                .then(|| self.gate.lock().unwrap_or_else(|e| e.into_inner()));
            cpu.run_until_hook(pc, self.budget)
        };
        let stop = match stop {
            // CE's ARM debugger trap is undefined to Unicorn. Decode it at
            // the fault so code written after image mapping works too.
            // Older snapshots can still carry an explicit hook at this PC.
            Err(CpuError::InvalidInstruction(addr)) | Ok(StopReason::Hook(addr))
                if cpu.arch() == Arch::Arm
                    && addr.is_multiple_of(4)
                    && cpu.read_u32_le(addr).ok() == Some(WINCE_BREAKPOINT)
                    && cpu.read_reg(ArmReg::Cpsr)? & (1 << 5) == 0 =>
            {
                let next = addr.wrapping_add(4);
                cpu.write_reg(ArmReg::Pc, next)?;
                log::debug!("WinCE debugger breakpoint treated as a no-op at 0x{addr:08x}");
                return Ok(Step::Resume(next));
            }
            Ok(reason) => reason,
            Err(error) => return self.fault(cpu, process, dispatcher, pc, error),
        };
        self.handle_stop(cpu, process, dispatcher, stop)
    }

    fn handle_stop(
        &self,
        cpu: &mut dyn Cpu,
        process: &mut Process,
        dispatcher: &mut dyn Dispatcher,
        stop: StopReason,
    ) -> Result<Step, KernelError> {
        // Serialize control changes and WinCE calls together. Never hold this
        // guard across frontend polling, sleeping or the next CPU slice.
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let mut boundary_pc = cpu.read_reg(ArmReg::Pc)?;
        let old_thread = process.state.current_thread;
        let old_boundary_pc = boundary_pc;
        if process
            .state
            .apply_process_controls(cpu, &mut boundary_pc)?
        {
            return Ok(Step::Stop);
        }
        if boundary_pc != old_boundary_pc || old_thread != process.state.current_thread {
            // A control request switched the active thread before dispatch.
            return Ok(Step::Resume(boundary_pc));
        }
        match stop {
            StopReason::InstructionLimit => resume_quantum(cpu, process, dispatcher),
            StopReason::Hook(addr) => hooks::dispatch(
                cpu,
                process,
                dispatcher,
                addr,
                self.main_entry,
                self.legacy_shell,
            ),
            StopReason::Requested | StopReason::OutOfBounds => Ok(Step::Stop),
        }
    }

    fn prepare_thread(
        &self,
        cpu: &mut dyn Cpu,
        process: &mut Process,
        mut pc: u32,
    ) -> Result<Option<u32>, KernelError> {
        // Switch TLS before any guest code, including DllMain notifications.
        process.state.sync_thread_tls(cpu)?;
        if pc == PROCESS_EXIT_TRAMPOLINE_VA {
            let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            let code = cpu.read_reg(ArmReg::R0).unwrap_or(0);
            if let Some(entry) = process.state.begin_dll_notifications(
                cpu,
                0,
                dll_lifecycle::DllContinuation::ExitProcess(code),
            )? {
                pc = entry;
            } else {
                process.state.finish_dll_process_exit(cpu, code)?;
                return Ok(None);
            }
        }
        if let Some(index) = process.state.current_thread.checked_sub(1) {
            if !process.state.threads[index].dll_thread_attach_delivered {
                process.state.threads[index].dll_thread_attach_delivered = true;
                if let Some(entry) = process.state.begin_dll_notifications(
                    cpu,
                    2,
                    dll_lifecycle::DllContinuation::Resume(pc),
                )? {
                    pc = entry;
                }
            }
        }
        // PC=0 (or any address in the unmapped null page) means
        // the guest jumped through a null function pointer or popped
        // a poisoned LR off the stack. Without an explicit halt,
        // unicorn's `emu_start` typically returns `Ok(0 instructions)`
        // and we'd spin forever. Surface it as a real crash with the
        // CPU dump.
        if pc < 0x1000 {
            log::error!(
                "guest jumped to NULL/low address pc=0x{pc:08x}\n{regs}",
                regs = dump_regs(cpu),
            );
            return Err(KernelError::Loader(format!(
                "guest jumped to unmapped address 0x{pc:08x}"
            )));
        }
        Ok(Some(pc))
    }

    fn fault(
        &self,
        cpu: &mut dyn Cpu,
        process: &mut Process,
        dispatcher: &mut dyn Dispatcher,
        pc: u32,
        e: CpuError,
    ) -> Result<Step, KernelError> {
        if let Some(fallback) = native_thunks::char_next_read_fallback(process, cpu, &e) {
            return Ok(Step::Resume(fallback));
        }
        if let CpuError::GuestAccess {
            address, access, ..
        } = &e
        {
            if matches!(access, pocket_cpu::GuestAccess::Execute) {
                if let Some(target) = native_thunks::window_callback(process, cpu, *address)? {
                    return Ok(Step::Resume(target));
                }
            }
            if process.state.ce_runtime.exception_filter != 0
                || process.state.ce_runtime.exception_handler != 0
                || !process.state.image_metadata.ce_function_tables.is_empty()
            {
                let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(target) =
                    dispatcher.handle_guest_access(cpu, &mut process.state, *address, *access)?
                {
                    return Ok(Step::Resume(target));
                }
            }
        }
        log_crash(cpu, process, pc, &e);
        Err(e.into())
    }
}

fn log_crash(cpu: &mut dyn Cpu, process: &Process, pc: u32, e: &CpuError) {
    let pc_now = cpu.read_reg(ArmReg::Pc).unwrap_or(pc);
    let sp_now = cpu.read_reg(ArmReg::Sp).unwrap_or(0);
    let image_base = process.image.image_base;
    let image_end = image_base.saturating_add(process.image.size_of_image);
    log::error!(
        "cpu crashed: {e}\n  last requested pc=0x{pc:08x}, current pc=0x{pc_now:08x}\n{regs}{mem}{stack}",
        regs = dump_regs(cpu),
        mem = dump_mem_around(cpu, pc_now, 16),
        stack = dump_stack_code_addrs(cpu, sp_now, 64, image_base, image_end),
    );
    // Report ownership at the fault, without reading the pointed-to
    // bytes or changing permissions. Colors E3's Android strcmp
    // fault needs reserve/commit metadata to distinguish a stale
    // arena pointer from a CPU protection-tracking error.
    for (label, reg) in [("R0", ArmReg::R0), ("R1", ArmReg::R1)] {
        let address = cpu.read_reg(reg).unwrap_or(0);
        if let Some((base, size, committed)) = process.state.heap.virtual_block(address) {
            log::error!(
                "{label} memory: addr=0x{address:08x}, virtual reservation=0x{base:08x}+0x{size:x}, page_committed={}, committed_pages={}",
                committed.contains(&(address / 4096)), committed.len()
            );
        } else if let Some((&base, allocation)) =
            process.state.heap.live.iter().find(|&(base, allocation)| {
                address >= *base
                    && address
                        .checked_sub(*base)
                        .is_some_and(|offset| offset < allocation.size)
            })
        {
            let size = allocation.size;
            log::error!("{label} memory: addr=0x{address:08x}, live heap allocation=0x{base:08x}+0x{size:x}");
        } else {
            log::error!("{label} memory: addr=0x{address:08x}, no matching tracked heap allocation or virtual reservation");
        }
    }
}

fn resume_quantum(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    dispatcher: &mut dyn Dispatcher,
) -> Result<Step, KernelError> {
    let interrupted = interrupted_pc(cpu)?;
    let pc = dispatcher
        .schedule_cpu_slice(cpu, &mut process.state)?
        .unwrap_or(interrupted);
    log::trace!("instruction slice exhausted; resuming at 0x{pc:08x}");
    // Budget exhaustion is a normal slice boundary too. Do not
    // bypass the throttled host input/presentation/stop hook.
    // Native thunks and CPU-only loops may never dispatch an API.
    Ok(Step::Present(pc))
}

fn interrupted_pc(cpu: &mut dyn Cpu) -> Result<u32, KernelError> {
    // Unicorn reports an aligned PC. Only ARM needs the Thumb tag restored.
    let pc = cpu.read_reg(ArmReg::Pc)?;
    if cpu.arch() == Arch::Arm {
        Ok((pc & !1) | ((cpu.read_reg(ArmReg::Cpsr)? >> 5) & 1))
    } else {
        Ok(pc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::stub::StubCpu;

    #[test]
    fn preemption_restores_thumb_from_cpsr_without_mutating_the_cpu() {
        let mut cpu = StubCpu::new();
        for pc in [0x4000, 0x4001] {
            for (status, target) in [(0x10, 0x4000), (0x30, 0x4001)] {
                cpu.write_reg(ArmReg::Pc, pc).unwrap();
                cpu.write_reg(ArmReg::Cpsr, status).unwrap();
                assert_eq!(interrupted_pc(&mut cpu).unwrap(), target);
                assert_eq!(cpu.read_reg(ArmReg::Pc).unwrap(), pc);
                assert_eq!(cpu.read_reg(ArmReg::Cpsr).unwrap(), status);
            }
        }
    }
}
