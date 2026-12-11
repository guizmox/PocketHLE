//! GDI text layout, metrics and drawing.

use super::*;

/// `BOOL GetTextExtentExPointW(HDC hdc, LPCWSTR lpszStr, int cchString,
///                   int nMaxExtent, LPINT lpnFit, LPINT alpDx,
///                   LPSIZE lpSize)`
///
/// Measure UTF-16 with the selected LOGFONT and the same proportional
/// advances as TextOut/DrawText. Unselected stock fonts retain 6x8 metrics.
///
/// `lpnFit` gets the number of chars that fit `nMaxExtent` and
/// `alpDx` (when non-NULL) the cumulative advance per char.
pub(super) fn get_text_metrics_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(1)?;
    let Some(dc) = ctx.kernel.gdi.dc(h) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let f = pocket_kernel::text::selected(&ctx.kernel.gdi, dc.selected_font);
    let b = pocket_kernel::text::metrics_w(f.as_ref());
    Ok(DispatchOutcome::ReturnedR0(u32::from(
        p != 0 && ctx.cpu.write_mem(p, &b).is_ok(),
    )))
}

pub(super) fn get_text_extent_ex_point_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let selected_font = selected_text_font(ctx.kernel, hdc);
    let str_p = ctx.arg_u32(1)?;
    let cch = ctx.arg_u32(2)? as i32;
    let max_extent = ctx.arg_u32(3)? as i32;
    let lpn_fit = ctx.arg_u32(4)?;
    let alp_dx = ctx.arg_u32(5)?;
    let lp_size = ctx.arg_u32(6)?;
    if cch < 0 || lp_size == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut chars = Vec::new();
    if str_p != 0 {
        let max = (cch as u32).min(1024);
        let raw = ctx.cpu.read_mem(str_p, max * 2)?;
        for i in (0..raw.len()).step_by(2) {
            if i + 1 >= raw.len() {
                break;
            }
            let u = u16::from_le_bytes([raw[i], raw[i + 1]]);
            chars.push(u);
        }
    }
    let layout = pocket_kernel::text::layout(selected_font.as_ref(), &chars);
    let cx = layout.width;
    let cy = layout.height;
    ctx.cpu.write_mem(lp_size, &cx.to_le_bytes())?;
    ctx.cpu.write_mem(lp_size + 4, &cy.to_le_bytes())?;
    if lpn_fit != 0 {
        let fit = if max_extent >= 0 {
            layout
                .advances
                .iter()
                .take_while(|&&dx| dx <= max_extent)
                .count() as i32
        } else {
            chars.len() as i32
        };
        ctx.cpu.write_mem(lpn_fit, &fit.to_le_bytes())?;
    }
    if alp_dx != 0 {
        for (i, dx) in layout.advances.iter().enumerate() {
            ctx.cpu
                .write_mem(alp_dx + (i * 4) as u32, &dx.to_le_bytes())?;
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `int DrawTextW(HDC hdc, LPCWSTR text, int n, LPRECT rc, UINT fmt)`
/// — render the supplied UTF-16 string into the destination DC's
/// surface using the selected font. `n` may be `-1`, in which
/// case the string is NUL-terminated.
pub(super) fn draw_text_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    text_draw::draw(ctx)
}

/// `BOOL TextOutW(HDC, int x, int y, LPCWSTR text, int len)` — render a
/// short UTF-16 string using the same font layout as `DrawTextW`.
pub(super) fn text_out_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let x = ctx.arg_u32(1)? as i32;
    let y = ctx.arg_u32(2)? as i32;
    let text_p = ctx.arg_u32(3)?;
    let len = ctx.arg_u32(4)? as i32;
    blit_text_at(ctx, hdc, x, y, text_p, len, 0, None, None)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL ExtTextOutW(HDC, int x, int y, UINT options, RECT* rc,
///                   LPCWSTR text, UINT len, INT* dx)`
pub(super) fn ext_text_out_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let x = ctx.arg_u32(1)? as i32;
    let y = ctx.arg_u32(2)? as i32;
    let opts = ctx.arg_u32(3)?;
    // The 5th and 6th args go on the stack; arg_u32(4)/(5) handle that.
    let rc = ctx.arg_u32(4)?;
    let text_p = ctx.arg_u32(5).unwrap_or(0);
    let len = ctx.arg_u32(6).unwrap_or(0) as i32;
    let rect = if rc != 0 && opts & 6 != 0 {
        let bytes = ctx.cpu.read_mem(rc, 16)?;
        Some(std::array::from_fn(|i| {
            i32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        }))
    } else {
        None
    };
    let dx_p = ctx.arg_u32(7)?;
    let dx = if dx_p != 0 {
        let bytes = ctx.cpu.read_mem(dx_p, (len.max(0) as u32).min(1024) * 4)?;
        Some(
            bytes
                .chunks_exact(4)
                .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };
    blit_text_at(ctx, hdc, x, y, text_p, len, opts, rect, dx.as_deref())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn aligned_text_origin(
    dc: &pocket_kernel::gdi::Dc,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> (i32, i32) {
    let x = match dc.text_align & 0x6 {
        0x6 => x - width / 2,
        0x2 => x - width,
        _ => x,
    };
    let y = if dc.text_align & 0x18 == 0x18 {
        y - height
    } else {
        y
    };
    (x, y)
}

fn blit_text_at(
    ctx: &mut CallCtx<'_>,
    hdc: u32,
    x: i32,
    y: i32,
    text_p: u32,
    len: i32,
    opts: u32,
    rect: Option<[i32; 4]>,
    dx: Option<&[i32]>,
) -> Result<(), KernelError> {
    sync_dib_from_guest(ctx, hdc)?;
    let dc_meta = match ctx.kernel.gdi.dc(hdc).cloned() {
        Some(d) => d,
        None => return Ok(()),
    };
    let mut chars = Vec::new();
    if text_p != 0 {
        let max = if len < 0 {
            1024
        } else {
            (len as u32).min(1024)
        };
        let raw = ctx.cpu.read_mem(text_p, max * 2)?;
        for i in (0..raw.len()).step_by(2) {
            if i + 1 >= raw.len() {
                break;
            }
            let u = u16::from_le_bytes([raw[i], raw[i + 1]]);
            if len < 0 && u == 0 {
                break;
            }
            chars.push(u);
        }
    }
    let color = colorref_to_rgb565(dc_meta.text_color);
    let bk_color = colorref_to_rgb565(dc_meta.bk_color);
    let selected_font = selected_text_font(ctx.kernel, hdc);
    const TA_UPDATECP: u32 = 1;
    let update_position = dc_meta.text_align & TA_UPDATECP != 0;
    let (x, y) = if update_position {
        dc_meta.current_position
    } else {
        (x, y)
    };
    let turn = selected_font
        .as_ref()
        .and_then(|font| pocket_kernel::text::TextQuarterTurn::new(x, y, font.field(8)));
    let layout = pocket_kernel::text::layout_dx(selected_font.as_ref(), &chars, dx);
    let next_position = if update_position {
        let advance = match dc_meta.text_align & 0x6 {
            0x6 => 0,
            0x2 => layout.width.saturating_neg(),
            _ => layout.width,
        };
        let next_x = x.saturating_add(advance);
        Some(turn.map_or((next_x, y), |turn| turn.point(next_x, y)))
    } else {
        None
    };
    let (x, mut y) = aligned_text_origin(&dc_meta, x, y, layout.width, layout.height);
    // TA_BASELINE uses ascent, TA_BOTTOM uses the complete cell.
    if dc_meta.text_align & 0x18 == 0x18 {
        y += layout.height - layout.ascent;
    } else if dc_meta.text_align & 0x18 == 8 {
        y -= layout.height;
    }
    if let Some(mut surf) = surface_for_dc(ctx.kernel, hdc) {
        let (w, h) = surf.dimensions();
        let mut clip = [0, 0, w as i32, h as i32];
        if opts & 4 != 0 {
            if let Some(r) = rect {
                clip = [
                    r[0].max(0),
                    r[1].max(0),
                    r[2].min(w as i32),
                    r[3].min(h as i32),
                ];
            }
        }
        if opts & 2 != 0 {
            if let Some(r) = rect {
                surf.fill_rect(
                    r[0],
                    r[1],
                    r[2].saturating_sub(r[0]),
                    r[3].saturating_sub(r[1]),
                    bk_color,
                );
            }
        } else if !dc_meta.bk_transparent {
            let cell = [
                x,
                y,
                x.saturating_add(layout.width),
                y.saturating_add(layout.height),
            ];
            let [left, top, right, bottom] = turn
                .filter(|_| layout.width > 0 && layout.height > 0)
                .map_or(cell, |turn| turn.bounds(cell));
            let left = left.max(clip[0]);
            let top = top.max(clip[1]);
            let right = right.min(clip[2]);
            let bottom = bottom.min(clip[3]);
            if right > left && bottom > top {
                surf.fill_rect(left, top, right - left, bottom - top, bk_color);
            }
        }
        if let Some(turn) = turn {
            layout.draw_quarter_turn(&mut surf, x, y, color, clip, turn);
        } else {
            layout.draw(&mut surf, x, y, color, clip);
        }
        surf.mark_dirty();
    }
    sync_dst_dib_to_guest(ctx, hdc)?;
    if let Some(position) = next_position {
        if let Some(dc) = ctx.kernel.gdi.dc_mut(hdc) {
            dc.current_position = position;
        }
    }
    Ok(())
}
