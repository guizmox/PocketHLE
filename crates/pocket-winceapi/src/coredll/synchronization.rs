//! Guest events, mutexes, semaphores, critical sections, TLS and atomics.

use super::*;

pub(super) fn initialize_critical_section(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    ctx.kernel.critical_sections.insert(key, (usize::MAX, 0));
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn delete_critical_section(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    ctx.kernel.critical_sections.remove(&key);
    Ok(DispatchOutcome::ReturnedR0(0))
}
// A zero-depth lock can be reserved for a worker that was already blocked
// in EnterCriticalSection. Keep the reservation in the existing snapshot state.
pub(super) fn critical_section_available(
    kernel: &KernelState,
    owner: usize,
    current: usize,
) -> bool {
    owner == current
        || !owner
            .checked_sub(1)
            .and_then(|index| kernel.threads.get(index))
            .is_some_and(|thread| thread.started && !thread.finished && thread.suspend_count == 0)
}

fn acquire_critical_section(kernel: &mut KernelState, key: u32) -> bool {
    let current = kernel.current_thread;
    let (owner, depth) = kernel
        .critical_sections
        .get(&key)
        .copied()
        .unwrap_or((usize::MAX, 0));
    if owner != current && (depth != 0 || !critical_section_available(kernel, owner, current)) {
        return false;
    }
    kernel
        .critical_sections
        .insert(key, (current, depth.saturating_add(1)));
    true
}

pub(super) fn try_enter_critical_section(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(u32::from(
        acquire_critical_section(ctx.kernel, key),
    )))
}

pub(super) fn enter_critical_section(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    let current = ctx.kernel.current_thread;
    if acquire_critical_section(ctx.kernel, key) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if let Some(index) = current.checked_sub(1) {
        let result = park_worker_and_reevaluate(ctx)?;
        ctx.kernel.threads[index].parked_wait_handles.push(key);
        return Ok(result.unwrap_or(DispatchOutcome::ReturnedR0(0)));
    }
    if let Some(result) = resume_worker_reenter(ctx)? {
        return Ok(result);
    }
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

pub(super) fn leave_critical_section(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    let mut released = false;
    if let Some(lock) = ctx.kernel.critical_sections.get_mut(&key) {
        if lock.0 == ctx.kernel.current_thread && lock.1 != 0 {
            lock.1 -= 1;
            if lock.1 == 0 {
                lock.0 = usize::MAX;
                released = true;
            }
        }
    }
    if released {
        if let Some((index, thread)) =
            ctx.kernel
                .threads
                .iter_mut()
                .enumerate()
                .find(|(_, thread)| {
                    thread.started
                        && thread.worker_saved
                        && !thread.finished
                        && thread.suspend_count == 0
                        && thread.parked_in_pump
                        && thread.parked_wait_handles.as_slice() == [key]
                })
        {
            // Reserve the acquisition before the releasing thread can re-enter.
            // The chosen worker still resumes at its original Enter thunk.
            ctx.kernel.critical_sections.insert(key, (index + 1, 0));
            thread.parked_in_pump = false;
            thread.parked_wait_handles.clear();
            thread.sleep_until_ms = 1;
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `HANDLE CreateEventW(LPSECURITY_ATTRIBUTES, BOOL bManualReset,
///                       BOOL bInitialState, LPCWSTR lpName)`
///
/// Hands out a fake handle and remembers the event's real state, which
/// `WaitForSingleObject` needs in order to answer honestly.
fn object_name(ctx: &mut CallCtx<'_>, argument: u8) -> Result<Option<String>, KernelError> {
    let pointer = ctx.arg_u32(argument)?;
    if pointer == 0 {
        return Ok(None);
    }
    if crate::import_name(ctx.thunk).ends_with('A') {
        return Ok(Some(read_cstr_string(ctx, pointer, 260)?));
    }
    Ok(Some(String::from_utf16_lossy(&read_wstr(
        ctx, pointer, 260,
    )?)))
}

pub(super) fn create_event_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let manual_reset = ctx.arg_u32(1)? != 0;
    let initial = ctx.arg_u32(2)? != 0;
    let name = object_name(ctx, 3)?;
    if let Some(object) = name
        .as_ref()
        .and_then(|name| ctx.kernel.object_handles.named(name))
    {
        if !matches!(object, HandleObject::Event(_)) {
            set_thread_error(ctx, ERROR_INVALID_HANDLE);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let Some(handle) = ctx.kernel.object_handles.duplicate(object) else {
            set_thread_error(ctx, 8);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        set_thread_error(ctx, 183); // ERROR_ALREADY_EXISTS
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    let Some(handle) = ctx.kernel.object_handles.reserve() else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let object = HandleObject::Event(handle);
    ctx.kernel.object_handles.bind(handle, object);
    if let Some(name) = name {
        ctx.kernel.object_handles.name(name, object);
    }
    ctx.kernel.events.insert(
        handle,
        pocket_kernel::EventObject {
            manual_reset,
            signalled: initial,
        },
    );
    set_thread_error(ctx, 0);
    Ok(DispatchOutcome::ReturnedR0(handle))
}

fn open_named_object(ctx: &mut CallCtx<'_>, event: bool) -> Result<DispatchOutcome, KernelError> {
    let name = object_name(ctx, 2)?;
    let Some(object) = name.and_then(|name| ctx.kernel.object_handles.named(&name)) else {
        set_thread_error(ctx, 2);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if (event && !matches!(object, HandleObject::Event(_)))
        || (!event && !matches!(object, HandleObject::Semaphore(_)))
    {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(handle) = ctx.kernel.object_handles.duplicate(object) else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn open_event_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    open_named_object(ctx, true)
}

pub(super) fn open_semaphore_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    open_named_object(ctx, false)
}

pub(super) fn set_event(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let raw_handle = ctx.arg_u32(0)?;
    let handle = event_key(ctx.kernel, raw_handle);
    let events = ctx.kernel.events.clone();
    if let Some(mut ev) = events.get_mut(&handle) {
        ev.signalled = true;
    } else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL ResetEvent(HANDLE)`.
pub(super) fn reset_event(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let raw_handle = ctx.arg_u32(0)?;
    let handle = event_key(ctx.kernel, raw_handle);
    let events = ctx.kernel.events.clone();
    if let Some(mut ev) = events.get_mut(&handle) {
        ev.signalled = false;
    } else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL EventModify(HANDLE, DWORD action)` — the syscall that
/// `SetEvent`, `ResetEvent` and `PulseEvent` are macros over in the
/// Windows CE SDK headers.
///
/// A guest built against that SDK imports `EventModify` by ordinal and
/// never mentions the three names at all, so stubbing this out meant
/// every event those guests set or cleared was silently dropped while
/// the `SetEvent` handler next to it sat unused. Ball Busters' card
/// monitor signals its "the card checked out" event with
/// `EventModify(h, EVENT_SET)`, and with the signal going nowhere the
/// main thread's wait on it could only ever be answered by guesswork.
pub(super) fn event_modify(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const EVENT_PULSE: u32 = 1;
    const EVENT_RESET: u32 = 2;
    const EVENT_SET: u32 = 3;

    let raw_handle = ctx.arg_u32(0)?;
    let handle = event_key(ctx.kernel, raw_handle);
    let action = ctx.arg_u32(1)?;
    let events = ctx.kernel.events.clone();
    let Some(mut ev) = events.get_mut(&handle) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    match action {
        EVENT_SET => ev.signalled = true,
        EVENT_RESET => ev.signalled = false,
        // A pulse releases whoever is already waiting and leaves the
        // event clear. Only one guest thread runs at a time here, so the
        // waiters have not been able to observe anything since the last
        // scheduling point: leaving it signalled is what lets them see
        // the pulse at all, and matches what `PulseEvent` is registered
        // to do.
        EVENT_PULSE => ev.signalled = true,
        _ => {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `DWORD WaitForSingleObject(HANDLE, DWORD dwMilliseconds)`
///
/// Recognized objects complete when signalled or after a finite deadline.
/// Both main and worker calls retain their arguments while blocked; zero
/// milliseconds polls without blocking. Unknown object classes
/// retain the existing compatibility answer.
///
/// A wait that would block also doubles as a scheduling point: this
/// HLE runs one guest thread at a time, so the caller is parked and
/// the other side of the ping-pong gets the CPU.
pub(super) fn wait_for_single_object(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(pump) = &ctx.kernel.ce_runtime.probe_frames {
        pump.service_input();
    }
    if let Some(out) = crate::wininet::service(ctx)? {
        return Ok(out);
    }
    const WAIT_OBJECT_0: u32 = 0;

    service_mas_audio(ctx.kernel);
    ctx.kernel.sync_power_notifications();
    crate::shell::service(ctx);
    let thunk_va = ctx.thunk.thunk_va;
    // A wave callback returns through this same thunk. Restore its interrupted
    // call before inspecting the handle or touching the wait deadline.
    if ctx.kernel.wave_out.function_frame.is_some() {
        wave_out_enter_callback(ctx, thunk_va)?;
    }
    let handle = ctx.arg_u32(0)?;
    let timeout = ctx.arg_u32(1)?;

    if invalid_wait_handle(ctx.kernel, handle) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }

    // Driver completion can signal an event or queue a guest function.
    // Retire function-mode buffers even when the main thread has stopped
    // pumping messages. Keep the existing full service for other modes.
    if ctx.kernel.wave_out.callback_kind == WaveCallbackKind::Function {
        retire_completed_wave_buffers(ctx)?;
    } else {
        service_wave_out(ctx)?;
    }

    let known =
        handle_object(ctx.kernel, handle).is_some() || ctx.kernel.msg_queues.contains_key(&handle);
    if !known {
        // Preserve existing compatibility for object classes not modeled here.
        let key = (
            ctx.kernel.current_thread,
            ctx.thunk.thunk_va,
            ctx.cpu.read_reg(ArmReg::Sp)?,
        );
        ctx.kernel.wait_deadlines.remove(&key);
        return Ok(DispatchOutcome::ReturnedR0(WAIT_OBJECT_0));
    }
    if waitable_is_signalled(ctx.kernel, handle) {
        let result = acquire_wait_signal(ctx.kernel, handle);
        return finish_wait(ctx, result);
    }
    if timeout != 0 && !ctx.kernel.wave_out.function_done.is_empty() {
        if timeout != u32::MAX {
            let key = (
                ctx.kernel.current_thread,
                thunk_va,
                ctx.cpu.read_reg(ArmReg::Sp)?,
            );
            let now = monotonic_ms();
            let deadline = *ctx
                .kernel
                .wait_deadlines
                .entry(key)
                .or_insert_with(|| now.saturating_add(u64::from(timeout)));
            if now >= deadline {
                return finish_wait(ctx, 0x102); // WAIT_TIMEOUT
            }
        }
        if let Some(outcome) = wave_out_enter_callback(ctx, thunk_va)? {
            return Ok(outcome);
        }
    }
    block_on_wait(ctx, &[handle], false, timeout)
}

// ---------- TLS ----------

/// Slots are process-wide; values belong to the calling thread. The active
/// KData window is authoritative so inline CRT reads/writes work too.
pub(super) fn tls_alloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.sync_thread_tls(ctx.cpu)?;
    for slot in 0..TLS_SLOT_COUNT {
        if ctx.kernel.tls_slots_used & (1u64 << slot) == 0 {
            ctx.kernel.clear_tls_slot(ctx.cpu, slot)?;
            ctx.kernel.tls_slots_used |= 1u64 << slot;
            return Ok(DispatchOutcome::ReturnedR0(slot));
        }
    }
    set_thread_error(ctx, 8); // ERROR_NOT_ENOUGH_MEMORY
    Ok(DispatchOutcome::ReturnedR0(u32::MAX))
}

pub(super) fn tls_free(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let slot = ctx.arg_u32(0)?;
    free_tls_slot(ctx, slot)
}

fn free_tls_slot(ctx: &mut CallCtx<'_>, slot: u32) -> Result<DispatchOutcome, KernelError> {
    if slot >= TLS_SLOT_COUNT || ctx.kernel.tls_slots_used & (1u64 << slot) == 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.kernel.sync_thread_tls(ctx.cpu)?;
    ctx.kernel.clear_tls_slot(ctx.cpu, slot)?;
    ctx.kernel.tls_slots_used &= !(1u64 << slot);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn tls_get_value(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let slot = ctx.arg_u32(0)?;
    if slot >= TLS_SLOT_COUNT {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // CE validates only the range for Get/Set, not the allocation bitmap.
    ctx.kernel.sync_thread_tls(ctx.cpu)?;
    let bytes = ctx.cpu.read_mem(USER_KDATA_TLS_ARRAY_VA + slot * 4, 4)?;
    let value = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    set_thread_error(ctx, 0); // A NULL value is distinguishable from failure.
    Ok(DispatchOutcome::ReturnedR0(value))
}

pub(super) fn tls_set_value(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let slot = ctx.arg_u32(0)?;
    let value = ctx.arg_u32(1)?;
    if slot >= TLS_SLOT_COUNT {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.kernel.sync_thread_tls(ctx.cpu)?;
    ctx.cpu
        .write_mem(USER_KDATA_TLS_ARRAY_VA + slot * 4, &value.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

// ---------- Interlocked / atomics ----------
//
// Single-threaded HLE: just perform the op on guest memory. Real
// WinCE provides these as fast user-mode atomics through the kernel
// trap page.
fn interlocked_op<F: FnOnce(i32) -> i32>(
    ctx: &mut CallCtx<'_>,
    f: F,
) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = ctx.cpu.read_mem(p, 4)?;
    let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let new = f(v);
    ctx.cpu.write_mem(p, &new.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(new as u32))
}

pub(super) fn interlocked_increment(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    interlocked_op(ctx, |v| v.wrapping_add(1))
}

pub(super) fn interlocked_decrement(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    interlocked_op(ctx, |v| v.wrapping_sub(1))
}

/// `LONG InterlockedExchange(LONG volatile *Target, LONG Value)`
/// — write `Value` into `*Target`, return the previous value.
pub(super) fn interlocked_exchange(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let new = ctx.arg_u32(1)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = ctx.cpu.read_mem(p, 4)?;
    let old = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    ctx.cpu.write_mem(p, &new.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(old))
}

/// `LONG InterlockedExchangeAdd(LONG volatile *Addend, LONG Value)`
/// — atomically `*Addend += Value`, return the previous `*Addend`.
pub(super) fn interlocked_exchange_add(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let add = ctx.arg_u32(1)? as i32;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = ctx.cpu.read_mem(p, 4)?;
    let old = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let new = old.wrapping_add(add);
    ctx.cpu.write_mem(p, &new.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(old as u32))
}

/// `LONG InterlockedCompareExchange(LONG volatile *Destination,
///   LONG Exchange, LONG Comperand)` — if `*Destination ==
/// Comperand`, replace with `Exchange`. Return the previous
/// `*Destination`.
pub(super) fn interlocked_compare_exchange(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let exchange = ctx.arg_u32(1)?;
    let comperand = ctx.arg_u32(2)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = ctx.cpu.read_mem(p, 4)?;
    let old = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if old == comperand {
        ctx.cpu.write_mem(p, &exchange.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(old))
}

pub(super) fn create_semaphore_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let initial_count = ctx.arg_u32(1)?;
    let max_count = ctx.arg_u32(2)?;
    if (initial_count as i32) < 0 || (max_count as i32) <= 0 || initial_count > max_count {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let name = object_name(ctx, 3)?;
    if let Some(object) = name
        .as_ref()
        .and_then(|name| ctx.kernel.object_handles.named(name))
    {
        if !matches!(object, HandleObject::Semaphore(_)) {
            set_thread_error(ctx, ERROR_INVALID_HANDLE);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let Some(handle) = ctx.kernel.object_handles.duplicate(object) else {
            set_thread_error(ctx, 8);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        set_thread_error(ctx, 183);
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    let Some(handle) = ctx.kernel.object_handles.reserve() else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let object = HandleObject::Semaphore(handle);
    ctx.kernel.object_handles.bind(handle, object);
    if let Some(name) = name {
        ctx.kernel.object_handles.name(name, object);
    }
    ctx.kernel.semaphores.insert(
        handle,
        pocket_kernel::SemaphoreObject {
            count: initial_count.min(max_count),
            max_count,
        },
    );
    log::debug!("CreateSemaphore(initial={initial_count}, max={max_count}) -> 0x{handle:08x}");
    set_thread_error(ctx, 0);
    Ok(DispatchOutcome::ReturnedR0(handle))
}

/// `BOOL ReleaseSemaphore(HANDLE, LONG lReleaseCount, LPLONG lpPreviousCount)`.
///
/// The CyberSaurus mixer waits on a zero-count semaphore after submitting
/// each wave buffer. Returning success without changing the count makes
/// `WaitForSingleObject` observe an unsignalled object forever; the worker
/// then monopolizes the cooperative CPU and the main thread never reaches
/// its next GAPI frame. Keep the count bounded and report the previous
/// value when the caller asks for it.
pub(super) fn release_semaphore(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let raw_handle = ctx.arg_u32(0)?;
    let handle = semaphore_key(ctx.kernel, raw_handle);
    let release_count = ctx.arg_u32(1)? as i32;
    let previous_ptr = ctx.arg_u32(2)?;
    let state = ctx
        .kernel
        .semaphores
        .get(&handle)
        .map(|s| (s.count, s.max_count));
    let Some((previous, maximum)) = state else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if release_count <= 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let next = previous
        .checked_add(release_count as u32)
        .filter(|&n| n <= maximum);
    let Some(next) = next else {
        set_thread_error(ctx, 298);
        return Ok(DispatchOutcome::ReturnedR0(0)); // ERROR_TOO_MANY_POSTS
    };
    if previous_ptr != 0
        && ctx
            .cpu
            .write_mem(previous_ptr, &previous.to_le_bytes())
            .is_err()
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.kernel.semaphores.get_mut(&handle).unwrap().count = next;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn create_mutex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let initially_owned = ctx.arg_u32(1)? != 0;
    let name = object_name(ctx, 2)?;
    if let Some(object) = name
        .as_ref()
        .and_then(|n| ctx.kernel.object_handles.named(n))
    {
        if !matches!(object, HandleObject::Mutex(_)) {
            set_thread_error(ctx, ERROR_INVALID_HANDLE);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let Some(handle) = ctx.kernel.object_handles.duplicate(object) else {
            set_thread_error(ctx, 8);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        set_thread_error(ctx, 183);
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    let Some(handle) = ctx.kernel.object_handles.reserve() else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let object = HandleObject::Mutex(handle);
    ctx.kernel.object_handles.bind(handle, object);
    if let Some(name) = name {
        ctx.kernel.object_handles.name(name, object);
    }
    ctx.kernel.mutexes.insert(
        handle,
        pocket_kernel::MutexObject {
            owner: initially_owned.then_some((
                ctx.kernel.object_handles.process_id(),
                ctx.kernel.current_thread,
            )),
            depth: u32::from(initially_owned),
            abandoned: false,
        },
    );
    set_thread_error(ctx, 0);
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn open_mutex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = object_name(ctx, 2)?.and_then(|n| ctx.kernel.object_handles.named(&n));
    let Some(object) = object else {
        set_thread_error(ctx, 2);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !matches!(object, HandleObject::Mutex(_)) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(handle) = ctx.kernel.object_handles.duplicate(object) else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn release_mutex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let Some(HandleObject::Mutex(key)) = handle_object(ctx.kernel, handle) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let mutexes = ctx.kernel.mutexes.clone();
    let Some(mut mutex) = mutexes.get_mut(&key) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if mutex.owner
        != Some((
            ctx.kernel.object_handles.process_id(),
            ctx.kernel.current_thread,
        ))
    {
        set_thread_error(ctx, 288);
        return Ok(DispatchOutcome::ReturnedR0(0)); // ERROR_NOT_OWNER
    }
    mutex.depth -= 1;
    if mutex.depth == 0 {
        mutex.owner = None;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn mutex_owner_exited(kernel: &KernelState, owner: (u32, usize)) -> bool {
    if owner.0 == kernel.object_handles.process_id() {
        if owner.1 == 0 {
            kernel.main_thread.exit_code.is_some()
        } else {
            kernel.threads.get(owner.1 - 1).is_some_and(|t| t.finished)
        }
    } else {
        kernel
            .object_handles
            .exit_code(owner.0, Some(owner.1))
            .is_some()
    }
}

pub(super) fn mutex_ready(kernel: &KernelState, key: u32, thread: usize) -> bool {
    kernel.mutexes.get(&key).is_some_and(|mutex| {
        mutex.owner.is_none()
            || mutex.owner == Some((kernel.object_handles.process_id(), thread))
            || mutex
                .owner
                .is_some_and(|owner| mutex_owner_exited(kernel, owner))
    })
}
/// Acquiring an abandoned mutex succeeds and reports WAIT_ABANDONED.
pub(super) fn acquire_wait_signal(kernel: &mut KernelState, handle: u32) -> u32 {
    if let Some(HandleObject::Mutex(key)) = handle_object(kernel, handle) {
        let mutexes = kernel.mutexes.clone();
        let mut mutex = mutexes.get_mut(&key).unwrap();
        if mutex
            .owner
            .is_some_and(|owner| mutex_owner_exited(kernel, owner))
        {
            mutex.owner = None;
            mutex.depth = 0;
            mutex.abandoned = true;
        }
        let abandoned = mutex.abandoned;
        mutex.abandoned = false;
        mutex.owner = Some((kernel.object_handles.process_id(), kernel.current_thread));
        mutex.depth += 1;
        return if abandoned { 0x80 } else { 0 };
    }
    consume_wait_signal(kernel, handle);
    0
}

pub(super) fn tls_call(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // CE SDKs expose TlsAlloc and TlsFree as TlsCall macros. Share the
    // slot bitmap and per-thread KData values with the named imports.
    match ctx.arg_u32(0)? {
        0 => tls_alloc(ctx),
        1 => {
            let slot = ctx.arg_u32(1)?;
            free_tls_slot(ctx, slot)
        }
        _ => {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}
