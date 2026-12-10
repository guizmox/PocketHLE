//! Input contexts share USER associations, thread ownership and snapshot state.
use super::*;
use pocket_kernel::controls::ImeComposition;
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
        ctx.kernel.controls.ime_compositions.remove(&context);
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

pub(super) fn imm_set_composition_string(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let context = ctx.arg_u32(0)?;
    let index = ctx.arg_u32(1)?;
    let composition = (ctx.arg_u32(2)?, ctx.arg_u32(3)?);
    let reading = (ctx.arg_u32(4)?, ctx.arg_u32(5)?);
    if !imm_owned_context(ctx.kernel, context, ctx.kernel.current_thread) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !ctx.kernel.controls.ime_open_contexts.contains(&context) || index != 9 {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut strings = [None, None];
    for (out, (pointer, length)) in strings.iter_mut().zip([composition, reading]) {
        if pointer == 0 && length == 0 {
            continue;
        }
        if length > ImeComposition::MAX_BYTES
            || length % 2 != 0
            || !crate::guest_memory::access(ctx, pointer, length.max(1), Prot::READ)?
        {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        *out = Some(ctx.cpu.read_mem(pointer, length)?);
    }
    let stores = &mut ctx.kernel.controls.ime_compositions;
    if stores.len() >= ImeComposition::MAX_CONTEXTS && !stores.contains_key(&context) {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let [composition, reading] = strings;
    let mut flags = 0;
    if composition.is_some() || reading.is_some() {
        let value = stores.entry(context).or_default();
        if let Some(text) = composition {
            value.text = text;
            flags |= 8; // GCS_COMPSTR
        }
        if let Some(text) = reading {
            value.reading = text;
            flags |= 1; // GCS_COMPREADSTR
        }
    } else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let hwnd = input_window(ctx.kernel);
    let owner = ctx
        .kernel
        .window_input_contexts
        .get(&hwnd)
        .copied()
        .or_else(|| imm_default_context(ctx.kernel, hwnd));
    if owner == Some(context) && ctx.kernel.posted_messages.len() < 256 {
        ctx.kernel
            .posted_messages
            .push_back((hwnd, 0x010f, 0, flags));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn imm_get_composition_string(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let context = ctx.arg_u32(0)?;
    let kind = ctx.arg_u32(1)?;
    let output = ctx.arg_u32(2)?;
    let capacity = ctx.arg_u32(3)?;
    if !imm_owned_context(ctx.kernel, context, ctx.kernel.current_thread) {
        return Ok(DispatchOutcome::ReturnedR0((-2i32) as u32)); // IMM_ERROR_GENERAL
    }
    let bytes = ctx
        .kernel
        .controls
        .ime_compositions
        .get(&context)
        .and_then(|value| match kind {
            1 => Some(&value.reading),
            8 => Some(&value.text),
            _ => None,
        });
    let Some(bytes) = bytes else {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX)); // IMM_ERROR_NODATA
    };
    if capacity == 0 {
        return Ok(DispatchOutcome::ReturnedR0(bytes.len() as u32));
    }
    let count = (capacity & !1).min(bytes.len() as u32);
    let bytes = bytes[..count as usize].to_vec();
    if count != 0 {
        if !crate::guest_memory::access(ctx, output, count, Prot::WRITE)? {
            return Ok(DispatchOutcome::ReturnedR0((-2i32) as u32));
        }
        ctx.cpu.write_mem(output, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(count))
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
    ctx.kernel.controls.ime_compositions.remove(&handle);
    Ok(DispatchOutcome::ReturnedR0(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn set_composition_copies_the_utf16_payload_and_closing_ime_clears_it() {
        let (mut cpu, mut k, mut d) = setup();
        let context = imm_thread_context(0).unwrap();
        cpu.write_mem(0x1600, &[b'T', 0, b'e', 0]).unwrap();
        let mut invoke = |cpu: &mut _, k: &mut _, name, args: &[u32]| {
            call(cpu, k, &mut d, "coredll.dll", name, args)
        };
        assert_eq!(
            invoke(&mut cpu, &mut k, "ImmSetOpenStatus", &[context, 1]),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                "ImmSetCompositionStringW",
                &[context, 9, 0x1600, 4, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        cpu.write_mem(0x1600, &[0; 4]).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                "ImmGetCompositionStringW",
                &[context, 8, 0x1700, 4]
            ),
            DispatchOutcome::ReturnedR0(4)
        );
        assert_eq!(cpu.read_mem(0x1700, 4).unwrap(), [b'T', 0, b'e', 0]);
        assert_eq!(
            invoke(&mut cpu, &mut k, "ImmSetOpenStatus", &[context, 0]),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(k.controls.ime_compositions.is_empty());
    }
}
