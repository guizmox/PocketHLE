//! CPU slice boundaries. Keep waits, frame callbacks and child startup outside
//! the shared execution gate. A checkpoint may acquire its own short lease.
use super::*;
use std::sync::Mutex;

mod execution;
mod hooks;
mod presentation;

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Stop,
    // A continuation that must run before the next presentation boundary.
    Resume(u32),
    Present(u32),
}

struct Slices<'a> {
    gate: &'a Mutex<()>,
    main_entry: u32,
    budget: u64,
    legacy_shell: bool,
    tick_written: Option<u32>,
}

/// Resume after rebuilding the CPU, kernel, and emulated devices. Startup
/// notification callbacks have already run and must not be delivered again.
pub fn resume_main_loop(
    cpu: &mut dyn Cpu,
    process: &mut Process,
    dispatcher: &mut dyn Dispatcher,
    instruction_budget_per_slice: u64,
    max_slices: u64,
    mut frame_hook: Option<&mut dyn FrameHook>,
    point: ResumePoint,
) -> Result<(), KernelError> {
    let ResumePoint { main_entry, mut pc } = point;
    let legacy_shell =
        cpu.arch() == pocket_cpu::Arch::Arm && process.state.uses_legacy_shell_trap();
    if legacy_shell {
        cpu.add_code_hook(CE_LEGACY_SHELL_TRAP)?;
    }
    let mut slice = 0u64;
    let mut presentation = presentation::Presentation::new(&process.state);
    let process_gate = process.state.object_handles.execution_gate();
    let mut slices = Slices {
        gate: &process_gate,
        main_entry,
        budget: instruction_budget_per_slice,
        legacy_shell,
        tick_written: None,
    };
    let handles = process.state.object_handles.clone();
    let mut first_slice = handles.begin_first_slice();
    loop {
        if max_slices != 0 && slice >= max_slices {
            break;
        }
        slice = slice.saturating_add(1);
        {
            let _guard = process_gate.lock().unwrap_or_else(|e| e.into_inner());
            if process.state.apply_process_controls(cpu, &mut pc)? {
                return Ok(());
            }
        }
        if (process.state.object_handles.services.suspended_generation() != 0
            || process.state.ce_runtime.suspend_observation.is_some())
            && process.state.poll_ce_suspend_input()?
        {
            if !presentation.poll_suspended(
                cpu,
                process,
                &mut frame_hook,
                ResumePoint { main_entry, pc },
                &process_gate,
            ) {
                return Ok(());
            }
            if process.state.poll_ce_suspend_input()? {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
        }
        // Never pace inside the process gate. Large transfers still allow
        // frontend polling and control requests between short waits.
        let delay = cpu.execution_delay()?;
        let quantum = Duration::from_millis(5);
        if !delay.is_zero() {
            std::thread::sleep(delay.min(quantum));
        }
        let step = if delay > quantum {
            Step::Present(pc)
        } else {
            slices.execute(cpu, process, dispatcher, pc)?
        };
        match step {
            Step::Stop => return Ok(()),
            Step::Resume(next) => {
                pc = next;
                continue;
            }
            Step::Present(next) => pc = next,
        }
        if let Some(child) = process.state.started_child.take() {
            child.wait_first_slice();
        }
        if first_slice
            && (process.state.wait_retry_delay.is_some() || pc == THREAD_SCHEDULER_IDLE_VA)
        {
            first_slice = false;
            handles.end_first_slice();
        }
        // A parent may need the gate to resume or terminate this process.
        if let Some(delay) = process.state.wait_retry_delay.take() {
            std::thread::sleep(delay);
        } else if pc == THREAD_SCHEDULER_IDLE_VA {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if let Some(hook) = frame_hook.as_deref_mut() {
            if !presentation.poll(
                cpu,
                process,
                dispatcher,
                hook,
                ResumePoint { main_entry, pc },
                &process_gate,
            )? {
                return Ok(());
            }
        }
        if process.state.should_stop {
            log::info!("frame hook flagged should_stop");
            return Ok(());
        }
    }
    if max_slices != 0 {
        let pc_now = cpu.read_reg(ArmReg::Pc).unwrap_or(0);
        log::warn!(
            "main loop hit max_slices={max_slices}; exiting at pc=0x{pc_now:08x}\n{regs}{mem}",
            regs = dump_regs(cpu),
            mem = dump_mem_around(cpu, pc_now, 16),
        );
    }
    Ok(())
}
