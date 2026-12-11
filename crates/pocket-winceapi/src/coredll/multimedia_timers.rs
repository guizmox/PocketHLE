//! Window and multimedia timer scheduling and callbacks.

use super::*;

pub(super) fn set_timer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let id = ctx.arg_u32(1)?;
    let interval = ctx.arg_u32(2)?.max(1);
    let callback = ctx.arg_u32(3)?;
    let owner = ctx.kernel.current_thread;
    let final_id = if id == 0 {
        let mut candidate = FAKE_TIMER_BASE;
        while ctx.kernel.timers.contains_key(&(owner, hwnd, candidate)) {
            candidate = candidate.wrapping_add(1).max(1);
        }
        candidate
    } else {
        id
    };
    ctx.kernel.timers.insert(
        (owner, hwnd, final_id),
        (
            interval,
            monotonic_ms().saturating_add(interval as u64),
            callback,
        ),
    );
    Ok(DispatchOutcome::ReturnedR0(final_id))
}

pub(super) fn kill_timer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let id = ctx.arg_u32(1)?;
    let removed = ctx
        .kernel
        .timers
        .remove(&(ctx.kernel.current_thread, hwnd, id))
        .is_some();
    Ok(DispatchOutcome::ReturnedR0(removed as u32))
}

pub(super) fn timer_poll_interval(kernel: &KernelState) -> u64 {
    u64::from(
        kernel
            .timer_period_requests
            .keys()
            .next()
            .copied()
            .unwrap_or(2)
            .min(2),
    )
}
// A timer re-enters its own timeSetEvent thunk on a dedicated guest thread.
// Stack identity separates that scheduler continuation from nested guest API calls.
fn multimedia_worker(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let Some(id) = ctx.kernel.multimedia_timers.iter().find_map(|(id, t)| {
        (t.worker == ctx.kernel.current_thread
            && t.thunk == ctx.thunk.thunk_va
            && sp
                == if t.in_callback {
                    t.worker_sp - 8
                } else {
                    t.worker_sp
                })
        .then_some(*id)
    }) else {
        return Ok(None);
    };
    let mut timer = ctx.kernel.multimedia_timers[&id].clone();
    if timer.in_callback {
        ctx.cpu.write_reg(ArmReg::Sp, timer.worker_sp)?;
        ctx.cpu.write_reg(ArmReg::Cpsr, timer.cpsr)?;
        timer.in_callback = false;
        if timer.flags & 1 == 0 {
            timer.cancelled = true;
        }
    }
    let exit = ctx.kernel.threads[timer.worker - 1].exit_va;
    ctx.cpu.write_reg(ArmReg::Lr, exit)?;
    if timer.cancelled {
        ctx.kernel.multimedia_timers.remove(&id);
        ctx.cpu.write_reg(ArmReg::R0, 0)?;
        return Ok(Some(DispatchOutcome::JumpTo(exit)));
    }
    let now = monotonic_ms();
    if now < timer.deadline {
        ctx.kernel.threads[timer.worker - 1].sleep_until_ms = timer.deadline;
        ctx.kernel.multimedia_timers.insert(id, timer);
        let outcome = park_worker_at(ctx, None, Some(ctx.thunk.thunk_va))?;
        // This is a deadline wait, not a GetMessage wait requiring a message.
        ctx.kernel.threads[ctx.kernel.multimedia_timers[&id].worker - 1].parked_in_pump = false;
        return Ok(outcome);
    }
    let delay = u64::from(timer.delay);
    timer.deadline = timer
        .deadline
        .saturating_add(((now - timer.deadline) / delay + 1) * delay);
    // Event callbacks use the existing event object, not a guest function address.
    if timer.flags & 0x30 != 0 {
        let key = event_key(ctx.kernel, timer.callback);
        if let Some(mut event) = ctx.kernel.events.get_mut(&key) {
            event.signalled = true;
        }
        if timer.flags & 1 == 0 {
            timer.cancelled = true;
        }
        ctx.kernel.multimedia_timers.insert(id, timer);
        return Ok(Some(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)));
    }
    ctx.cpu.write_mem(timer.worker_sp - 8, &[0u8; 8])?;
    ctx.cpu.write_reg(ArmReg::Sp, timer.worker_sp - 8)?;
    for (reg, value) in [
        (ArmReg::R0, id),
        (ArmReg::R1, 0),
        (ArmReg::R2, timer.user),
        (ArmReg::R3, 0),
    ] {
        ctx.cpu.write_reg(reg, value)?;
    }
    ctx.cpu.write_reg(ArmReg::Lr, timer.thunk)?;
    let cpsr = (timer.cpsr & !(1 << 5)) | ((timer.callback & 1) << 5);
    ctx.cpu.write_reg(ArmReg::Cpsr, cpsr)?;
    timer.in_callback = true;
    let callback = timer.callback & !1;
    ctx.kernel.multimedia_timers.insert(id, timer);
    Ok(Some(DispatchOutcome::JumpTo(callback)))
}

pub(super) fn time_set_event(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = multimedia_worker(ctx)? {
        return Ok(outcome);
    }
    let delay = ctx.arg_u32(0)?;
    let _resolution = ctx.arg_u32(1)?;
    let callback = ctx.arg_u32(2)?;
    let user = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    // The worker callback ABI below is ARM/Thumb. Reject other architectures
    // explicitly until their five-argument callback frame is implemented.
    if ctx.cpu.arch()!=pocket_cpu::Arch::Arm || !(TIMER_MIN_PERIOD..=TIMER_MAX_PERIOD).contains(&delay)
        || callback==0 || flags & !0x131 != 0 || flags & 0x30 == 0x30
        || flags & 0x20 != 0 // PulseEvent needs waiter-only pulse semantics.
        || ctx.kernel.multimedia_timers.len()>=64
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if flags & 0x10 != 0
        && !ctx
            .kernel
            .events
            .contains_key(&event_key(ctx.kernel, callback))
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let index = ctx.kernel.threads.len();
    let thunk = ctx.thunk.thunk_va;
    let result = create_guest_thread(ctx, 0, thunk, 0, 0, 0)?;
    if !matches!(result,DispatchOutcome::ReturnedR0(handle) if handle!=0) {
        return Ok(result);
    }
    let thread = &ctx.kernel.threads[index];
    let id = thread.id;
    let timer = pocket_kernel::MultimediaTimer {
        worker: index + 1,
        worker_sp: thread.worker_regs[13],
        cpsr: thread.worker_regs[16],
        thunk: ctx.thunk.thunk_va,
        callback,
        user,
        delay,
        flags,
        deadline: monotonic_ms().saturating_add(u64::from(delay)),
        cancelled: false,
        in_callback: false,
    };
    ctx.kernel.multimedia_timers.insert(id, timer);
    if let DispatchOutcome::ReturnedR0(handle) = result {
        ctx.kernel.object_handles.close(handle);
        ctx.kernel.threads[index].handle_closed = true;
    }
    Ok(DispatchOutcome::ReturnedR0(id))
}

pub(super) fn time_kill_event(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    let joining = ctx.kernel.multimedia_timer_joins.get(&key) == Some(&id);
    let Some(timer) = ctx.kernel.multimedia_timers.get_mut(&id) else {
        ctx.kernel.multimedia_timer_joins.remove(&key);
        return Ok(DispatchOutcome::ReturnedR0(if joining { 0 } else { 11 }));
    };
    if timer.cancelled && !joining {
        return Ok(DispatchOutcome::ReturnedR0(11));
    }
    timer.cancelled = true;
    let wait =
        timer.flags & 0x100 != 0 && timer.in_callback && timer.worker != ctx.kernel.current_thread;
    let worker = timer.worker;
    if !timer.in_callback {
        ctx.kernel.threads[worker - 1].sleep_until_ms = 0;
    }
    if !wait {
        ctx.kernel.multimedia_timer_joins.remove(&key);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.kernel.multimedia_timer_joins.insert(key, id);
    if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
        ctx.kernel.threads[index].sleep_until_ms = monotonic_ms() + 1;
        let outcome = park_worker_at(ctx, None, Some(ctx.thunk.thunk_va))?;
        ctx.kernel.threads[index].parked_in_pump = false;
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
    } else if let Some(outcome) = resume_worker_reenter(ctx)? {
        return Ok(outcome);
    }
    std::thread::sleep(std::time::Duration::from_millis(1));
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

pub(super) fn time_begin_period(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let period = ctx.arg_u32(0)?;
    if !(TIMER_MIN_PERIOD..=TIMER_MAX_PERIOD).contains(&period) {
        return Ok(DispatchOutcome::ReturnedR0(TIMERR_NOCANDO));
    }
    let count = ctx.kernel.timer_period_requests.entry(period).or_insert(0);
    *count = count.saturating_add(1);
    ctx.kernel.worker_preempt_after_ms = 0;
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn time_end_period(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let period = ctx.arg_u32(0)?;
    let Some(count) = ctx.kernel.timer_period_requests.get_mut(&period) else {
        return Ok(DispatchOutcome::ReturnedR0(TIMERR_NOCANDO));
    };
    *count -= 1;
    if *count == 0 {
        ctx.kernel.timer_period_requests.remove(&period);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn time_get_dev_caps(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let output = ctx.arg_u32(0)?;
    if output == 0 || ctx.arg_u32(1)? < 8 {
        return Ok(DispatchOutcome::ReturnedR0(TIMERR_NOCANDO));
    }
    ctx.cpu.write_mem(output, &TIMER_MIN_PERIOD.to_le_bytes())?;
    ctx.cpu
        .write_mem(output + 4, &TIMER_MAX_PERIOD.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(0))
}
