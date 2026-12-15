//! Cooperative guest scheduling, worker parking and Sleep continuations.

use super::*;

pub(super) fn guest_resume_pc(cpu: &dyn pocket_cpu::Cpu, regs: &[u32; 17]) -> u32 {
    let pc = regs[15];
    if cpu.arch() == pocket_cpu::Arch::Arm {
        pc | ((regs[16] >> 5) & 1)
    } else {
        pc
    }
}

pub(super) fn write_guest_regs(
    cpu: &mut dyn pocket_cpu::Cpu,
    values: &[u32; 17],
) -> Result<(), KernelError> {
    // Activate the target register bank before restoring SP/LR. Reapply the
    // saved status last as before so the ARM/Thumb continuation is exact.
    cpu.write_reg(ArmReg::Cpsr, values[16])?;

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
    for (index, reg) in regs.into_iter().enumerate() {
        cpu.write_reg(reg, values[index])?;
    }
    Ok(())
}

/// `GetCurrentThreadId` for the main thread. Workers get `2`, `3`, ...
pub(super) const MAIN_THREAD_ID: u32 = 1;

/// Id of whichever guest thread currently owns the CPU.
pub(crate) fn current_thread_id(ctx: &CallCtx<'_>) -> u32 {
    ctx.kernel.current_guest_thread_id()
}

/// Park the running worker and re-run the call it is blocked in with
/// its **arguments intact**.
///
/// Re-entering the API thunk must preserve `r0`, the first argument. A blocking
/// `WaitForSingleObject(handle, INFINITE)` has to see the same handle
/// when it runs again, otherwise it wakes up waiting on handle 0.
pub(super) fn park_worker_and_reevaluate(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let thunk_va = ctx.thunk.thunk_va;
    park_worker_at(ctx, None, Some(thunk_va))
}

/// Poll a non-handle provider at a bounded cadence using the existing saved
/// call continuation and guest clock. Its API timeout remains in wait_deadlines.
pub(crate) fn park_worker_for_retry(
    ctx: &mut CallCtx<'_>,
    wake: u64,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let worker = ctx.kernel.current_thread.checked_sub(1);
    let outcome = park_worker_and_reevaluate(ctx)?;
    if outcome.is_some() {
        if let Some(thread) = worker.and_then(|index| ctx.kernel.threads.get_mut(index)) {
            thread.parked_in_pump = false;
            thread.sleep_until_ms = wake;
        }
    }
    Ok(outcome)
}

/// Cooperatively retry a display wait without losing the guest call arguments.
pub(crate) fn wait_display_until(
    ctx: &mut CallCtx<'_>,
    deadline: std::time::Instant,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    let now = std::time::Instant::now();
    if now >= deadline {
        ctx.kernel.wait_deadlines.remove(&key);
        return Ok(None);
    }
    let remaining_ms = (deadline - now).as_millis() as u64 + 1;
    if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
        let wake = monotonic_ms().saturating_add(remaining_ms);
        ctx.kernel.wait_deadlines.insert(key, wake);
        ctx.kernel.threads[index].sleep_until_ms = wake;
        return park_worker_and_reevaluate(ctx);
    }
    if let Some(outcome) = resume_worker_reenter(ctx)? {
        return Ok(Some(outcome));
    }
    // Retry outside the shared execution gate. An idle GUI process must
    // let the other processes dispatch work while waiting for its deadline.
    ctx.kernel.wait_retry_delay = Some((deadline - now).min(std::time::Duration::from_millis(1)));
    Ok(Some(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)))
}

/// Park the worker thread that is currently running and give the CPU
/// back to the main thread.
///
/// Only one guest thread executes at a time in this HLE, so every
/// blocking call a worker makes is a scheduling point. `return_r0` is
/// what that blocking call will appear to have returned once the worker
/// is resumed. Returns `None` when the main thread is the one running.
pub(super) fn park_worker(
    ctx: &mut CallCtx<'_>,
    return_r0: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    park_worker_at(ctx, Some(return_r0), None)
}

/// Shared body of [`park_worker`] / [`park_worker_and_reevaluate`].
///
/// `resume_at` is where the worker continues when it is scheduled
/// again: `None` means "after the call" (the normal case), `Some(va)`
/// re-enters the API thunk so the blocking call runs again.
/// `return_r0` of `None` leaves `r0` alone, which only makes sense
/// together with a re-entering `resume_at`.
pub(super) fn park_worker_at(
    ctx: &mut CallCtx<'_>,
    return_r0: Option<u32>,
    resume_at: Option<u32>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let Some(thread_index) = ctx.kernel.current_thread.checked_sub(1) else {
        return Ok(None);
    };
    let mut regs = read_guest_regs(ctx.cpu)?;
    regs[15] = match resume_at {
        Some(va) => va,
        None => ctx.cpu.read_reg(ArmReg::Lr)?,
    };
    if let Some(value) = return_r0 {
        regs[0] = value;
    }
    let main_regs = ctx
        .kernel
        .threads
        .get(thread_index)
        .map(|thread| thread.saved_regs);
    if let Some(thread) = ctx.kernel.threads.get_mut(thread_index) {
        thread.worker_regs = regs;
        thread.worker_saved = true;
        // A re-entering park (`resume_at = Some(..)`) means the thread is
        // blocked on a call it wants *retried*, not one that returned.
        // `resume_worker_reenter` treats that state as "not eligible" —
        // see the field's doc.
        thread.parked_in_pump = resume_at.is_some();
        thread.parked_wait_handles.clear();
        thread.parked_wait_all = false;
    }
    switch_guest_fp(ctx, 0)?;
    ctx.kernel.current_thread = 0;
    let Some(main_regs) = main_regs else {
        return Ok(None);
    };
    if ctx.kernel.main_thread.exit_code.is_some()
        || ctx.kernel.main_thread.suspend_count != 0
        || ctx.kernel.main_thread.saved_regs.is_some()
    {
        return Ok(Some(DispatchOutcome::JumpTo(
            pocket_kernel::THREAD_SCHEDULER_IDLE_VA,
        )));
    }
    write_guest_regs(ctx.cpu, &main_regs)?;
    ctx.kernel.worker_preempt_after_ms =
        monotonic_ms().saturating_add(timer_poll_interval(ctx.kernel));
    Ok(Some(DispatchOutcome::JumpTo(guest_resume_pc(
        ctx.cpu, &main_regs,
    ))))
}

pub(super) fn thread_handle_is_closed(kernel: &KernelState, handle: u32) -> bool {
    kernel.object_handles.is_closed(handle)
        || (matches!(
            kernel.object_handles.get(handle),
            Some(HandleObject::File(_))
        ) && !kernel.vfs.is_open(handle))
        || kernel
            .threads
            .iter()
            .any(|t| t.handle == handle && t.handle_closed)
        || kernel.child_processes.iter().any(|(&h, c)| {
            (h == handle && c.process_handle_closed)
                || (c.thread_handle == handle && c.thread_handle_closed)
        })
}

pub(super) fn invalid_wait_handle(kernel: &KernelState, handle: u32) -> bool {
    (kernel.object_handles.services.has_api_sets()
        && matches!(handle_object(kernel, handle), Some(HandleObject::ApiSet(_))))
        || handle == 0
        || handle == u32::MAX
        || thread_handle_is_closed(kernel, handle)
        || (kernel.object_handles.known_elsewhere(handle)
            && handle_object(kernel, handle).is_none()
            && !kernel.msg_queues.contains_key(&handle)
            && !kernel.critical_sections.contains_key(&handle))
}

pub(super) fn waitable_is_signalled(kernel: &KernelState, handle: u32) -> bool {
    waitable_is_signalled_for(kernel, handle, kernel.current_thread)
}

fn waitable_is_signalled_for(kernel: &KernelState, handle: u32, thread: usize) -> bool {
    match handle_object(kernel, handle) {
        Some(HandleObject::Thread(0)) => kernel.main_thread.exit_code.is_some(),
        Some(HandleObject::Thread(index)) => {
            kernel.threads.get(index - 1).is_some_and(|t| t.finished)
        }
        Some(HandleObject::CurrentProcess) => kernel.process_exit_code.is_some(),
        Some(HandleObject::ChildProcess(key)) => {
            kernel
                .object_handles
                .child_id(key)
                .and_then(|pid| kernel.object_handles.exit_code(pid, None))
                .is_some()
                || kernel
                    .child_processes
                    .get(&key)
                    .is_some_and(|c| c.exit_code.is_some())
        }
        Some(HandleObject::ChildThread(key)) => {
            kernel
                .object_handles
                .child_id(key)
                .and_then(|pid| kernel.object_handles.exit_code(pid, Some(0)))
                .is_some()
                || kernel
                    .child_processes
                    .get(&key)
                    .is_some_and(|c| c.exit_code.is_some())
        }
        Some(HandleObject::Event(key)) => kernel.events.get(&key).is_some_and(|e| e.signalled),
        Some(HandleObject::Semaphore(key)) => {
            kernel.semaphores.get(&key).is_some_and(|s| s.count > 0)
        }
        Some(HandleObject::RemoteProcess(pid)) => {
            kernel.object_handles.exit_code(pid, None).is_some()
        }
        Some(HandleObject::RemoteThread(pid, index)) => {
            kernel.object_handles.exit_code(pid, Some(index)).is_some()
        }
        Some(HandleObject::Mutex(key)) => mutex_ready(kernel, key, thread),
        Some(HandleObject::File(_) | HandleObject::RemoteFile(..)) => true, // synchronous regular-file I/O
        Some(
            HandleObject::Device(_)
            | HandleObject::RemoteDevice(..)
            | HandleObject::Mapping(_)
            | HandleObject::ApiObject { .. }
            | HandleObject::ApiSet(_),
        ) => false,
        None if kernel.object_handles.is_closed(handle) => false,
        None => kernel
            .msg_queues
            .get(&handle)
            .map(|q| !q.messages.is_empty())
            .or_else(|| {
                kernel
                    .critical_sections
                    .get(&handle)
                    .map(|&(owner, depth)| {
                        depth == 0 && critical_section_available(kernel, owner, thread)
                    })
            })
            .unwrap_or(false),
    }
}

pub(super) fn consume_wait_signal(kernel: &mut KernelState, handle: u32) {
    match handle_object(kernel, handle) {
        Some(HandleObject::Event(key)) => {
            if let Some(mut event) = kernel.events.get_mut(&key) {
                if !event.manual_reset {
                    event.signalled = false;
                }
            }
        }
        Some(HandleObject::Semaphore(key)) => {
            if let Some(mut semaphore) = kernel.semaphores.get_mut(&key) {
                semaphore.count -= 1;
            }
        }
        _ => {}
    }
}

fn worker_wait_expired(
    kernel: &KernelState,
    index: usize,
    thread: &pocket_kernel::GuestThread,
    now: u64,
) -> bool {
    kernel
        .wait_deadlines
        .get(&(index + 1, thread.worker_regs[15], thread.worker_regs[13]))
        .is_some_and(|deadline| now >= *deadline)
}

pub(super) fn worker_is_ready(
    kernel: &KernelState,
    index: usize,
    thread: &pocket_kernel::GuestThread,
    now: u64,
) -> bool {
    if kernel
        .dll_notification_frame
        .as_ref()
        .is_some_and(|f| f.thread != index + 1)
    {
        return false;
    }
    // Keep Sleep's cheap rejection; only a parked message wait can be woken
    // by input or a synchronous send before its nominal polling deadline.
    if thread.sleep_until_ms > now && !thread.parked_in_pump {
        return false;
    }
    let key = (index + 1, thread.worker_regs[15], thread.worker_regs[13]);
    let mask = kernel.timed_send.masks.get(&key).copied();
    let sent = (mask.is_some() || thread.parked_wait_handles.is_empty())
        && send_timeout::ready(kernel, index + 1);
    let message = if let Some(mask) = mask {
        queued_message_ready(kernel, index + 1, mask, now)
    } else {
        thread.parked_wait_handles.is_empty()
            && (!thread.messages.is_empty()
                || (!kernel.pending_input.is_empty() && input_window_thread(kernel) == index + 1)
                || kernel
                    .posted_messages
                    .iter()
                    .any(|m| window_thread(kernel, m.0) == index + 1))
    };
    if thread.sleep_until_ms > now && !(thread.parked_in_pump && (sent || message)) {
        return false;
    }
    if !thread.parked_in_pump
        || worker_wait_expired(kernel, index, thread, now)
        || kernel.internet.pending_notification(index + 1)
    {
        return true;
    }
    if sent {
        return true;
    }
    let objects = if thread.parked_wait_all {
        thread
            .parked_wait_handles
            .iter()
            .all(|h| waitable_is_signalled_for(kernel, *h, index + 1))
    } else {
        thread
            .parked_wait_handles
            .iter()
            .any(|h| waitable_is_signalled_for(kernel, *h, index + 1))
    };
    if mask.is_some() {
        return if thread.parked_wait_all {
            message && objects
        } else {
            message || objects
        };
    }
    if thread.parked_wait_handles.is_empty() {
        message
    } else {
        objects
    }
}

/// Hand the CPU to a worker thread that parked itself earlier.
///
/// Snapshots the *current* (main) context first: `saved_regs` is what
/// the worker's next park — or its exit trampoline — restores, so
/// leaving the stale `CreateThread`-time snapshot there would rewind
/// the main thread into the middle of its startup path with dead
/// registers. Bejeweled's watchdog thread made that corruption visible
/// (`r4` came back as `2` and the game faulted).
pub(super) fn resume_worker(
    ctx: &mut CallCtx<'_>,
    return_r0: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if ctx.kernel.current_thread != 0 {
        return Ok(None);
    }
    service_mas_audio(ctx.kernel);
    // A parked blocking call is runnable only when the thing it waits for can
    // actually satisfy it.  The old scheduler merely *preferred* non-parked
    // workers; once all workers were parked it immediately re-entered the first
    // unsatisfied WaitForMultipleObjects forever.  Besides burning the CPU,
    // that starved later workers.
    let now = monotonic_ms();
    let Some((thread_index, worker_regs)) = ctx
        .kernel
        .threads
        .iter()
        .enumerate()
        .filter(|(_, thread)| thread.worker_saved && thread.started && !thread.finished)
        .filter(|(index, thread)| worker_is_ready(ctx.kernel, *index, thread, now))
        // Rotate among eligible workers: a frequently yielding first worker
        // must not starve a later mixer (Interstellar Flames 2).
        .min_by_key(|(index, _)| {
            let count = ctx.kernel.threads.len().max(1);
            (index + count - ctx.kernel.worker_schedule_cursor % count) % count
        })
        .map(|(index, thread)| (index, thread.worker_regs))
    else {
        return Ok(None);
    };
    ctx.kernel.worker_schedule_cursor = (thread_index + 1) % ctx.kernel.threads.len();
    ctx.kernel.worker_round_seen.clear();
    ctx.kernel.worker_round_seen.push(thread_index);
    let mut main_regs = read_guest_regs(ctx.cpu)?;
    main_regs[0] = return_r0;
    main_regs[15] = ctx.cpu.read_reg(ArmReg::Lr)?;
    if let Some(thread) = ctx.kernel.threads.get_mut(thread_index) {
        thread.saved_regs = main_regs;
        thread.resume_pc = main_regs[15];
        thread.worker_saved = false;
        thread.sleep_until_ms = 0;
        thread.parked_in_pump = false;
        thread.parked_wait_handles.clear();
        thread.parked_wait_all = false;
    }
    switch_guest_fp(ctx, thread_index + 1)?;
    write_guest_regs(ctx.cpu, &worker_regs)?;
    ctx.kernel.current_thread = thread_index + 1;
    // Charge the worker's quantum from this handoff, not from the previous
    // main-thread poll. Audio servicing or a blocking message pump may have
    // consumed that old deadline before this worker executed anything.
    ctx.kernel.worker_preempt_after_ms =
        monotonic_ms().saturating_add(timer_poll_interval(ctx.kernel));

    log::debug!(
        "scheduling worker thread {} at 0x{:08x}",
        thread_index,
        worker_regs[15]
    );
    Ok(Some(DispatchOutcome::JumpTo(guest_resume_pc(
        ctx.cpu,
        &worker_regs,
    ))))
}

/// Hand the CPU to a parked worker from a **blocking** wait on the main
/// thread, keeping the main thread's call open.
///
/// [`resume_worker`] resumes the main thread *after* its call with a
/// return value in `r0`, which is right for `Sleep` and for an empty
/// `PeekMessageW` ("queue empty" is a real answer). `GetMessageW` has no
/// such answer: `FALSE` means `WM_QUIT`, and no message has arrived yet
/// — the call is still blocking. So the main thread's parked state here
/// re-enters the same thunk: when the worker next parks, the main
/// thread comes back into `GetMessageW` and the pump re-runs.
///
/// This is the only time a game whose main loop is the classic blocking
/// pump —
///
/// ```c
/// while (GetMessage(&msg, NULL, 0, 0) > 0) {
///     TranslateMessage(&msg);
///     DispatchMessage(&msg);
/// }
/// ```
///
/// — ever reaches a scheduling point at all. Rayman Ultimate runs its
/// whole engine on a worker thread and its main thread does nothing but
/// pump; without this handoff the worker never executes a single
/// instruction and `frame_counter` stays 0 for the entire run.
///
/// A parked wait is eligible only when its object is ready or its finite
/// deadline has expired; an empty message pump remains blocked. The same
/// eligibility rules apply to all main-to-worker handoff paths.
pub(crate) fn resume_worker_reenter(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if ctx.kernel.current_thread != 0 {
        return Ok(None);
    }
    let now = monotonic_ms();
    let Some((thread_index, worker_regs)) = ctx
        .kernel
        .threads
        .iter()
        .enumerate()
        .filter(|(_, thread)| thread.worker_saved && thread.started && !thread.finished)
        .filter(|(index, thread)| worker_is_ready(ctx.kernel, *index, thread, now))
        .min_by_key(|(index, _)| {
            let count = ctx.kernel.threads.len().max(1);
            (index + count - ctx.kernel.worker_schedule_cursor % count) % count
        })
        .map(|(index, thread)| (index, thread.worker_regs))
    else {
        return Ok(None);
    };
    ctx.kernel.worker_schedule_cursor = (thread_index + 1) % ctx.kernel.threads.len();
    ctx.kernel.worker_round_seen.clear();
    ctx.kernel.worker_round_seen.push(thread_index);
    let mut main_regs = read_guest_regs(ctx.cpu)?;
    // Re-enter the *same* blocking call when the worker yields back.
    // R0..R3 keep the original arguments (the MSG pointer most of all).
    main_regs[15] = ctx.thunk.thunk_va;
    if let Some(thread) = ctx.kernel.threads.get_mut(thread_index) {
        thread.saved_regs = main_regs;
        thread.resume_pc = main_regs[15];
        thread.worker_saved = false;
        thread.sleep_until_ms = 0;
        thread.parked_in_pump = false;
    }
    switch_guest_fp(ctx, thread_index + 1)?;
    write_guest_regs(ctx.cpu, &worker_regs)?;
    ctx.kernel.current_thread = thread_index + 1;
    // Charge the worker's quantum from this handoff, not from the previous
    // main-thread poll. Audio servicing or a blocking message pump may have
    // consumed that old deadline before this worker executed anything.
    ctx.kernel.worker_preempt_after_ms =
        monotonic_ms().saturating_add(timer_poll_interval(ctx.kernel));

    log::debug!(
        "scheduling worker thread {} at 0x{:08x} from a blocking wait",
        thread_index,
        worker_regs[15]
    );
    Ok(Some(DispatchOutcome::JumpTo(guest_resume_pc(
        ctx.cpu,
        &worker_regs,
    ))))
}

/// Sleep or an expired audio quantum gives the remaining ready workers one
/// turn before main resumes. Bound the round so main cannot be starved.
/// The CPU already holds the exact main continuation restored by park_worker;
/// preserve it rather than rebuilding it from the worker's Sleep thunk/LR.
pub(super) fn resume_ready_worker_after_sleep(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    // In this case park_worker returned an idle continuation, not restored
    // main registers. Let the independent scheduler choose the next context.
    if ctx.kernel.main_thread.exit_code.is_some()
        || ctx.kernel.main_thread.suspend_count != 0
        || ctx.kernel.main_thread.saved_regs.is_some()
    {
        return Ok(None);
    }
    let now = monotonic_ms();
    let count = ctx.kernel.threads.len().max(1);
    let next = ctx
        .kernel
        .threads
        .iter()
        .enumerate()
        .filter(|(index, thread)| {
            !ctx.kernel.worker_round_seen.contains(index)
                && thread.worker_saved
                && thread.started
                && !thread.finished
                && worker_is_ready(ctx.kernel, *index, thread, now)
        })
        .min_by_key(|(index, _)| {
            (index + count - ctx.kernel.worker_schedule_cursor % count) % count
        })
        .map(|(index, thread)| (index, thread.worker_regs));
    let Some((index, regs)) = next else {
        return Ok(None);
    };
    let main_regs = read_guest_regs(ctx.cpu)?;
    let thread = &mut ctx.kernel.threads[index];
    thread.saved_regs = main_regs;
    thread.resume_pc = main_regs[15];
    thread.worker_saved = false;
    thread.sleep_until_ms = 0;
    ctx.kernel.worker_round_seen.push(index);
    ctx.kernel.worker_schedule_cursor = (index + 1) % count;
    switch_guest_fp(ctx, index + 1)?;
    write_guest_regs(ctx.cpu, &regs)?;
    ctx.kernel.current_thread = index + 1;
    ctx.kernel.worker_preempt_after_ms =
        monotonic_ms().saturating_add(timer_poll_interval(ctx.kernel));
    Ok(Some(DispatchOutcome::JumpTo(guest_resume_pc(
        ctx.cpu, &regs,
    ))))
}

/// Poll runnable workers at API boundaries, preserving the interrupted main
/// call and its arguments before handler side effects. Critical sections block
/// contenders, not the scheduler; shared callback trampolines stay indivisible.
pub(crate) fn wake_due_worker(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    poll_worker(ctx, false)
}

// A completed CPU slice must yield even without an audio driver or queued UI
// event. API boundaries retain the cheaper cooperative scheduling policy.
fn poll_worker(
    ctx: &mut CallCtx<'_>,
    slice_expired: bool,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let background_drivers =
        !ctx.kernel.wave_out.live_loops.is_empty() || !ctx.kernel.multimedia_timers.is_empty();
    // A worker can render indefinitely without pumping messages. Let the
    // main pump deliver consumed function callbacks at the next quantum.
    let audio_pending = ctx.kernel.current_thread != 0
        && (!ctx.kernel.wave_out.pending.is_empty()
            || !ctx.kernel.wave_out.function_done.is_empty());
    // Preserve the cheap silent-worker path when there is no UI work at all.
    if !slice_expired
        && ctx.kernel.current_thread != 0
        && !background_drivers
        && !audio_pending
        && ctx.kernel.pending_input.is_empty()
        && ctx.kernel.posted_messages.is_empty()
        && ctx.kernel.pending_message.is_none()
    {
        return Ok(None);
    }
    let now = monotonic_ms();
    if ctx.kernel.dll_notification_frame.is_some() || now < ctx.kernel.worker_preempt_after_ms {
        return Ok(None);
    }
    ctx.kernel.worker_preempt_after_ms = now.saturating_add(timer_poll_interval(ctx.kernel));
    // Check queues once per expired quantum, not on every drawing/memory API.
    // A silent rendering worker must yield to queued UI work too: LeoFS starts
    // its worker before main has painted the instrument panel or finished init.
    // Buffered waveOut work has its own readiness contract. A CPU timeout
    // must not force a handoff for a paused or not-yet-due callback.
    if (!slice_expired || audio_pending)
        && ctx.kernel.current_thread != 0
        && !background_drivers
        && (ctx.kernel.pending_input.is_empty()
            || (ctx.kernel.window_aux.classic.enabled
                && input_window_thread(ctx.kernel) == ctx.kernel.current_thread))
    {
        // A click for the running WinCE window is not a reason to interrupt
        // its owner and give a different thread the CPU.
        let main_messages_waiting = ctx
            .kernel
            .posted_messages
            .iter()
            .any(|message| posted_message_belongs_to(ctx.kernel, message, 0))
            || ctx
                .kernel
                .pending_message
                .as_ref()
                .is_some_and(|message| posted_message_belongs_to(ctx.kernel, message, 0));
        if !(main_messages_waiting || audio_pending && wave_out::function_callback_due(ctx.kernel))
        {
            return Ok(None);
        }
    }
    // A live WAVEHDR is guest-writable DMA memory. Publish mixer writes at
    // bounded scheduling points even when no waveOut API is called afterwards.
    refresh_wave_loops(ctx)?;
    if ctx.kernel.wave_out.function_frame.is_some()
        || ctx.kernel.create_frame.is_some()
        || !ctx.kernel.vector_iter_stack.is_empty()
        || !ctx.kernel.qsort_frames.is_empty()
        || !ctx.kernel.module_attach_frames.is_empty()
    {
        return Ok(None);
    }
    // A resource/streaming worker can monopolize the guest CPU with slow host
    // I/O, despite the mixer already being runnable (Trailblazer). Yield its
    // expired quantum before executing this API; retry with all arguments and
    // flags intact. Its existing saved_regs remain the main continuation.
    if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
        let outcome = park_worker_at(ctx, None, Some(ctx.thunk.thunk_va))?;
        if let Some(thread) = ctx.kernel.threads.get_mut(index) {
            // This is preemption, not an unsatisfied wait/message-pump call.
            thread.parked_in_pump = false;
            if slice_expired && !audio_pending {
                // Register an already-due continuation for the next main CPU
                // slice. Zero means cooperative-only in the idle fast path.
                thread.sleep_until_ms = now.max(1);
            }
        }
        if !ctx.kernel.worker_round_seen.contains(&index) {
            ctx.kernel.worker_round_seen.push(index);
        }
        if background_drivers && ctx.kernel.pending_input.is_empty() && outcome.is_some() {
            if let Some(next) = resume_ready_worker_after_sleep(ctx)? {
                return Ok(Some(next));
            }
        }
        return Ok(outcome);
    }
    // Host playback continues independently of the guest message pump.
    // Publish completed headers/events before deciding which blocked worker
    // is ready. This only queues notifications; it never enters guest callbacks.
    retire_completed_wave_buffers(ctx)?;
    // A satisfied wait may yield a worker with no Sleep deadline. It is
    // still runnable: do not make its next turn depend on a message pump.
    // park_worker and this poll retain the normal quantum so a Sleep(0)
    // loop cannot immediately re-enter ahead of the interrupted main API.
    let due = ctx
        .kernel
        .threads
        .iter()
        .enumerate()
        .any(|(index, thread)| {
            thread.started
                && !thread.finished
                && thread.worker_saved
                && worker_is_ready(ctx.kernel, index, thread, now)
        });
    if !due {
        return Ok(None);
    }
    resume_worker_reenter(ctx)
}

/// A CPU-only loop may never reach another API boundary. In addition to
/// multimedia work, service finite sleeps and rotate CPU-bound continuations.
/// Workers that have never run still enter through the cooperative path.
pub(crate) fn schedule_cpu_quantum(
    cpu: &mut dyn pocket_cpu::Cpu,
    kernel: &mut KernelState,
) -> Result<Option<u32>, KernelError> {
    if kernel.threads.is_empty() {
        return Ok(None);
    }
    let now = monotonic_ms();
    if now < kernel.worker_preempt_after_ms {
        return Ok(None);
    }
    if kernel.current_thread == 0
        && kernel.wave_out.devices.is_empty()
        && kernel.multimedia_timers.is_empty()
    {
        let due_sleep = kernel.threads.iter().any(|thread| {
            thread.started
                && thread.worker_saved
                && !thread.finished
                && thread.suspend_count == 0
                && !thread.parked_in_pump
                && thread.sleep_until_ms != 0
                && thread.sleep_until_ms <= now
        });
        if !due_sleep {
            return Ok(None);
        }
    }
    let thunk = pocket_kernel::Thunk {
        thunk_va: cpu.read_reg(ArmReg::Pc)?,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: pocket_pe::ImportBinding::Name("cpu_quantum".into()),
        friendly_name: None,
    };
    match poll_worker(
        &mut CallCtx {
            cpu,
            kernel,
            thunk: &thunk,
        },
        true,
    )? {
        Some(DispatchOutcome::JumpTo(pc)) => Ok(Some(pc)),
        _ => Ok(None),
    }
}

/// `void Sleep(DWORD dwMilliseconds)`
///
/// Also a wave-buffer delivery point, and Zuma cannot finish a level
/// without it. Its sound engine shuts a stream down like this
/// (`ZumaPPC.exe` 1.50, function at `0x000e80e8`):
///
/// ```text
///     strb #1, [r4, #160]        ; stop_request = 1
/// spin:
///     mov  r0, #0
///     bl   Sleep                 ; Sleep(0)
///     ldrb r3, [r4, #161]        ; stop_ack
///     cmp  r3, #0
///     beq  spin
/// ```
///
/// and the only code that ever writes `stop_ack` is its `waveOutProc`
/// at `0x000e896c`, which checks `stop_request` on entry. On WinCE the
/// audio driver's own thread delivers `WOM_DONE`, so the acknowledgement
/// arrives while the game sleeps. Here the callback used to be handed
/// over only by the message pump, which a `Sleep` spin never reaches:
/// the game burned a core forever after nine to eighty frames, which is
/// also why it looked like terrible performance rather than a hang.
///
/// A guest calling `Sleep` has voluntarily given up the CPU, which is
/// exactly when a driver thread would have run, so serve the queue here
/// too. Blocking single-object waits also deliver callbacks so a worker
/// can receive its final buffer notification while the caller joins it.
pub(crate) fn sleep(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(out) = crate::wininet::service(ctx)? {
        return Ok(out);
    }
    // Must come first: when `waveOutProc` returns, the thunk re-fires
    // this handler with R0..R3 holding the callback's result rather than
    // the sleep duration, and `wave_out_enter_callback` is what puts the
    // original arguments back.
    let thunk_va = ctx.thunk.thunk_va;
    service_wave_out(ctx)?;
    if let Some(outcome) = wave_out_enter_callback(ctx, thunk_va)? {
        return Ok(outcome);
    }
    let ms = ctx.arg_u32(0)?;
    if ms != 0
        && (ctx.kernel.current_thread == 0
            || (ctx.kernel.gx_draw_active
                && ctx.kernel.gx_draw_thread == ctx.kernel.current_thread))
    {
        let key = (
            ctx.kernel.current_thread,
            thunk_va,
            ctx.cpu.read_reg(ArmReg::Sp)?,
        );
        // A capped retained-GAPI frame and Sleep overlap rather than adding
        // their durations. Preserve Sleep's deadline when the display wait
        // retires its own continuation (which has the same thunk/SP key).
        let sleep_deadline = if ctx.kernel.framebuffer.directdraw.frame_rate_limit.is_some() {
            Some(*ctx.kernel.wait_deadlines.entry(key).or_insert_with(|| {
                if ms == u32::MAX {
                    u64::MAX
                } else {
                    monotonic_ms().saturating_add(u64::from(ms))
                }
            }))
        } else {
            None
        };
        let outcome = crate::gx::publish_held_framebuffer(ctx)?;
        if let Some(deadline) = sleep_deadline {
            ctx.kernel.wait_deadlines.insert(key, deadline);
        }
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
    }
    if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
        let display_sleep_deadline = ctx.kernel.wait_deadlines.remove(&(
            ctx.kernel.current_thread,
            thunk_va,
            ctx.cpu.read_reg(ArmReg::Sp)?,
        ));
        if let Some(thread) = ctx.kernel.threads.get_mut(index) {
            // Sleep(0) yields immediately. Positive sleeps remain ineligible
            // until host monotonic time advances; no host thread is blocked.
            // A retained-GAPI display wait has already paid part of Sleep.
            // Retire its API continuation when transferring to worker scheduling.
            thread.sleep_until_ms = display_sleep_deadline.unwrap_or_else(|| {
                if ms == u32::MAX {
                    u64::MAX
                } else {
                    monotonic_ms().saturating_add(u64::from(ms))
                }
            });
        }
    }
    if let Some(outcome) = park_worker(ctx, 0)? {
        if let Some(next) = resume_ready_worker_after_sleep(ctx)? {
            return Ok(next);
        }
        return Ok(outcome);
    }
    if ms != 0 {
        // Battlestations requests a 50 ms simulation cadence here. Returning
        // immediately on main made its water animation/gameplay depend on the
        // renderer's incidental CPU cost. Retain one deadline across retries,
        // and give runnable workers/audio/input a chance without blocking the
        // host execution thread for the entire guest sleep.
        let key = (0, thunk_va, ctx.cpu.read_reg(ArmReg::Sp)?);
        let now = monotonic_ms();
        let deadline = *ctx.kernel.wait_deadlines.entry(key).or_insert_with(|| {
            if ms == u32::MAX {
                u64::MAX
            } else {
                now.saturating_add(u64::from(ms))
            }
        });
        if now >= deadline {
            ctx.kernel.wait_deadlines.remove(&key);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if let Some(outcome) = resume_worker_reenter(ctx)? {
            return Ok(outcome);
        }
        std::thread::sleep(std::time::Duration::from_millis((deadline - now).min(1)));
        return Ok(DispatchOutcome::JumpTo(thunk_va));
    }
    if let Some(outcome) = resume_worker(ctx, 0)? {
        return Ok(outcome);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Runs only when no main guest continuation may execute. Audio completion
/// polling continues so workers waiting on wave events can become runnable.
pub(crate) fn schedule_idle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.reclaim_finished_stacks(ctx.cpu)?;
    service_wave_out(ctx)?;
    if ctx.kernel.main_thread.exit_code.is_none() && ctx.kernel.main_thread.suspend_count == 0 {
        if let Some(regs) = ctx.kernel.main_thread.saved_regs.take() {
            write_guest_regs(ctx.cpu, &regs)?;
            return Ok(DispatchOutcome::JumpTo(guest_resume_pc(ctx.cpu, &regs)));
        }
    }
    if ctx.kernel.main_thread.exit_code.is_some() && ctx.kernel.threads.iter().all(|t| t.finished) {
        let code = ctx
            .kernel
            .main_thread
            .last_exit_code
            .unwrap_or_else(|| ctx.kernel.main_thread.exit_code.unwrap());
        if let Some(entry) = ctx.kernel.begin_dll_notifications(
            ctx.cpu,
            0,
            pocket_kernel::dll_lifecycle::DllContinuation::ExitProcess(code),
        )? {
            return Ok(DispatchOutcome::JumpTo(entry));
        }
        ctx.kernel.finish_dll_process_exit(ctx.cpu, code)?;
        return Ok(DispatchOutcome::Halt);
    }
    if let Some(outcome) = resume_worker_reenter(ctx)? {
        return Ok(outcome);
    }
    // The kernel waits after releasing the process-domain API gate. Sleeping
    // here lets a suspended child repeatedly retain the gate and starve its
    // parent, which needs that same gate to resume it (Android RAMTEST).
    Ok(DispatchOutcome::JumpTo(
        pocket_kernel::THREAD_SCHEDULER_IDLE_VA,
    ))
}

pub(super) fn finish_main_thread(
    ctx: &mut CallCtx<'_>,
    code: u32,
) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.threads.iter().all(|thread| thread.finished) {
        if let Some(entry) = ctx.kernel.begin_dll_notifications(
            ctx.cpu,
            0,
            pocket_kernel::dll_lifecycle::DllContinuation::ExitProcess(code),
        )? {
            return Ok(DispatchOutcome::JumpTo(entry));
        }
        ctx.kernel.finish_dll_process_exit(ctx.cpu, code)?;
        return Ok(DispatchOutcome::Halt);
    }
    if let Some(entry) = ctx.kernel.begin_dll_notifications(
        ctx.cpu,
        3,
        pocket_kernel::dll_lifecycle::DllContinuation::FinishMain(code),
    )? {
        return Ok(DispatchOutcome::JumpTo(entry));
    }
    complete_main_thread(ctx, code)
}

pub(super) fn complete_main_thread(
    ctx: &mut CallCtx<'_>,
    code: u32,
) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.main_thread.last_exit_code = Some(code);
    ctx.kernel.main_thread.exit_code = Some(code);
    ctx.kernel.main_thread.saved_regs = None;
    ctx.kernel.message_frames.remove(&0);
    ctx.kernel.reclaim_finished_stacks(ctx.cpu)?;
    Ok(DispatchOutcome::JumpTo(
        pocket_kernel::THREAD_SCHEDULER_IDLE_VA,
    ))
}

pub(super) fn ce_set_thread_quantum(
    _ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1))
}
