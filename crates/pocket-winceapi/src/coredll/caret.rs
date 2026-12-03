use super::*;
use pocket_kernel::caret::Caret;

pub(super) fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("CreateCaret", create as crate::Handler),
        ("DestroyCaret", destroy),
        ("ShowCaret", show),
        ("HideCaret", hide),
        ("SetCaretPos", set_position),
        ("GetCaretPos", get_position),
        ("SetCaretBlinkTime", set_blink),
        ("GetCaretBlinkTime", get_blink),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
}

fn failure(ctx: &mut CallCtx<'_>, code: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, code);
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let bitmap = ctx.arg_u32(1)?;
    let width = ctx.arg_u32(2)? as i32;
    let height = ctx.arg_u32(3)? as i32;
    if !ctx.kernel.window_classes.contains_key(&hwnd) && ctx.kernel.controls.get(hwnd).is_none()
        || window_thread(ctx.kernel, hwnd) != ctx.kernel.current_thread
    {
        return failure(ctx, 1400);
    }
    let (size, mask) = if bitmap > 1 {
        let Some(source) = ctx.kernel.gdi.bitmap(bitmap) else {
            return failure(ctx, 6);
        };
        let count = u64::from(source.width) * u64::from(source.height);
        if count == 0 || count > pocket_kernel::caret::MAX_PIXELS as u64 {
            return failure(ctx, 87);
        }
        if let Some(p) = source.dib_bits_va {
            let Some(bytes) = source.dib_row_stride.checked_mul(source.height) else {
                return failure(ctx, 87);
            };
            ctx.cpu.check_guest_access(p, bytes, Prot::READ)?;
        }
        let Some(image) = images::bitmap_image(ctx, bitmap)? else {
            return failure(ctx, 6);
        };
        (
            (image.width, image.height),
            Some(image.pixels.into_iter().map(|p| p ^ u16::MAX).collect()),
        )
    } else {
        if width < 0
            || height < 0
            || width > 4096
            || height > 4096
            || u64::from(width.max(1) as u32) * u64::from(height.max(1) as u32)
                > pocket_kernel::caret::MAX_PIXELS as u64
        {
            return failure(ctx, 87);
        }
        ((width.max(1) as u32, height.max(1) as u32), None)
    };
    let other_pixels: usize = ctx
        .kernel
        .window_aux
        .carets
        .threads
        .iter()
        .filter(|(t, _)| **t != ctx.kernel.current_thread)
        .map(|(_, c)| c.mask.as_ref().map_or(0, Vec::len))
        .sum();
    if other_pixels.saturating_add(mask.as_ref().map_or(0, Vec::len))
        > pocket_kernel::caret::MAX_PIXELS * 8
    {
        return failure(ctx, 8);
    }
    if ctx.kernel.window_aux.carets.threads.len() >= 256
        && !ctx
            .kernel
            .window_aux
            .carets
            .threads
            .contains_key(&ctx.kernel.current_thread)
    {
        return failure(ctx, 8);
    }
    ctx.kernel.window_aux.carets.revision = ctx.kernel.window_aux.carets.revision.wrapping_add(1);
    ctx.kernel.window_aux.carets.threads.insert(
        ctx.kernel.current_thread,
        Caret {
            hwnd,
            position: (0, 0),
            size,
            hidden: 1,
            gray: bitmap == 1,
            mask,
            elapsed_ms: 0,
            epoch: std::time::Instant::now(),
        },
    );
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx
        .kernel
        .window_aux
        .carets
        .threads
        .remove(&ctx.kernel.current_thread)
        .is_none()
    {
        return failure(ctx, 1400);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn change_visibility(ctx: &mut CallCtx<'_>, show: bool) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let Some(caret) = ctx
        .kernel
        .window_aux
        .carets
        .threads
        .get_mut(&ctx.kernel.current_thread)
    else {
        return failure(ctx, 1400);
    };
    if hwnd != 0 && hwnd != caret.hwnd {
        return failure(ctx, 1400);
    }
    caret.hidden = if show {
        caret.hidden.saturating_sub(1)
    } else {
        caret.hidden.saturating_add(1)
    };
    caret.reset_blink();
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn show(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    change_visibility(ctx, true)
}
fn hide(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    change_visibility(ctx, false)
}

fn set_position(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let position = (ctx.arg_u32(0)? as i32, ctx.arg_u32(1)? as i32);
    let Some(caret) = ctx
        .kernel
        .window_aux
        .carets
        .threads
        .get_mut(&ctx.kernel.current_thread)
    else {
        return failure(ctx, 1400);
    };
    caret.position = position;
    caret.reset_blink();
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn get_position(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let output = ctx.arg_u32(0)?;
    if !common_controls::accessible(ctx, output, 8, Prot::WRITE)? {
        return failure(ctx, 87);
    }
    let Some(caret) = ctx
        .kernel
        .window_aux
        .carets
        .threads
        .get(&ctx.kernel.current_thread)
    else {
        return failure(ctx, 1400);
    };
    ctx.cpu.write_mem(output, &caret.position.0.to_le_bytes())?;
    ctx.cpu
        .write_mem(output + 4, &caret.position.1.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn set_blink(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value = ctx.arg_u32(0)?;
    if value == 0 {
        return failure(ctx, 87);
    }
    ctx.kernel.window_aux.carets.blink_ms = value;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn get_blink(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel.window_aux.carets.blink_ms,
    ))
}
