//! Read-only CE queries share existing DC, window and input owners.

use super::*;

pub(super) fn register(d: &mut WinCeDispatcher, dll: &str) {
    d.register_handler(dll, "CharUpperBuffW", char_upper_buff);
    d.register_handler(dll, "GetBrushOrgEx", get_brush_origin);
    d.register_handler(dll, "GetTextFaceW", get_text_face_w);
    d.register_handler(dll, "ImmNotifyIME", imm_notify_ime);
    d.register_handler(dll, "SetWindowRgn", set_region);
}

fn char_upper_buff(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let count = ctx.arg_u32(1)?;
    let Some(size) = count.checked_mul(2) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if count == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if pointer == 0 || !crate::guest_memory::access(ctx, pointer, size, Prot::READ | Prot::WRITE)? {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    for offset in (0..size).step_by(4096) {
        let address = pointer + offset;
        let mut bytes = ctx.cpu.read_mem(address, (size - offset).min(4096))?;
        for unit in bytes.chunks_exact_mut(2) {
            let value = u16::from_le_bytes([unit[0], unit[1]]);
            if let Some(ch) = char::from_u32(u32::from(value)) {
                let mut upper = ch.to_uppercase();
                let first = upper.next().unwrap();
                // CE maps one WCHAR in place: expansions and unpaired
                // surrogates must not overwrite the next character.
                if upper.next().is_none() && first as u32 <= 0xffff {
                    unit.copy_from_slice(&(first as u16).to_le_bytes());
                }
            }
        }
        ctx.cpu.write_mem(address, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(count))
}

fn get_brush_origin(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let Some(origin) = ctx.kernel.gdi.dc(dc).map(|d| d.brush_origin) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if output == 0 || !crate::guest_memory::access(ctx, output, 8, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.write_mem(
        output,
        &[origin.0.to_le_bytes(), origin.1.to_le_bytes()].concat(),
    )?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn get_text_face_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let capacity = ctx.arg_u32(1)? as i32;
    let output = ctx.arg_u32(2)?;
    let Some(dc) = ctx.kernel.gdi.dc(hdc) else {
        set_thread_error(ctx, 6); // ERROR_INVALID_HANDLE
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let Some(pocket_kernel::gdi::GdiObject::Font(font)) = ctx.kernel.gdi.get(dc.selected_font)
    else {
        set_thread_error(ctx, 6);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    // Pocket Word queries the selected face while initializing its font combo.
    // Stock System uses the bitmap renderer; unnamed explicit LOGFONTs use
    // the same Arial-family default as text::resolve.
    let mut name: Vec<u16> = font.logfont[28..]
        .chunks_exact(2)
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    if name.is_empty() {
        name.extend(
            if dc.selected_font == STOCK_SYSTEM_FONT {
                "System"
            } else {
                "Arial"
            }
            .encode_utf16(),
        );
    }
    name.push(0);
    if output == 0 {
        return Ok(DispatchOutcome::ReturnedR0(name.len() as u32));
    }
    if capacity <= 0 {
        set_thread_error(ctx, 87); // ERROR_INVALID_PARAMETER
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let count = name.len().min(capacity as usize);
    name[count - 1] = 0;
    let bytes: Vec<u8> = name[..count]
        .iter()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    if !crate::guest_memory::access(ctx, output, bytes.len() as u32, Prot::WRITE)? {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.write_mem(output, &bytes)?;
    // GetTextFace counts the terminator, including in a truncated result.
    Ok(DispatchOutcome::ReturnedR0(count as u32))
}

fn imm_notify_ime(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let context = ctx.arg_u32(0)?;
    let action = ctx.arg_u32(1)?;
    let index = ctx.arg_u32(2)?;
    let value = ctx.arg_u32(3)?;
    // Pocket Word completes composition when its document gains focus. The
    // host keyboard delivers committed WM_CHAR text, so the default context
    // has no pending composition to complete or cancel. Candidate conversion
    // requires an actual IME provider and must not be reported as implemented.
    let valid = Some(context) == imm_thread_context(ctx.kernel.current_thread)
        && action == 0x15 // NI_COMPOSITIONSTR
        && matches!(index, 1 | 4) // CPS_COMPLETE / CPS_CANCEL
        && value == 0;
    Ok(DispatchOutcome::ReturnedR0(u32::from(valid)))
}

fn set_region(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (window, region, repaint) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    if !ctx.kernel.window_rects.contains_key(&window)
        && ctx.kernel.controls.get(window).is_none()
        && ctx.kernel.controls.panel(window).is_none()
    {
        set_thread_error(ctx, 1400);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // mstscax resets the ActiveX window to its default rectangular shape.
    // Arbitrary window regions need compositor and hit-test clipping support.
    if region != 0 {
        set_thread_error(
            ctx,
            if ctx.kernel.gdi.regions.contains_key(&region) {
                50
            } else {
                6
            },
        );
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if repaint != 0 {
        queue_window_paint(ctx.kernel, window);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}
