//! Input contexts share USER associations, thread ownership and snapshot state.
use super::*;
pub(super) fn imm_thread_context(thread: usize) -> Option<u32> {
    u32::try_from(thread).ok()?.checked_add(0x494d_0001)
}

/// Default contexts retain their existing thread identity. Explicit contexts
/// are owned opaque tokens; neither kind exposes a host or guest pointer.
/// https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms905984(v=msdn.10)
pub(super) fn imm_default_context(kernel: &KernelState, hwnd: u32) -> Option<u32> {
    if !kernel.window_classes.contains_key(&hwnd)
        && !kernel.window_procs.contains_key(&hwnd)
        && kernel.controls.get(hwnd).is_none()
    {
        return None;
    }
    let mut owner = hwnd;
    // Controls constructed from dialog templates inherit their parent's thread.
    for _ in 0..64 {
        if let Some(thread) = kernel.window_threads.get(&owner) {
            return imm_thread_context(*thread);
        }
        let parent = kernel
            .controls
            .get(owner)
            .map(|c| c.parent)
            .or_else(|| kernel.window_parents.get(&owner).copied());
        match parent {
            Some(parent) if parent != 0 && parent != owner => owner = parent,
            _ => break,
        }
    }
    imm_thread_context(0) // legacy main-thread dialogs
}

pub(super) fn imm_get_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let Some(default) = imm_default_context(ctx.kernel, hwnd) else {
        set_thread_error(ctx, 1400); // ERROR_INVALID_WINDOW_HANDLE
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let context = ctx
        .kernel
        .window_input_contexts
        .get(&hwnd)
        .copied()
        .unwrap_or(default);
    Ok(DispatchOutcome::ReturnedR0(context))
}

pub(super) fn imm_associate_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let context = ctx.arg_u32(1)?;
    let Some(default) = imm_default_context(ctx.kernel, hwnd) else {
        set_thread_error(ctx, 1400);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let custom = ctx
        .kernel
        .input_contexts
        .get(&context)
        .copied()
        .is_some_and(|thread| {
            thread == ctx.kernel.current_thread && imm_thread_context(thread) == Some(default)
        });
    if context != 0 && context != default && !custom {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let previous = ctx
        .kernel
        .window_input_contexts
        .insert(hwnd, context)
        .unwrap_or(default);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn imm_get_open_status(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let context = ctx.arg_u32(0)?;
    let valid = imm_owned_context(ctx.kernel, context, ctx.kernel.current_thread);
    let open = valid && ctx.kernel.controls.ime_open_contexts.contains(&context);
    Ok(DispatchOutcome::ReturnedR0(u32::from(open)))
}

pub(super) fn imm_set_open_status(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let context = ctx.arg_u32(0)?;
    if !imm_owned_context(ctx.kernel, context, ctx.kernel.current_thread) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let open = ctx.arg_u32(1)? != 0;
    let contexts = &mut ctx.kernel.controls.ime_open_contexts;
    let changed = if open {
        contexts.insert(context)
    } else {
        contexts.remove(&context)
    };
    if changed {
        let hwnd = input_window(ctx.kernel);
        let associated = ctx
            .kernel
            .window_input_contexts
            .get(&hwnd)
            .copied()
            .or_else(|| imm_default_context(ctx.kernel, hwnd));
        if associated == Some(context) && ctx.kernel.posted_messages.len() < 256 {
            // WM_IME_NOTIFY, IMN_SETOPENSTATUS
            ctx.kernel.posted_messages.push_back((hwnd, 0x0282, 8, 0));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn imm_release_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let context = ctx.arg_u32(1)?;
    // Releasing an acquired default context does not destroy it or detach it.
    let valid = imm_default_context(ctx.kernel, hwnd).is_some_and(|default| {
        context != 0
            && (context == default
                || ctx
                    .kernel
                    .input_contexts
                    .get(&context)
                    .is_some_and(|&owner| imm_thread_context(owner) == Some(default)))
    });
    Ok(DispatchOutcome::ReturnedR0(u32::from(valid)))
}

fn imm_owned_context(kernel: &KernelState, context: u32, thread: usize) -> bool {
    Some(context) == imm_thread_context(thread)
        || kernel.input_contexts.get(&context) == Some(&thread)
}
pub(super) fn imm_create_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.input_contexts.len() >= 4096 {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(handle) =
        (0x494e0000..0x494f0000).find(|h| !ctx.kernel.input_contexts.contains_key(h))
    else {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    ctx.kernel
        .input_contexts
        .insert(handle, ctx.kernel.current_thread);
    Ok(DispatchOutcome::ReturnedR0(handle))
}
pub(super) fn imm_destroy_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if ctx.kernel.input_contexts.get(&handle) != Some(&ctx.kernel.current_thread) {
        set_thread_error(ctx, 6);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if ctx
        .kernel
        .window_input_contexts
        .values()
        .any(|&h| h == handle)
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.kernel.input_contexts.remove(&handle);
    ctx.kernel.controls.ime_open_contexts.remove(&handle);
    Ok(DispatchOutcome::ReturnedR0(1))
}
