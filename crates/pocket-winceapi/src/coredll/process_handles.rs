//! Guest process and thread lifecycle, handle ownership and LastError.

use super::*;

pub(super) fn get_current_permissions(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel
            .thread_proc_permissions
            .get(&ctx.kernel.current_thread)
            .copied()
            .unwrap_or(DEFAULT_PROC_PERMISSIONS),
    ))
}

pub(super) fn set_proc_permissions(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let mask = ctx.arg_u32(0)?;
    let previous = ctx
        .kernel
        .thread_proc_permissions
        .insert(ctx.kernel.current_thread, mask)
        .unwrap_or(DEFAULT_PROC_PERMISSIONS);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn set_kmode(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let enabled = ctx.arg_u32(0)? != 0;
    match ctx.cpu.set_kernel_mode(enabled) {
        Ok(previous) => Ok(DispatchOutcome::ReturnedR0(u32::from(previous))),
        Err(pocket_cpu::CpuError::Unsupported(_)) => {
            set_thread_error(ctx, ERROR_NOT_SUPPORTED);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn set_thread_error(ctx: &mut CallCtx<'_>, error: u32) {
    ctx.kernel.set_last_error(error);
}

pub(super) fn get_last_error(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(ctx.kernel.last_error()))
}

pub(super) fn set_last_error(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let error = ctx.arg_u32(0)?;
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn handle_object(kernel: &KernelState, handle: u32) -> Option<HandleObject> {
    if handle == FAKE_CURRENT_THREAD_HANDLE {
        return Some(HandleObject::Thread(kernel.current_thread));
    }
    if handle == FAKE_CURRENT_PROCESS_HANDLE || handle == pocket_kernel::CE_CURRENT_PROCESS_HANDLE {
        return Some(HandleObject::CurrentProcess);
    }
    if kernel.object_handles.contains(handle) {
        let object = kernel.object_handles.get(handle);
        if matches!(
            object,
            Some(HandleObject::File(_) | HandleObject::RemoteFile(..))
        ) && !kernel.vfs.is_open(handle)
        {
            return None;
        }
        if matches!(
            object,
            Some(HandleObject::Device(_) | HandleObject::RemoteDevice(..))
        ) && !kernel.vfs.is_handle(handle)
        {
            return None;
        }
        if let Some(HandleObject::RemoteProcess(pid)) = object {
            if let Some((&key, _)) = kernel
                .child_processes
                .iter()
                .find(|(key, _)| kernel.object_handles.child_id(**key) == Some(pid))
            {
                return Some(HandleObject::ChildProcess(key));
            }
        }
        if let Some(HandleObject::RemoteThread(pid, 0)) = object {
            if let Some((&key, _)) = kernel
                .child_processes
                .iter()
                .find(|(key, _)| kernel.object_handles.child_id(**key) == Some(pid))
            {
                return Some(HandleObject::ChildThread(key));
            }
        }
        return object;
    }
    if let Some(index) = kernel
        .threads
        .iter()
        .position(|t| t.handle == handle && !t.handle_closed)
    {
        return Some(HandleObject::Thread(index + 1));
    }
    if kernel
        .child_processes
        .get(&handle)
        .is_some_and(|c| !c.process_handle_closed)
    {
        return Some(HandleObject::ChildProcess(handle));
    }
    if let Some((&process, _)) = kernel
        .child_processes
        .iter()
        .find(|(_, c)| c.thread_handle == handle && !c.thread_handle_closed)
    {
        return Some(HandleObject::ChildThread(process));
    }
    if kernel.vfs.is_open(handle) {
        return Some(HandleObject::File(handle));
    }
    if kernel.vfs.is_handle(handle) {
        return Some(HandleObject::Device(handle));
    }
    if kernel.object_handles.known_elsewhere(handle) {
        return None;
    }
    if kernel.mutexes.contains_key(&handle) {
        return Some(HandleObject::Mutex(handle));
    }
    if kernel.events.contains_key(&handle) {
        return Some(HandleObject::Event(handle));
    }
    if kernel.semaphores.contains_key(&handle) {
        return Some(HandleObject::Semaphore(handle));
    }
    None
}

pub(crate) fn event_key(kernel: &KernelState, handle: u32) -> u32 {
    match handle_object(kernel, handle) {
        Some(HandleObject::Event(key)) => key,
        _ => u32::MAX,
    }
}

pub(super) fn semaphore_key(kernel: &KernelState, handle: u32) -> u32 {
    match handle_object(kernel, handle) {
        Some(HandleObject::Semaphore(key)) => key,
        _ => u32::MAX,
    }
}

pub(super) fn thread_object_index(kernel: &KernelState, handle: u32) -> Option<usize> {
    match handle_object(kernel, handle) {
        Some(HandleObject::Thread(index)) => Some(index),
        _ => None,
    }
}

// CE programs also pass the thread ID read from KData to the sampling
// APIs. Resolve only live local IDs, giving explicit handles precedence.
fn thread_control_index(kernel: &KernelState, handle: u32) -> Option<usize> {
    match handle_object(kernel, handle) {
        Some(HandleObject::Thread(index)) => Some(index),
        None if handle == 0 => None,
        Some(_) => None,
        None => {
            let (pid, index) = kernel.object_handles.thread_by_id(handle)?;
            (pid == kernel.object_handles.process_id()).then_some(index)
        }
    }
}

pub(super) fn close_owned_handle(kernel: &mut KernelState, handle: u32) -> bool {
    if handle == FAKE_CURRENT_THREAD_HANDLE
        || handle == FAKE_CURRENT_PROCESS_HANDLE
        || handle == pocket_kernel::CE_CURRENT_PROCESS_HANDLE
    {
        return false;
    }
    let Some(object) = handle_object(kernel, handle) else {
        return false;
    };
    kernel.object_handles.bind(handle, object);
    let Some((_, last)) = kernel.object_handles.close(handle) else {
        return false;
    };
    kernel.forget_crt_stream(handle);
    match object {
        HandleObject::Thread(index) => {
            if let Some(thread) = index.checked_sub(1).and_then(|i| kernel.threads.get_mut(i)) {
                if thread.handle == handle {
                    thread.handle_closed = true;
                }
            }
        }
        HandleObject::ChildProcess(key) => {
            if handle == key {
                if let Some(child) = kernel.child_processes.get_mut(&key) {
                    child.process_handle_closed = true;
                }
            }
            if last {
                kernel.events.remove(&key);
            }
        }
        HandleObject::ChildThread(key) => {
            if let Some(child) = kernel.child_processes.get_mut(&key) {
                if child.thread_handle == handle {
                    child.thread_handle_closed = true;
                }
                if last {
                    kernel.events.remove(&child.thread_handle);
                }
            }
        }
        HandleObject::Event(key) => {
            if last {
                kernel.remove_directory_watch(key);
                kernel.events.remove(&key);
            }
        }
        HandleObject::Semaphore(key) => {
            if last {
                kernel.semaphores.remove(&key);
            }
        }
        HandleObject::Mutex(key) => {
            if last {
                kernel.mutexes.remove(&key);
            }
        }
        HandleObject::File(_) | HandleObject::RemoteFile(..) => {
            kernel.vfs.close(handle);
        }
        HandleObject::Device(_) | HandleObject::RemoteDevice(..) => {
            let stream = kernel
                .vfs
                .is_mp3_decoder(handle)
                .then(|| kernel.vfs.mp3_stream_key(handle));
            if last {
                if let Some(key) = stream {
                    kernel.audio.stop_mas_stream(key);
                }
            }
            kernel.vfs.close(handle);
            if let Some(key) = stream {
                if !kernel
                    .vfs
                    .mp3_decoder_handles()
                    .iter()
                    .any(|&h| kernel.vfs.mp3_stream_key(h) == key)
                {
                    kernel.audio.detach_mas_stream(key);
                }
            }
        }
        HandleObject::RemoteProcess(_) | HandleObject::RemoteThread(..) => {}
        HandleObject::Mapping(_) => {
            if let Some(file) = kernel.vfs.take_section_file(handle) {
                close_owned_handle(kernel, file);
            }
        }
        HandleObject::CurrentProcess | HandleObject::ApiSet(_) | HandleObject::ApiObject { .. } => {
        }
    }
    true
}

/// Resolve a process handle to its namespace, rather than copying local keys.
fn process_namespace(kernel: &KernelState, handle: u32) -> Option<u32> {
    let local = kernel.object_handles.process_id();
    if matches!(kernel.ce_version, Some((6, _, _)))
        && kernel.ce_runtime.ne2000_probe.is_some()
        && handle == local
    {
        return Some(local);
    }
    match handle_object(kernel, handle)? {
        HandleObject::CurrentProcess => Some(kernel.object_handles.process_id()),
        HandleObject::ChildProcess(key) => kernel.object_handles.child_id(key),
        HandleObject::RemoteProcess(pid) => Some(pid),
        _ => None,
    }
}

// Each guest address space exposes one local CE process slot. As with
// MapPtrToProcess, never turn a remote process reference into a local VA.
const LOCAL_PROCESS_INDEX: u32 = 0;
const SLOT_SIZE: u32 = 1 << 25;

pub(super) fn get_process_index_from_id(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let process = ctx.arg_u32(0)?;
    let local = ctx.kernel.object_handles.process_id();
    if process == local || process_namespace(ctx.kernel, process) == Some(local) {
        Ok(DispatchOutcome::ReturnedR0(LOCAL_PROCESS_INDEX))
    } else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        Ok(DispatchOutcome::ReturnedR0(u32::MAX))
    }
}

pub(super) fn get_process_id_from_index(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(0)? == LOCAL_PROCESS_INDEX {
        Ok(DispatchOutcome::ReturnedR0(
            ctx.kernel.object_handles.process_id(),
        ))
    } else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        Ok(DispatchOutcome::ReturnedR0(0))
    }
}

/// Older CE libraries qualify application callbacks with (index + 1) << 25.
/// Only recover an unmapped alias of executable code in the local image.
/// A real mapping at the supplied VA always wins, including non-executable data.
pub(super) fn local_callback_address(ctx: &CallCtx<'_>, address: u32) -> u32 {
    let entry = address & !1;
    let base = (LOCAL_PROCESS_INDEX + 1) * SLOT_SIZE;
    if ctx.cpu.arch() != pocket_cpu::Arch::Arm
        || !(base..base + SLOT_SIZE).contains(&entry)
        || matches!(ctx.kernel.ce_version, Some((6.., _, _)))
        || !matches!(
            ctx.cpu.check_guest_access(entry, 1, Prot::empty()),
            Err(pocket_cpu::CpuError::BadMemory { .. })
        )
    {
        return address;
    }
    let local = entry - base;
    let size = if address & 1 == 0 { 4 } else { 2 };
    if local < ctx.kernel.image_base
        || !local.is_multiple_of(size)
        || local + size > ctx.kernel.image_base.saturating_add(ctx.kernel.image_size)
        || ctx.cpu.check_guest_access(local, size, Prot::EXEC).is_err()
    {
        return address;
    }
    address - base
}

pub(super) fn map_caller_ptr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let length = ctx.arg_u32(1)?;
    validate_legacy_local_pointer(ctx, pointer, length)
}

pub(super) fn map_ptr_to_process(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let process = ctx.arg_u32(1)?;
    if process_namespace(ctx.kernel, process) != Some(ctx.kernel.object_handles.process_id()) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if pointer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    validate_legacy_local_pointer(ctx, pointer, 1)
}

fn validate_legacy_local_pointer(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    length: u32,
) -> Result<DispatchOutcome, KernelError> {
    // Implicit native calls are routed only within one guest address space.
    // Their caller VA is already valid in that space if the range is mapped.
    if !matches!(ctx.kernel.ce_version, Some((2, 11, _) | (3 | 4, _, _)))
        || !crate::guest_memory::access(ctx, pointer, length.max(1), Prot::READ)?
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(pointer))
}

fn close_namespace_handle(kernel: &mut KernelState, pid: u32, handle: u32) {
    if pid == kernel.object_handles.process_id() {
        close_owned_handle(kernel, handle);
        return;
    }
    if let Some((object, last)) = kernel.object_handles.close_in(pid, handle) {
        if last {
            match object {
                HandleObject::Event(key) => {
                    kernel.remove_directory_watch(key);
                    kernel.events.remove(&key);
                }
                HandleObject::Semaphore(key) => {
                    kernel.semaphores.remove(&key);
                }
                HandleObject::Mutex(key) => {
                    kernel.mutexes.remove(&key);
                }
                _ => {}
            }
        }
    }
}

pub(super) fn duplicate_handle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let source_process = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    let target_process = ctx.arg_u32(2)?;
    let output = ctx.arg_u32(3)?;
    let _access = ctx.arg_u32(4)?;
    let _inherit = ctx.arg_u32(5)?;
    let flags = ctx.arg_u32(6)?;
    ctx.kernel.sync_transferred_handles();
    let local = ctx.kernel.object_handles.process_id();
    let source_pid = process_namespace(ctx.kernel, source_process);
    let target_pid = process_namespace(ctx.kernel, target_process);
    let object = source_pid.and_then(|pid| {
        if pid == local {
            handle_object(ctx.kernel, source)
        } else {
            ctx.kernel.object_handles.get_in(pid, source)
        }
    });
    if source_pid == Some(local) {
        ctx.kernel.publish_handles();
    }
    let close_source = flags & 1 != 0;
    let mut error = if source_pid.is_none() || target_pid.is_none() {
        Some(ERROR_INVALID_HANDLE)
    } else if !ctx.kernel.object_handles.is_active(source_pid.unwrap())
        || !ctx.kernel.object_handles.is_active(target_pid.unwrap())
    {
        Some(ERROR_INVALID_HANDLE)
    } else if object.is_none() {
        Some(ERROR_INVALID_HANDLE)
    } else if flags & !3 != 0 || (output == 0 && !close_source) {
        Some(ERROR_INVALID_PARAMETER)
    } else {
        None
    };
    let file_object = object.filter(|o| {
        matches!(
            o,
            HandleObject::File(_)
                | HandleObject::RemoteFile(..)
                | HandleObject::Device(_)
                | HandleObject::RemoteDevice(..)
        )
    });
    let file = file_object.and_then(|o| {
        if source_pid == Some(local) {
            ctx.kernel.vfs.export_handle(source).map(|file| {
                if ctx.kernel.vfs.is_mp3_decoder(source) {
                    let key = ctx.kernel.vfs.mp3_stream_key(source);
                    file.with_mas(key, ctx.kernel.audio.export_mas_stream(key))
                } else {
                    file
                }
            })
        } else {
            ctx.kernel.object_handles.file(o)
        }
    });
    if error.is_none() && output != 0 && file_object.is_some() {
        if file.is_none() {
            error = Some(ERROR_NOT_SUPPORTED);
        }
    }
    if let Some(error) = error {
        if close_source {
            if let Some(pid) = source_pid {
                close_namespace_handle(ctx.kernel, pid, source);
            }
        }
        set_thread_error(ctx, error);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if output == 0 {
        close_namespace_handle(ctx.kernel, source_pid.unwrap(), source);
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let Some(alias) = ctx.kernel.object_handles.reserve() else {
        if close_source {
            close_namespace_handle(ctx.kernel, source_pid.unwrap(), source);
        }
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if ctx.cpu.write_mem(output, &alias.to_le_bytes()).is_err() {
        if close_source {
            close_namespace_handle(ctx.kernel, source_pid.unwrap(), source);
        }
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let object = object.unwrap();
    // Bind the source before its first duplication, including legacy handles.
    if source_pid == Some(local)
        && source != FAKE_CURRENT_THREAD_HANDLE
        && source != FAKE_CURRENT_PROCESS_HANDLE
        && source != pocket_kernel::CE_CURRENT_PROCESS_HANDLE
    {
        ctx.kernel.object_handles.bind(source, object);
    }
    ctx.kernel
        .object_handles
        .bind_in(target_pid.unwrap(), alias, object);
    if let Some(file) = file {
        ctx.kernel
            .object_handles
            .queue_file(target_pid.unwrap(), alias, file);
        ctx.kernel.sync_transferred_handles();
    }
    if close_source {
        close_namespace_handle(ctx.kernel, source_pid.unwrap(), source);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn remote_thread_target(kernel: &KernelState, handle: u32) -> Option<(u32, usize)> {
    match handle_object(kernel, handle)? {
        HandleObject::RemoteThread(pid, index) => Some((pid, index)),
        HandleObject::ChildThread(key) => Some((kernel.object_handles.child_id(key)?, 0)),
        _ => None,
    }
}

fn ce_thread_priority_target(kernel: &KernelState, handle: u32) -> Option<(u32, usize)> {
    thread_object_index(kernel, handle)
        .map(|index| (kernel.object_handles.process_id(), index))
        .or_else(|| remote_thread_target(kernel, handle))
}

pub(super) fn ce_set_thread_priority(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let Ok(priority) = u8::try_from(ctx.arg_u32(1)?) else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let updated = ce_thread_priority_target(ctx.kernel, handle)
        .and_then(|(pid, index)| {
            ctx.kernel
                .object_handles
                .ce_thread_priority(pid, index, Some(priority))
        })
        .is_some();
    if !updated {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(updated)))
}

// CE's legacy eight levels are 0 (time-critical) through 7 (idle), not
// desktop Win32's relative -15..15 constants. They map onto CE3 levels 248..255.
pub(super) fn set_thread_priority(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let priority = ctx.arg_u32(1)?;
    if priority > 7 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.write_arg(1, priority + 248)?;
    ce_set_thread_priority(ctx)
}

pub(super) fn get_thread_priority(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = ce_get_thread_priority(ctx)?;
    let DispatchOutcome::ReturnedR0(priority) = result else {
        return Ok(result);
    };
    Ok(DispatchOutcome::ReturnedR0(
        if priority == i32::MAX as u32 {
            priority
        } else {
            priority.saturating_sub(248)
        },
    ))
}

pub(super) fn ce_get_thread_priority(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let Some(priority) = ce_thread_priority_target(ctx.kernel, handle).and_then(|(pid, index)| {
        ctx.kernel
            .object_handles
            .ce_thread_priority(pid, index, None)
    }) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(i32::MAX as u32));
    };
    Ok(DispatchOutcome::ReturnedR0(u32::from(priority)))
}

fn remote_suspend_result(
    ctx: &mut CallCtx<'_>,
    pid: u32,
    index: usize,
    suspend: bool,
) -> DispatchOutcome {
    match ctx
        .kernel
        .object_handles
        .change_remote_suspend(pid, index, suspend)
    {
        Ok(previous) => DispatchOutcome::ReturnedR0(previous),
        Err(error) => {
            set_thread_error(ctx, error);
            DispatchOutcome::ReturnedR0(u32::MAX)
        }
    }
}

/// Read a parked local ARM thread without changing its suspend count.
/// In the CE ARM CONTEXT, R0..R12 precede SP, LR, PC and PSR. Floating
/// point state is not part of the scheduler's register snapshot.
pub(super) fn get_thread_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const ARM: u32 = 0x40;
    const CONTROL: u32 = 1;
    const INTEGER: u32 = 2;
    let handle = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let fail = |ctx: &mut CallCtx<'_>, error| {
        set_thread_error(ctx, error);
        Ok(DispatchOutcome::ReturnedR0(0))
    };
    if ctx.cpu.arch() != pocket_cpu::Arch::Arm || remote_thread_target(ctx.kernel, handle).is_some()
    {
        return fail(ctx, ERROR_NOT_SUPPORTED);
    }
    let Some(index) = thread_control_index(ctx.kernel, handle) else {
        return fail(ctx, ERROR_INVALID_HANDLE);
    };
    let saved = if index == 0 {
        let main = &ctx.kernel.main_thread;
        if main.exit_code.is_some() {
            return fail(ctx, ERROR_INVALID_HANDLE);
        }
        main.saved_regs.filter(|_| main.suspend_count != 0)
    } else {
        let Some(worker) = ctx.kernel.threads.get(index - 1).filter(|t| !t.finished) else {
            return fail(ctx, ERROR_INVALID_HANDLE);
        };
        (worker.worker_saved && worker.suspend_count != 0).then_some(worker.worker_regs)
    };
    let Some(regs) = saved else {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    };
    if !crate::guest_memory::access(ctx, out, 4, Prot::READ)? {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }
    let flags = ctx.cpu.read_u32_le(out)?;
    if flags & ARM == 0 || flags & (CONTROL | INTEGER) == 0 {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }
    if flags & !(ARM | CONTROL | INTEGER) != 0 {
        return fail(ctx, ERROR_NOT_SUPPORTED);
    }
    let first = if flags & INTEGER != 0 { 0 } else { 13 };
    let end = if flags & CONTROL != 0 { 17 } else { 13 };
    let Some(dest) = out.checked_add(4 + first * 4) else {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    };
    if !crate::guest_memory::access(ctx, dest, (end - first) * 4, Prot::WRITE)? {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }
    let mut bytes = [0; 17 * 4];
    let words = &regs[first as usize..end as usize];
    for (dst, reg) in bytes.chunks_exact_mut(4).zip(words) {
        dst.copy_from_slice(&reg.to_le_bytes());
    }
    ctx.cpu.write_mem(dest, &bytes[..words.len() * 4])?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// Suspension is counted; only suspending the current thread parks the caller.
pub(super) fn suspend_thread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if let Some((pid, index)) = remote_thread_target(ctx.kernel, handle) {
        return Ok(remote_suspend_result(ctx, pid, index, true));
    }
    let target = thread_control_index(ctx.kernel, handle);
    if target == Some(0) {
        let previous = ctx.kernel.main_thread.suspend_count;
        if ctx.kernel.main_thread.exit_code.is_some() || previous == MAXIMUM_SUSPEND_COUNT {
            set_thread_error(
                ctx,
                if previous == MAXIMUM_SUSPEND_COUNT {
                    156
                } else {
                    ERROR_INVALID_HANDLE
                },
            );
            return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
        }
        if previous == 0 {
            let mut regs = if ctx.kernel.current_thread == 0 {
                read_guest_regs(ctx.cpu)?
            } else {
                ctx.kernel.threads[ctx.kernel.current_thread - 1].saved_regs
            };
            if ctx.kernel.current_thread == 0 {
                regs[0] = previous;
                regs[15] = regs[14];
            }
            ctx.kernel.main_thread.saved_regs = Some(regs);
        }
        ctx.kernel.main_thread.suspend_count += 1;
        ctx.kernel
            .object_handles
            .set_thread_count(0, ctx.kernel.main_thread.suspend_count);
        if ctx.kernel.current_thread == 0 {
            return Ok(DispatchOutcome::JumpTo(
                pocket_kernel::THREAD_SCHEDULER_IDLE_VA,
            ));
        }
        return Ok(DispatchOutcome::ReturnedR0(previous));
    }
    let Some(index) = target.and_then(|i| i.checked_sub(1)) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    };
    let thread = &mut ctx.kernel.threads[index];
    if thread.finished {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let previous = thread.suspend_count;
    if previous == MAXIMUM_SUSPEND_COUNT {
        set_thread_error(ctx, 156); // ERROR_SIGNAL_REFUSED: count limit reached.
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    thread.suspend_count += 1;
    ctx.kernel
        .object_handles
        .set_thread_count(index + 1, thread.suspend_count);
    thread.started = false;
    if ctx.kernel.current_thread == index + 1 {
        if let Some(outcome) = park_worker(ctx, previous)? {
            return Ok(outcome);
        }
    }
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn resume_thread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if let Some((pid, index)) = remote_thread_target(ctx.kernel, handle) {
        return Ok(remote_suspend_result(ctx, pid, index, false));
    }
    let target = thread_control_index(ctx.kernel, handle);
    if target == Some(0) {
        if ctx.kernel.main_thread.exit_code.is_some() {
            set_thread_error(ctx, ERROR_INVALID_HANDLE);
            return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
        }
        let previous = ctx.kernel.main_thread.suspend_count;
        ctx.kernel.main_thread.suspend_count = previous.saturating_sub(1);
        ctx.kernel
            .object_handles
            .set_thread_count(0, ctx.kernel.main_thread.suspend_count);
        return Ok(DispatchOutcome::ReturnedR0(previous));
    }
    let Some(index) = target.and_then(|i| i.checked_sub(1)) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    };
    let thread = &mut ctx.kernel.threads[index];
    if thread.finished {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let previous = thread.suspend_count;
    thread.suspend_count = previous.saturating_sub(1);
    ctx.kernel
        .object_handles
        .set_thread_count(index + 1, thread.suspend_count);
    thread.started = thread.suspend_count == 0;
    if thread.started && ctx.kernel.current_thread == 0 {
        ctx.kernel.worker_preempt_after_ms = ctx
            .kernel
            .worker_preempt_after_ms
            .max(monotonic_ms().saturating_add(timer_poll_interval(ctx.kernel)));
    }
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn exit_process(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let code = ctx.arg_u32(0)?;
    log::info!("ExitProcess called by guest (code 0x{code:08x})");
    Ok(DispatchOutcome::JumpTo(
        pocket_kernel::PROCESS_EXIT_TRAMPOLINE_VA,
    ))
}

/// TerminateProcess has two arguments; ExitProcess has one.
pub(super) fn terminate_process(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let code = ctx.arg_u32(1)?;
    let target = process_namespace(ctx.kernel, handle);
    if let Some(pid) = target.filter(|&pid| pid != ctx.kernel.object_handles.process_id()) {
        let ok = ctx
            .kernel
            .object_handles
            .terminate_remote_process(pid, code);
        if !ok {
            set_thread_error(ctx, ERROR_INVALID_HANDLE);
        }
        return Ok(DispatchOutcome::ReturnedR0(ok as u32));
    }
    if target != Some(ctx.kernel.object_handles.process_id()) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.kernel.record_process_exit(code);
    Ok(DispatchOutcome::Halt)
}

/// OS sdlaunch.dll forwards four arguments to CreateProcessW. PocketHLE
/// suspends the preserved parent while its foreground child executes.
pub(super) fn sd_create_process(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let application = ctx.arg_u32(0)?;
    let command = ctx.arg_u32(1)?;
    let flags = ctx.arg_u32(2)?;
    let process_info = ctx.arg_u32(3)?;
    if !ctx.kernel.process_launch_enabled || application == 0 || command == 0 || process_info == 0 {
        log::warn!("SDCreateProcess: foreground handoff unavailable or invalid arguments");
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let name = String::from_utf16_lossy(&read_wstr(ctx, application, 1024)?);
    let arguments = String::from_utf16_lossy(&read_wstr(ctx, command, 1024)?);
    log::info!(
        "SDCreateProcess(application={name:?}, command_line={arguments:?}, flags=0x{flags:x})"
    );
    if flags != 0 {
        log::warn!("SDCreateProcess: unsupported creation flags");
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(path) = ctx.kernel.vfs.resolve(&name).filter(|path| path.is_file()) else {
        log::warn!("SDCreateProcess: executable not found: {name:?}");
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let image = match pocket_pe::load_file(&path) {
        Ok(image)
            if image.entry_point != 0
                && matches!(
                    image.machine,
                    pocket_pe::machine::ARM
                        | pocket_pe::machine::THUMB
                        | pocket_pe::machine::ARMNT
                        | pocket_pe::machine::MIPS_R3000
                        | pocket_pe::machine::MIPS_R4000
                ) =>
        {
            image
        }
        _ => {
            log::warn!(
                "SDCreateProcess: unsupported or protected executable: {}",
                path.display()
            );
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    drop(image);
    let Some((process_handle, child_table)) = ctx.kernel.object_handles.new_child() else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let id = child_table.process_id();
    let thread_handle = process_handle + 1;
    let mut info = [0u8; 16];
    for (slot, value) in [
        process_handle,
        thread_handle,
        id,
        child_table.thread_id(0).unwrap(),
    ]
    .iter()
    .enumerate()
    {
        info[slot * 4..slot * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    // Commit only after all guest writes have succeeded.
    if let Err(error) = ctx.cpu.write_mem(process_info, &info) {
        child_table.mark_inactive();
        return Err(error.into());
    }
    ctx.kernel.next_process_id = id + 1;
    ctx.kernel
        .object_handles
        .bind(process_handle, HandleObject::ChildProcess(process_handle));
    ctx.kernel
        .object_handles
        .bind(thread_handle, HandleObject::ChildThread(process_handle));
    ctx.kernel.child_processes.insert(
        process_handle,
        pocket_kernel::ChildProcess {
            thread_handle,
            exit_code: None,
            process_handle_closed: false,
            thread_handle_closed: false,
        },
    );
    for handle in [process_handle, thread_handle] {
        ctx.kernel.events.insert(
            handle,
            pocket_kernel::EventObject {
                manual_reset: true,
                signalled: false,
            },
        );
    }
    ctx.kernel.pending_process_launch = Some(pocket_kernel::ProcessLaunch {
        executable: path,
        guest_path: name,
        process_handle,
        thread_handle,
        concurrent: false,
        command_line: arguments,
        creation_flags: flags,
        call_key: Some((
            ctx.kernel.current_thread,
            ctx.thunk.thunk_va,
            ctx.cpu.read_reg(ArmReg::Sp)?,
        )),
    });
    log::info!(
        "SDCreateProcess: suspending parent for selected child process 0x{process_handle:08x}"
    );
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn get_exit_code_process(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    if output == 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let code = match handle_object(ctx.kernel, handle) {
        Some(HandleObject::CurrentProcess) => Some(ctx.kernel.process_exit_code.unwrap_or(259)),
        Some(HandleObject::ChildProcess(key)) => ctx
            .kernel
            .child_processes
            .get(&key)
            .map(|c| c.exit_code.unwrap_or(259)),
        Some(HandleObject::RemoteProcess(pid)) => Some(
            ctx.kernel
                .object_handles
                .exit_code(pid, None)
                .unwrap_or(259),
        ),
        _ => None,
    };
    let Some(code) = code else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if ctx.cpu.write_mem(output, &code.to_le_bytes()).is_err() {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn ce_run_app_at_time(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let app = ctx.arg_u32(0)?;
    let time = ctx.arg_u32(1)?;
    let Some(name) = crate::guest_memory::text(ctx, app, 1025)?.filter(|s| !s.is_empty()) else {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let name = name.replace('/', "\\");
    let event = pocket_kernel::ce_services::Context::named_event(&name);
    if event.is_some_and(str::is_empty) {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let key = name.to_lowercase();
    if time == 0 {
        ctx.kernel.scheduled_process_launches.remove(&key);
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if event.is_none() && !ctx.kernel.process_launch_enabled {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !crate::guest_memory::access(ctx, time, 16, Prot::READ)? {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let raw = ctx.cpu.read_mem(time, 16)?;
    let st = std::array::from_fn(|i| u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]));
    let Some(deadline) = crate::datetime::checked_filetime(st)
        .and_then(pocket_kernel::ce_services::system_time_from_filetime)
    else {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let now = ctx
        .kernel
        .object_handles
        .services
        .utc_now()
        .map_err(|e| KernelError::Dispatch(format!("device clock: {e}")))?;
    let deadline = if event.is_none()
        && deadline
            <= now
                .checked_add(std::time::Duration::from_secs(10))
                .unwrap_or(now)
    {
        now
    } else {
        deadline
    };
    ctx.kernel
        .scheduled_process_launches
        .insert(key, (deadline, name));
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn create_process_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    if let Some(result) = ctx.kernel.process_launch_results.remove(&key) {
        let handle = match result {
            Ok(handle) => handle,
            Err(error) => {
                set_thread_error(ctx, error);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        };
        let table = ctx.kernel.object_handles.child(handle).unwrap();
        let mut info = [0u8; 16];
        for (slot, value) in [
            handle,
            handle + 1,
            table.process_id(),
            table.thread_id(0).unwrap(),
        ]
        .iter()
        .enumerate()
        {
            info[slot * 4..slot * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        let output = ctx.arg_u32(9)?;
        if output != 0 && ctx.cpu.write_mem(output, &info).is_err() {
            table.terminate_remote_process(table.process_id(), 0xc0000001);
            table.allow_start();
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        ctx.kernel
            .object_handles
            .bind(handle, HandleObject::ChildProcess(handle));
        ctx.kernel
            .object_handles
            .bind(handle + 1, HandleObject::ChildThread(handle));
        ctx.kernel.child_processes.insert(
            handle,
            pocket_kernel::ChildProcess {
                thread_handle: handle + 1,
                exit_code: None,
                process_handle_closed: false,
                thread_handle_closed: false,
            },
        );
        // CE permits a NULL PROCESS_INFORMATION. ceshell's Help command
        // launches peghelp this way; the runner still owns the live process,
        // while the caller receives no process/thread handle references.
        if output == 0 {
            close_owned_handle(ctx.kernel, handle + 1);
            close_owned_handle(ctx.kernel, handle);
        }
        table.allow_start();
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let app = ctx.arg_u32(0)?;
    let command = ctx.arg_u32(1)?;
    let flags = ctx.arg_u32(5)?;
    if !ctx.kernel.process_launch_enabled {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if app == 0
        || [2, 3, 4, 6, 7]
            .iter()
            .any(|&arg| ctx.arg_u32(arg).map_or(true, |v| v != 0))
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let output = ctx.arg_u32(9)?;
    if output != 0 && !crate::guest_memory::access(ctx, output, 16, Prot::WRITE)? {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // CE has no desktop startup options. A neutral STARTUPINFOW from
    // shared Win32/CE code is equivalent to NULL; reject actual unsupported
    // options rather than rejecting an otherwise executable child launch.
    let startup = ctx.arg_u32(8)?;
    if startup != 0 {
        let Ok(info) = ctx.cpu.read_mem(startup, 68) else {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        if u32::from_le_bytes(info[..4].try_into().unwrap()) != 68 {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if info[4..].iter().any(|byte| *byte != 0) {
            set_thread_error(ctx, ERROR_NOT_SUPPORTED);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    // A GUI child has no console to inherit; CREATE_NEW_CONSOLE does not
    // change its execution or suspension state.
    if flags & !(CREATE_SUSPENDED | 0x10) != 0 {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if ctx.kernel.dll_notification_frame.is_some() || !ctx.kernel.module_attach_frames.is_empty() {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let name = match read_wstr(ctx, app, 1024) {
        Ok(v) => String::from_utf16_lossy(&v),
        Err(_) => {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    let command_line = if command == 0 {
        String::new()
    } else {
        match read_wstr(ctx, command, 1024) {
            Ok(v) => String::from_utf16_lossy(&v),
            Err(_) => {
                set_thread_error(ctx, ERROR_INVALID_PARAMETER);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        }
    };
    log::debug!(
        "CreateProcessW(application={name:?}, command_line={command_line:?}, caller={:#x})",
        ctx.cpu.read_reg(ArmReg::Lr)?
    );
    queue_child_launch(ctx, name, command_line, flags, key)
}

fn resolve_application(
    vfs: &pocket_kernel::vfs::Vfs,
    name: &str,
) -> Option<(String, std::path::PathBuf)> {
    if !name.is_empty() && !name.contains(['\\', '/', ':']) && !matches!(name, "." | "..") {
        for guest in [format!(r"\Windows\{name}"), format!(r"\{name}")] {
            if let Some(path) = vfs.resolve_mounted_file(&guest) {
                return Some((guest, path));
            }
        }
    }
    vfs.resolve(name)
        .filter(|p| p.is_file())
        .map(|path| (name.to_owned(), path))
}

pub(super) fn queue_child_launch(
    ctx: &mut CallCtx<'_>,
    name: String,
    command_line: String,
    flags: u32,
    key: (usize, u32, u32),
) -> Result<DispatchOutcome, KernelError> {
    let Some((name, path)) = resolve_application(&ctx.kernel.vfs, &name) else {
        log::debug!(
            "CreateProcess target {name:?} is absent from the guest filesystem (caller {:?})",
            ctx.kernel.module_path,
        );
        set_thread_error(ctx, 2);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    match pocket_pe::load_file(&path) {
        Ok(image)
            if image.entry_point != 0
                && matches!(
                    image.machine,
                    pocket_pe::machine::ARM
                        | pocket_pe::machine::THUMB
                        | pocket_pe::machine::ARMNT
                        | pocket_pe::machine::MIPS_R3000
                        | pocket_pe::machine::MIPS_R4000
                ) => {}
        _ => {
            set_thread_error(ctx, 193);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    let Some((handle, table)) = ctx.kernel.object_handles.new_child() else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    table.hold_start();
    if flags & CREATE_SUSPENDED != 0 {
        table
            .change_remote_suspend(table.process_id(), 0, true)
            .unwrap();
    }
    ctx.kernel.pending_process_launch = Some(pocket_kernel::ProcessLaunch {
        executable: path,
        guest_path: name,
        process_handle: handle,
        thread_handle: handle + 1,
        concurrent: true,
        command_line,
        creation_flags: flags,
        call_key: Some(key),
    });
    // The runner maps the child before this call commits its guest output.
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

pub(crate) fn close_handle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(result) = finish_module_attach(ctx)? {
        return Ok(result);
    }
    let handle = ctx.arg_u32(0)?;
    if matches!(
        ctx.kernel.object_handles.get(handle),
        Some(HandleObject::ApiObject { .. })
    ) {
        return crate::ce_api_sets::close_api_handle(ctx, handle);
    }
    let provider = matches!(
        handle_object(ctx.kernel, handle),
        Some(HandleObject::ApiSet(_))
    );
    let result = if provider {
        match ctx.kernel.object_handles.close_checked(handle) {
            Ok(Some(_)) => {
                ctx.kernel.forget_crt_stream(handle);
                1
            }
            Ok(None) => {
                set_thread_error(ctx, ERROR_INVALID_HANDLE);
                0
            }
            Err(e) => {
                set_thread_error(ctx, e);
                0
            }
        }
    } else {
        close_handle_value(ctx, handle)?
    };
    if provider && result != 0 {
        collect_runtime_modules(ctx, 0, result)
    } else {
        Ok(DispatchOutcome::ReturnedR0(result))
    }
}

pub(crate) fn close_handle_value(ctx: &mut CallCtx<'_>, handle: u32) -> Result<u32, KernelError> {
    if ctx.kernel.serial_ports.remove(&handle).is_some() {
        return Ok(1);
    }
    if ctx.kernel.cedb.generic.close_search(handle) {
        return Ok(1);
    }
    if ctx.kernel.cedb.generic.cursors.remove(&handle).is_some() {
        ctx.kernel.object_handles.unsubscribe_cedb(handle);
        return Ok(1);
    }
    if ctx.kernel.cedb.cursors.remove(&handle).is_some() || close_owned_handle(ctx.kernel, handle) {
        return Ok(1);
    }
    if thread_handle_is_closed(ctx.kernel, handle)
        || handle == FAKE_CURRENT_THREAD_HANDLE
        || handle == FAKE_CURRENT_PROCESS_HANDLE
        || handle == pocket_kernel::CE_CURRENT_PROCESS_HANDLE
    {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(0);
    }
    // Device handles retain their existing subsystem-specific teardown.
    if ctx.kernel.vfs.is_mp3_decoder(handle) {
        ctx.kernel
            .audio
            .stop_mas_stream(ctx.kernel.vfs.mp3_stream_key(handle));
    }
    let closed = ctx.kernel.vfs.close(handle);
    if !closed {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
    }
    Ok(u32::from(closed))
}

/// `dwCreationFlags` bit that asks for a thread that does not run
/// until `ResumeThread`.
pub(super) const CREATE_SUSPENDED: u32 = 0x4;

pub(super) fn create_thread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let _security_attributes = ctx.arg_u32(0)?;
    let args = [
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
        ctx.arg_u32(4)?,
        ctx.arg_u32(5)?,
    ];
    create_guest_thread(ctx, args[0], args[1], args[2], args[3], args[4])
}

pub(super) fn create_guest_thread(
    ctx: &mut CallCtx<'_>,
    stack_size: u32,
    entry: u32,
    parameter: u32,
    creation_flags: u32,
    thread_id_out: u32,
) -> Result<DispatchOutcome, KernelError> {
    let stack_size = stack_size.max(0x1000);
    if entry == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    let thread_index = ctx.kernel.threads.len();
    let mut stack_top = 0x6200_0000u32;
    let exit_va = THREAD_EXIT_TRAMPOLINE_BASE.saturating_sub(thread_index as u32 * 0x100);
    let resume_pc = ctx.cpu.read_reg(ArmReg::Lr)?;
    let mut saved_regs = [0u32; 17];
    for (index, reg) in [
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
    ]
    .into_iter()
    .enumerate()
    {
        saved_regs[index] = ctx.cpu.read_reg(reg)?;
    }
    saved_regs[15] = resume_pc;
    let handle = 0xDEAD_7C00u32.saturating_add(thread_index as u32);
    // Thread ids start at 2: id 1 is the main thread, and 0 must stay
    // reserved because `PostThreadMessageW(0, ...)` is what a guest
    // ends up posting when it never learned a real id.
    let Some(thread_id) = ctx.kernel.object_handles.allocate_thread_id() else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    // The creator resumes with the new thread's handle in R0 — that is
    // `CreateThread`'s return value. Without this the guest stores a
    // stale R0 (usually 0) as its thread handle and every later
    // `WaitForSingleObject` / `TerminateThread` on it misses.
    saved_regs[0] = handle;
    // WinCE treats a zero or tiny requested size as a request for the
    // process default, and several CRT worker entry points use more than
    // one 4 KiB page before reaching their first wait. Mapping only the
    // literal request makes the first deep prologue write below the
    // allocation and starves the main thread before it can present the
    // next frame.
    let stack_size = stack_size.clamp(pocket_kernel::DEFAULT_STACK_SIZE, 0x100000);
    let reservation = pocket_cpu::round_up_to_page(stack_size.saturating_add(0x3000));
    let stack_region;
    if let Some(base) = ctx.kernel.heap.reserve_stack(reservation) {
        // Already mapped in the private slot. Normal allocations cannot
        // reuse this storage; keep the existing writable guard below SP.
        if let Err(error) = ctx.cpu.write_mem(base, &vec![0u8; reservation as usize]) {
            ctx.kernel.heap.release_stack(base, reservation);
            return Err(error.into());
        }
        stack_region = (base, reservation, true);
        stack_top = base + 0x2000 + pocket_cpu::round_up_to_page(stack_size);
    } else {
        // Select an unused external slot rather than consuming a new address
        // for every terminated thread. A 2 MiB stride also fits the maximum
        // stack plus its compatibility guard pages without overlapping.
        loop {
            let start = stack_top.saturating_sub(stack_size + 0x2000) & !0xfff;
            if start < pocket_kernel::HEAP_BASE + pocket_kernel::HEAP_SIZE {
                set_thread_error(ctx, 8);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
            let overlaps = |base: u32, size: u32| start < base + size && base < start + reservation;
            let occupied = ctx
                .kernel
                .main_thread
                .stack_region
                .is_some_and(|(base, size)| overlaps(base, size))
                || ctx.kernel.threads.iter().any(|t| {
                    t.stack_region
                        .is_some_and(|(base, size, _)| overlaps(base, size))
                });
            if !occupied {
                break;
            }
            stack_top -= 0x200000;
        }
        let stack_base = stack_top.saturating_sub(stack_size) & !0xfff;
        let mapped_base = stack_base.saturating_sub(0x2000);
        stack_region = (mapped_base, reservation, false);
        if !ctx.kernel.heap.retain_resident(mapped_base, reservation) {
            set_thread_error(ctx, 8);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if let Err(error) = ctx.cpu.map_region(
            mapped_base,
            reservation,
            pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE,
        ) {
            ctx.kernel.heap.release_resident(mapped_base, reservation);
            return Err(error.into());
        }
    }
    let mut thread = GuestThread::new(
        entry, parameter, stack_top, stack_size, exit_va, resume_pc, handle, saved_regs,
    );
    thread.id = thread_id;
    thread.stack_region = Some(stack_region);
    // `lpThreadId` is not optional in practice: a game that opens a
    // waveOut device with `CALLBACK_THREAD` passes the id it read back
    // here, and leaving the caller's variable untouched made it ask the
    // driver to notify thread 0.
    let setup = (|| -> Result<(), KernelError> {
        if thread_id_out != 0 {
            ctx.cpu.write_mem(thread_id_out, &thread_id.to_le_bytes())?;
        }
        ctx.cpu.add_code_hook(exit_va)?;
        Ok(())
    })();
    if let Err(error) = setup {
        let (base, size, private) = stack_region;
        if private {
            ctx.kernel.heap.release_stack(base, size);
        } else {
            ctx.cpu.unmap_region(base, size)?;
            ctx.kernel.heap.release_resident(base, size);
        }
        return Err(error);
    }
    let suspended = creation_flags & CREATE_SUSPENDED != 0;

    log::debug!(
        "CreateThread entry=0x{entry:08x} parameter=0x{parameter:08x} stack={} suspended={suspended} -> handle=0x{handle:08x} id={thread_id}",
        stack_size,
    );
    // Park every new thread at its entry point and let the creator run
    // on, whether or not `CREATE_SUSPENDED` was asked for.
    //
    // `CREATE_SUSPENDED` is not a detail we can skip -- a game that asks
    // for it finishes wiring the thread's state up *after* `CreateThread`
    // returns (Asphalt 2's mixer thread waits on an event that
    // `CreateEvent` has not produced yet) -- but the same is true without
    // the flag. On the device `CreateThread` returns to the creator,
    // which keeps its timeslice and finishes initialising the object the
    // new thread is about to read. Entering the entry point immediately
    // instead makes the thread observe a half-built object: Toy Golf's
    // audio thread dereferences the mixer its creator has not stored yet
    // and faults on a NULL `[r5,#0x38]`.
    //
    // The difference between the two is only *when* the thread becomes
    // eligible to run: a suspended one waits for `ResumeThread` to set
    // `started`, a normal one is eligible right away. `resume_worker`
    // hands it the CPU at an explicit scheduling point. API-boundary
    // polling also admits its first dispatch after the creator's quantum,
    // so a long nonblocking loading sequence cannot starve a new worker.
    let mut worker_regs = [0u32; 17];
    worker_regs[0] = parameter;
    worker_regs[13] = stack_top - 16;
    worker_regs[14] = exit_va;
    worker_regs[15] = entry;
    worker_regs[16] = saved_regs[16];
    // A new ARM thread starts in the instruction set of its entry pointer.
    // The creator's CPSR still governs its own continuation.
    if ctx.cpu.arch() == pocket_cpu::Arch::Arm {
        const THUMB: u32 = 1 << 5;
        worker_regs[16] = (worker_regs[16] & !THUMB) | ((entry & 1) << 5);
    }
    thread.worker_regs = worker_regs;
    thread.worker_saved = true;
    thread.started = !suspended;
    thread.suspend_count = u32::from(suspended);
    ctx.kernel
        .object_handles
        .register_thread(thread_index + 1, thread.suspend_count, thread_id);
    ctx.kernel
        .object_handles
        .bind(handle, HandleObject::Thread(thread_index + 1));
    ctx.kernel.threads.push(thread);
    // Return to the creator first; let the normal scheduling quantum expire
    // before an API-boundary first dispatch. Do not defer startup until the
    // first message pump: audio buffers can finish during resource loading.
    if !suspended && ctx.kernel.current_thread == 0 {
        ctx.kernel.worker_preempt_after_ms = ctx
            .kernel
            .worker_preempt_after_ms
            .max(monotonic_ms().saturating_add(timer_poll_interval(ctx.kernel)));
    }
    Ok(DispatchOutcome::ReturnedR0(handle))
}

/// Nonblocking CE thread status query; suspended threads are still active.
pub(super) fn get_exit_code_thread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    if output == 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let code = match handle_object(ctx.kernel, handle) {
        Some(HandleObject::Thread(0)) => Some(ctx.kernel.main_thread.exit_code.unwrap_or(259)),
        Some(HandleObject::Thread(index)) => ctx
            .kernel
            .threads
            .get(index - 1)
            .map(|t| t.exit_code.unwrap_or(259)),
        Some(HandleObject::ChildThread(key)) => ctx
            .kernel
            .object_handles
            .child_id(key)
            .map(|pid| {
                ctx.kernel
                    .object_handles
                    .exit_code(pid, Some(0))
                    .or_else(|| {
                        ctx.kernel
                            .child_processes
                            .get(&key)
                            .and_then(|c| c.exit_code)
                    })
                    .unwrap_or(259)
            })
            .or_else(|| {
                ctx.kernel
                    .child_processes
                    .get(&key)
                    .map(|c| c.exit_code.unwrap_or(259))
            }),
        Some(HandleObject::RemoteThread(pid, index)) => Some(
            ctx.kernel
                .object_handles
                .exit_code(pid, Some(index))
                .unwrap_or(259),
        ),
        _ => None,
    };
    let Some(code) = code else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if ctx.cpu.write_mem(output, &code.to_le_bytes()).is_err() {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn exit_thread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let code = ctx.arg_u32(0)?;
    crate::guest_callbacks::discard_wince_thread(ctx)?;
    if ctx.kernel.current_thread == 0 {
        return finish_main_thread(ctx, code);
    }
    let exit_va = ctx.kernel.threads[ctx.kernel.current_thread - 1].exit_va;
    ctx.cpu.write_reg(ArmReg::R0, code)?;
    // The common return trampoline captures R0 before restoring main registers.
    Ok(DispatchOutcome::JumpTo(exit_va))
}

pub(super) fn terminate_thread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let code = ctx.arg_u32(1)?;
    if let Some((pid, index)) = remote_thread_target(ctx.kernel, handle) {
        let ok = ctx
            .kernel
            .object_handles
            .terminate_remote_thread(pid, index, code);
        if !ok {
            set_thread_error(ctx, ERROR_INVALID_HANDLE);
        }
        return Ok(DispatchOutcome::ReturnedR0(ok as u32));
    }
    let target = thread_object_index(ctx.kernel, handle);
    if target.is_some_and(|target| {
        ctx.kernel
            .dll_notification_frame
            .as_ref()
            .is_some_and(|frame| frame.thread == target)
    }) {
        ctx.kernel.dll_notification_frame = None;
    }
    if target == Some(0) {
        if ctx.kernel.current_thread == 0 {
            return complete_main_thread(ctx, code);
        }
        if ctx.kernel.main_thread.exit_code.is_none() {
            ctx.kernel.main_thread.last_exit_code = Some(code);
            ctx.kernel.main_thread.exit_code = Some(code);
        }
        ctx.kernel.main_thread.saved_regs = None;
        ctx.kernel.message_frames.remove(&0);
        ctx.kernel.reclaim_finished_stacks(ctx.cpu)?;
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let index = target.and_then(|i| i.checked_sub(1));
    let Some(index) = index else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if ctx.kernel.current_thread == index + 1 {
        ctx.kernel.threads[index].dll_thread_detach_delivered = true;
        ctx.cpu.write_reg(ArmReg::R0, code)?;
        return Ok(DispatchOutcome::JumpTo(ctx.kernel.threads[index].exit_va));
    }
    let thread = &mut ctx.kernel.threads[index];
    if !thread.finished {
        ctx.kernel.main_thread.last_exit_code = Some(code);
        thread.exit_code = Some(code);
        thread.finished = true;
        ctx.kernel.message_frames.remove(&(index + 1));
    }
    ctx.kernel.reclaim_finished_stacks(ctx.cpu)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn get_current_thread_id(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(current_thread_id(ctx)))
}

/// `HANDLE GetCurrentProcess(void)` — return the kdata-page-backed
/// pseudo-handle, matching what the user-kdata `ahSys[SH_CURPROC]`
/// short-cut returns.
pub(super) fn get_current_process_id(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel.object_handles.process_id(),
    ))
}

pub(super) fn open_process(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let _access = ctx.arg_u32(0)?;
    let _inherit = ctx.arg_u32(1)?;
    let pid = ctx.arg_u32(2)?;
    if !ctx.kernel.object_handles.is_active(pid) {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let object = if pid == ctx.kernel.object_handles.process_id() {
        HandleObject::CurrentProcess
    } else {
        HandleObject::RemoteProcess(pid)
    };
    let Some(handle) = ctx.kernel.object_handles.duplicate(object) else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn get_current_process(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(FAKE_CURRENT_PROCESS_HANDLE))
}

pub(super) fn ce_get_caller_trust(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Both CE6 COREDLL variants implement the legacy query as OEM_CERTIFY_TRUST.
    // CE4 uses its OEM's certification policy, which is not modeled here.
    const OEM_CERTIFY_TRUST: u32 = 2;
    let trust = match ctx.kernel.ce_version {
        Some((6, _, _)) => OEM_CERTIFY_TRUST,
        _ => 0,
    };
    Ok(DispatchOutcome::ReturnedR0(trust))
}

/// `HANDLE GetCurrentThread(void)` — see `get_current_process`.
pub(super) fn get_current_thread(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(FAKE_CURRENT_THREAD_HANDLE))
}

pub(super) fn open_thread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let _access = ctx.arg_u32(0)?;
    let inherit = ctx.arg_u32(1)?;
    let tid = ctx.arg_u32(2)?;
    if inherit != 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some((pid, index)) = ctx.kernel.object_handles.thread_by_id(tid) else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    // CE6 mstscax opens its own UI thread with SYNCHRONIZE before constructing
    // the ActiveX object. A pseudo-handle would change identity on a worker.
    let object = if pid == ctx.kernel.object_handles.process_id() {
        HandleObject::Thread(index)
    } else {
        HandleObject::RemoteThread(pid, index)
    };
    let Some(handle) = ctx.kernel.object_handles.duplicate(object) else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    Ok(DispatchOutcome::ReturnedR0(handle))
}

#[test]
fn bare_process_names_search_mounted_system_paths_only_as_whole_names() {
    let root = tempfile::tempdir().unwrap();
    let windows = root.path().join("Windows");
    std::fs::create_dir(&windows).unwrap();
    std::fs::write(windows.join("Tool.exe"), b"fixture").unwrap();
    std::fs::write(root.path().join("Root.exe"), b"fixture").unwrap();
    let mut vfs = pocket_kernel::vfs::Vfs::default();
    vfs.mount_read_only_filesystem("\\", root.path());
    vfs.set_default_dir(r"\Elsewhere");
    assert_eq!(
        resolve_application(&vfs, "tool.exe").unwrap().0,
        r"\Windows\tool.exe"
    );
    assert_eq!(
        resolve_application(&vfs, "Root.exe").unwrap().0,
        r"\Root.exe"
    );
    assert!(resolve_application(&vfs, r"\Missing\Tool.exe").is_none());
}
