//! Classic frame APIs use the current DC, clip and DIB synchronization path.
use super::*;
use pocket_kernel::gdi_frame;

pub(super) fn register(d: &mut WinCeDispatcher, dll: &str) {
    for (name, handler) in [
        ("DrawEdge", edge as crate::Handler),
        ("DrawFrameControl", frame),
        ("DrawFocusRect", focus),
        ("RectangleAnimation", animate_rectangle),
        ("ExcludeClipRect", exclude),
        ("IntersectClipRect", intersect),
    ] {
        d.register_handler(dll, name, handler);
    }
}
fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn accessible(ctx: &mut CallCtx<'_>, ptr: u32, size: u32, prot: Prot) -> Result<bool, KernelError> {
    match ctx.cpu.check_guest_access(ptr, size, prot) {
        Ok(()) if ptr != 0 => Ok(true),
        Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => Err(error.into()),
        _ => Ok(false),
    }
}
pub(super) fn dimensions(k: &KernelState, dc: u32) -> Option<(u32, u32)> {
    let dc = k.gdi.dc(dc)?;
    match dc.surface {
        pocket_kernel::gdi::DcSurface::Screen => Some((k.framebuffer.width, k.framebuffer.height)),
        pocket_kernel::gdi::DcSurface::Memory => k
            .gdi
            .bitmap(dc.selected_bitmap?)
            .map(|b| (b.width, b.height)),
    }
}
fn intersects(a: [i32; 4], b: [i32; 4]) -> bool {
    a[0].max(b[0]) < a[2].min(b[2]) && a[1].max(b[1]) < a[3].min(b[3])
}
fn visible(k: &KernelState, dc: u32, rect: [i32; 4]) -> bool {
    let Some((w, h)) = dimensions(k, dc) else {
        return false;
    };
    let bounds = [0, 0, w as i32, h as i32];
    intersects(bounds, rect)
        && k.gdi
            .dc(dc)
            .unwrap()
            .clip_rects
            .as_ref()
            .is_none_or(|clip| {
                clip.iter()
                    .any(|r| intersects(*r, rect) && intersects(*r, bounds))
            })
}
fn rectangle(
    ctx: &mut CallCtx<'_>,
    ptr: u32,
    adjust: bool,
) -> Result<Option<[i32; 4]>, KernelError> {
    if !accessible(ctx, ptr, 16, Prot::READ)? || (adjust && !accessible(ctx, ptr, 16, Prot::WRITE)?)
    {
        set_thread_error(ctx, 87);
        return Ok(None);
    }
    let mut bytes = [0; 16];
    ctx.cpu.read_mem_into(ptr, &mut bytes)?;
    Ok(Some(std::array::from_fn(|i| {
        i32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
    })))
}
/// BOOL RectangleAnimation(HWND hwnd, const RECT *button, BOOL maximize).
fn animate_rectangle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    if let Some(&deadline) = ctx.kernel.wait_deadlines.get(&key) {
        return finish_rectangle_animation(ctx, key, deadline);
    }

    let hwnd = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    let maximize = ctx.arg_u32(2)? != 0;
    let Some((x, y, w, h)) = ctx
        .kernel
        .controls
        .screen_rect(hwnd)
        .or_else(|| ctx.kernel.native_window_screen_rect(hwnd))
    else {
        return fail(ctx, 1400); // ERROR_INVALID_WINDOW_HANDLE
    };
    let Some(button) = rectangle(ctx, ptr, false)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if button[0] >= button[2] || button[1] >= button[3] || w <= 0 || h <= 0 {
        return fail(ctx, 87);
    }
    let window = [x, y, x.saturating_add(w), y.saturating_add(h)];
    let (from, to) = if maximize {
        (button, window)
    } else {
        (window, button)
    };
    let duration_ms = ctx.kernel.animate_window_outline(from, to);
    if duration_ms != 0 {
        let deadline = monotonic_ms().saturating_add(duration_ms);
        ctx.kernel.wait_deadlines.insert(key, deadline);
        return finish_rectangle_animation(ctx, key, deadline);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn finish_rectangle_animation(
    ctx: &mut CallCtx<'_>,
    key: (usize, u32, u32),
    deadline: u64,
) -> Result<DispatchOutcome, KernelError> {
    let remaining_ms = deadline.saturating_sub(monotonic_ms());
    if remaining_ms != 0 {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(remaining_ms);
        if let Some(outcome) = wait_display_until(ctx, until)? {
            return Ok(outcome);
        }
    }
    ctx.kernel.wait_deadlines.remove(&key);
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn write_rect(ctx: &mut CallCtx<'_>, ptr: u32, rect: [i32; 4]) -> Result<(), KernelError> {
    ctx.cpu.write_mem(
        ptr,
        &rect
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    Ok(())
}
fn paint(
    ctx: &mut CallCtx<'_>,
    dc: u32,
    draw: impl FnOnce(&mut Surface<'_>),
) -> Result<bool, KernelError> {
    sync_dib_from_guest(ctx, dc)?;
    let drawn = if let Some(mut surface) = surface_for_dc(ctx.kernel, dc) {
        draw(&mut surface);
        surface.mark_dirty();
        true
    } else {
        false
    };
    if !drawn {
        set_thread_error(ctx, 6);
        return Ok(false);
    }
    sync_dst_dib_to_guest(ctx, dc)?;
    Ok(true)
}
fn edge(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (dc, ptr, edge, flags) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    if dimensions(ctx.kernel, dc).is_none() {
        return fail(ctx, 6);
    }
    if flags & !0xf81f != 0 || flags & 0x10 != 0 {
        return fail(ctx, 50);
    }
    if edge & !15 != 0 || edge & 3 == 3 || edge & 12 == 12 {
        return fail(ctx, 87);
    }
    let Some(rect) = rectangle(ctx, ptr, flags & 0x2000 != 0)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let adjusted = gdi_frame::edge_inset(rect, edge, flags);
    if visible(ctx.kernel, dc, rect)
        && (rect[2].checked_sub(rect[0]).is_none_or(|w| w > 32768)
            || rect[3].checked_sub(rect[1]).is_none_or(|h| h > 32768))
    {
        return fail(ctx, 87);
    }
    let draws =
        visible(ctx.kernel, dc, rect) && ((edge != 0 && flags & 15 != 0) || flags & 0x800 != 0);
    if draws
        && !paint(ctx, dc, |surface| {
            gdi_frame::draw_edge(surface, rect, edge, flags);
        })?
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if flags & 0x2000 != 0 {
        write_rect(ctx, ptr, adjusted)?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn frame(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (dc, ptr, kind, state) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    if dimensions(ctx.kernel, dc).is_none() {
        return fail(ctx, 6);
    }
    if !gdi_frame::frame_control_supported(kind, state) || state & !0xff1f != 0 {
        return fail(ctx, 50);
    }
    let adjust = kind == 4 && state & 0xff == 16 && state & 0x2000 != 0;
    let Some(rect) = rectangle(ctx, ptr, adjust)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if rect[0] >= rect[2] || rect[1] >= rect[3] {
        return fail(ctx, 87);
    }
    if visible(ctx.kernel, dc, rect) {
        // Bound glyph arithmetic before borrowing write authority; offscreen
        // rectangles remain harmless queries, even at signed coordinate limits.
        if rect[2].checked_sub(rect[0]).is_none_or(|w| w > 32768)
            || rect[3].checked_sub(rect[1]).is_none_or(|h| h > 32768)
        {
            return fail(ctx, 87);
        }
        if !paint(ctx, dc, |surface| {
            gdi_frame::draw_frame_control(surface, rect, kind, state);
        })? {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    if adjust {
        write_rect(ctx, ptr, gdi_frame::edge_inset(rect, 5, 15))?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn focus(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (dc, ptr) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let Some((w, h)) = dimensions(ctx.kernel, dc) else {
        return fail(ctx, 6);
    };
    let Some(rect) = rectangle(ctx, ptr, false)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !visible(ctx.kernel, dc, rect) {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if !paint(ctx, dc, |surface| {
        for y in rect[1].max(0)..rect[3].min(h as i32) {
            for x in rect[0].max(0)..rect[2].min(w as i32) {
                if (x == rect[0] || x == rect[2] - 1 || y == rect[1] || y == rect[3] - 1)
                    && (x + y) & 1 == 0
                {
                    let i = ((y as u32 * w + x as u32) * 2) as usize;
                    let value = !u16::from_le_bytes([surface.pixels()[i], surface.pixels()[i + 1]]);
                    surface.put_pixel(x, y, value);
                }
            }
        }
    })? {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn intersect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    clip(ctx, false)
}
fn exclude(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    clip(ctx, true)
}
fn clip(ctx: &mut CallCtx<'_>, subtract: bool) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let Some((w, h)) = dimensions(ctx.kernel, dc) else {
        return fail(ctx, 6);
    };
    let cut = [
        ctx.arg_u32(1)? as i32,
        ctx.arg_u32(2)? as i32,
        ctx.arg_u32(3)? as i32,
        ctx.arg_u32(4)? as i32,
    ];
    let input = ctx
        .kernel
        .gdi
        .dc(dc)
        .unwrap()
        .clip_rects
        .clone()
        .unwrap_or_else(|| vec![[0, 0, w as i32, h as i32]]);
    let mut output = Vec::new();
    for r in input {
        let c = [
            r[0].max(cut[0]),
            r[1].max(cut[1]),
            r[2].min(cut[2]),
            r[3].min(cut[3]),
        ];
        if subtract {
            if c[0] >= c[2] || c[1] >= c[3] {
                output.push(r);
            } else {
                output.extend(
                    [
                        [r[0], r[1], r[2], c[1]],
                        [r[0], c[3], r[2], r[3]],
                        [r[0], c[1], c[0], c[3]],
                        [c[2], c[1], r[2], c[3]],
                    ]
                    .into_iter()
                    .filter(|r| r[0] < r[2] && r[1] < r[3]),
                );
            }
        } else if c[0] < c[2] && c[1] < c[3] {
            output.push(c);
        }
        if output.len() > 4096 {
            return fail(ctx, 8);
        }
    }
    let kind = clipping::region_kind(&output);
    ctx.kernel.gdi.dc_mut(dc).unwrap().clip_rects = Some(output);
    Ok(DispatchOutcome::ReturnedR0(kind))
}

#[cfg(test)]
mod tests;
