//! GDI raster operations, bitmap conversion and framebuffer transfers.

use super::paint_presentation::{before_copy, CopySource};
use super::*;

pub(super) fn gapi_transfer_changes(
    ctx: &mut CallCtx<'_>,
    len: usize,
) -> Result<bool, KernelError> {
    if pocket_kernel::gapi_uses_columns(ctx.kernel) {
        ctx.kernel.gx_layout_scratch.resize(len, 0);
        pocket_kernel::gapi_copy_columns(
            ctx.kernel.framebuffer.width as usize,
            ctx.kernel.framebuffer.height as usize,
            &ctx.kernel.mem_op_scratch[..len],
            &mut ctx.kernel.gx_layout_scratch,
            false,
        );
        Ok(ctx.kernel.gx_layout_scratch
            != ctx
                .kernel
                .framebuffer
                .cpu()
                .map_err(KernelError::Dispatch)?
                .pixels)
    } else {
        Ok(ctx.kernel.mem_op_scratch[..len]
            != ctx
                .kernel
                .framebuffer
                .cpu()
                .map_err(KernelError::Dispatch)?
                .pixels)
    }
}

pub(super) fn complete_gapi_transfer(ctx: &CallCtx<'_>, dst: u32, len: usize) -> bool {
    // GapiDraw/Strip4You copies its background before drawing menu controls.
    // Once GXEndDraw is used, respect that explicit publication boundary.
    // GXMark's retained-pointer path never announces one and keeps its fallback.
    !ctx.kernel.gx_suspended
        && !ctx.kernel.gx_explicit_present
        && ctx.kernel.fb_mapped
        && dst == SYNTHETIC_FRAMEBUFFER_BASE
        && len == ctx.kernel.framebuffer.byte_size() as usize
        && (ctx.kernel.guest_fb_pitch == 0
            || ctx.kernel.guest_fb_pitch == ctx.kernel.framebuffer.stride_bytes())
}

pub(super) fn sync_direct_framebuffer_write(
    ctx: &mut CallCtx<'_>,
    dst: u32,
    len: usize,
) -> Result<(), KernelError> {
    // A single complete offscreen->display transfer is already an atomic
    // publication boundary: the host copy has finished before we get here.
    // Direct GAPI writers may retain their display pointer across frames
    // (GXMark does this), without an EndDraw or Sleep after each transfer.
    // Keep suppressing scanline copies and raw CPU polling during a draw;
    // neither identifies a completed transfer. Padded displays need a
    // row-aware commit and must not take this packed-buffer path.
    let complete_gapi_transfer = complete_gapi_transfer(ctx, dst, len);
    if ctx.kernel.gx_suspended
        || (ctx.kernel.gx_draw_active && !complete_gapi_transfer)
        || !ctx.kernel.framebuffer.directdraw.primary_locks.is_empty()
    {
        return Ok(());
    }
    let base = SYNTHETIC_FRAMEBUFFER_BASE;
    let end = base.saturating_add(ctx.kernel.framebuffer.byte_size());
    let write_end = dst.saturating_add(len as u32);
    if dst >= end || write_end <= base {
        return Ok(());
    }
    // CPU-resident packed displays need only the bytes written by this HLE call.
    // Keep CPU/GDI reads coherent immediately, but let the display poll publish
    // the accumulated scanlines. A row copy is not a completed presentation.
    if !complete_gapi_transfer
        && !ctx.kernel.gx_explicit_present
        && ctx.kernel.fb_mapped
        && !pocket_kernel::gapi_uses_columns(ctx.kernel)
        && ctx.kernel.guest_fb_pitch == ctx.kernel.framebuffer.stride_bytes()
        && ctx.kernel.gx_readback_scratch.len() == ctx.kernel.framebuffer.byte_size() as usize
        && ctx.kernel.framebuffer.gpu_source().is_none()
    {
        let start = dst.max(base);
        let finish = write_end.min(end);
        let offset = (start - base) as usize;
        let bytes = (finish - start) as usize;
        ctx.kernel.gx_layout_scratch.resize(bytes, 0);
        ctx.cpu
            .read_mem_into(start, &mut ctx.kernel.gx_layout_scratch)?;
        let frame = ctx
            .kernel
            .framebuffer
            .cpu_mut()
            .map_err(KernelError::Dispatch)?;
        if frame.pixels[offset..offset + bytes] != ctx.kernel.gx_layout_scratch {
            frame.pixels[offset..offset + bytes].copy_from_slice(&ctx.kernel.gx_layout_scratch);
            frame.clear_render_presentation();
            ctx.kernel.pending_gapi_copy = true;
        }
        // Remember the guest bytes already observed by this copy. A later GDI
        // draw may replace part of the CPU image before the poll; unchanged
        // guest storage must not overwrite that newer host drawing.
        ctx.kernel.gx_readback_scratch[offset..offset + bytes]
            .copy_from_slice(&ctx.kernel.gx_layout_scratch);
        return Ok(());
    }
    let fb_len = ctx.kernel.framebuffer.byte_size() as usize;
    if ctx.kernel.gx_readback_scratch.len() != fb_len {
        ctx.kernel.gx_readback_scratch.resize(fb_len, 0);
    }
    crate::gx::read_guest_framebuffer(ctx)?;
    ctx.kernel.pending_gapi_copy = false;
    if complete_gapi_transfer {
        ctx.kernel.framebuffer.presentation_stats.record_present();
    }
    if ctx.kernel.gx_readback_scratch
        != ctx
            .kernel
            .framebuffer
            .cpu()
            .map_err(KernelError::Dispatch)?
            .pixels
    {
        ctx.kernel
            .framebuffer
            .cpu_mut()
            .map_err(KernelError::Dispatch)?
            .pixels
            .copy_from_slice(&ctx.kernel.gx_readback_scratch);
        ctx.kernel.framebuffer.mark_dirty();
        ctx.kernel.gx_last_pushed_counter = ctx.kernel.framebuffer.frame_counter;
        // Only an atomic full transfer establishes a completed-frame lease.
        // A cold polling cache or padded/rotated partial copy still needs the
        // ordinary scanout poll after this synchronization.
        if complete_gapi_transfer {
            ctx.kernel.direct_fb_frames = ctx.kernel.direct_fb_frames.saturating_add(1);
        }
        if complete_gapi_transfer && ctx.kernel.framebuffer.directdraw.frame_rate_limit.is_some() {
            ctx.kernel.framebuffer.directdraw.last_present = Some(std::time::Instant::now());
        }
    }
    Ok(())
}

pub(super) fn move_to_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let next = (ctx.arg_u32(1)? as i32, ctx.arg_u32(2)? as i32);
    let out = ctx.arg_u32(3)?;
    let Some(meta) = ctx.kernel.gdi.dc_mut(dc) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let old = std::mem::replace(&mut meta.current_position, next);
    if out != 0 {
        ctx.cpu.write_mem(
            out,
            &[old.0, old.1]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn line_to(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let to = (ctx.arg_u32(1)? as i32, ctx.arg_u32(2)? as i32);
    let Some(meta) = ctx.kernel.gdi.dc(dc).cloned() else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let width = ctx.kernel.gdi.pen(meta.selected_pen).map_or(1, |p| p.width);
    sync_dib_from_guest(ctx, dc)?;
    if meta.selected_pen != STOCK_NULL_PEN {
        if let Some(mut surface) = surface_for_dc(ctx.kernel, dc) {
            surface.line(
                meta.current_position,
                to,
                colorref_to_rgb565(meta.pen_color),
                width,
            );
        }
    }
    ctx.kernel.gdi.dc_mut(dc).unwrap().current_position = to;
    sync_dst_dib_to_guest(ctx, dc)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn polyline(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    draw_points(ctx, false)
}

pub(super) fn polygon(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    draw_points(ctx, true)
}

fn draw_points(ctx: &mut CallCtx<'_>, closed: bool) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    if count > 65536 || count < 2 {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(meta) = ctx.kernel.gdi.dc(dc).cloned() else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let raw = ctx.cpu.read_mem(ptr, count * 8)?;
    let points: Vec<_> = raw
        .chunks_exact(8)
        .map(|p| {
            (
                i32::from_le_bytes(p[..4].try_into().unwrap()),
                i32::from_le_bytes(p[4..].try_into().unwrap()),
            )
        })
        .collect();
    let width = ctx.kernel.gdi.pen(meta.selected_pen).map_or(1, |p| p.width);
    if std::env::var_os("POCKETHLE_GDI_TRACE").is_some() {
        log::info!("GDI points: closed={closed} dc=0x{dc:08x} count={count} pen=0x{:08x} color=0x{:06x} width={width} bounds={:?}", meta.selected_pen, meta.pen_color,
            (points.iter().map(|p|p.0).min(),points.iter().map(|p|p.1).min(),points.iter().map(|p|p.0).max(),points.iter().map(|p|p.1).max()));
    }
    sync_dib_from_guest(ctx, dc)?;
    let paint = ctx.kernel.gdi.brush_paint(meta.selected_brush, &meta);
    if let Some(mut surface) = surface_for_dc(ctx.kernel, dc) {
        if closed && meta.selected_brush != STOCK_NULL_BRUSH {
            if let Some(paint) = &paint {
                surface.polygon_paint(&points, paint);
            }
        }
        if meta.selected_pen != STOCK_NULL_PEN {
            for pair in points.windows(2) {
                surface.line(pair[0], pair[1], colorref_to_rgb565(meta.pen_color), width);
            }
            if closed {
                surface.line(
                    *points.last().unwrap(),
                    points[0],
                    colorref_to_rgb565(meta.pen_color),
                    width,
                );
            }
        }
    }
    sync_dst_dib_to_guest(ctx, dc)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn surface_for_dc<'a>(
    state: &'a mut pocket_kernel::KernelState,
    dc: u32,
) -> Option<clipping::ClippedSurface<'a>> {
    let dc_meta = state.gdi.dc(dc)?.clone();
    state.gdi.resolve_dc_bitmap(&dc_meta);
    let surface = match dc_meta.surface {
        pocket_kernel::gdi::DcSurface::Screen => Surface::Screen(
            state
                .framebuffer
                .cpu_mut()
                .map_err(|error| log::error!("GDI screen access: {error}"))
                .ok()?,
        ),
        pocket_kernel::gdi::DcSurface::Memory => {
            let bm = dc_meta.selected_bitmap?;
            Surface::Bitmap(state.gdi.bitmap_mut(bm)?)
        }
    };
    Some(clipping::ClippedSurface::new(surface, dc_meta.clip_rects))
}

pub(super) fn fill_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // FillRect(hdc, lprc, hbr): fill rectangle with brush colour.
    let hdc = ctx.arg_u32(0)?;
    let rc_ptr = ctx.arg_u32(1)?;
    let hbr = ctx.arg_u32(2)?;
    let rc = ctx.cpu.read_mem(rc_ptr, 16)?;
    let l = i32::from_le_bytes([rc[0], rc[1], rc[2], rc[3]]);
    let t = i32::from_le_bytes([rc[4], rc[5], rc[6], rc[7]]);
    let r = i32::from_le_bytes([rc[8], rc[9], rc[10], rc[11]]);
    let b = i32::from_le_bytes([rc[12], rc[13], rc[14], rc[15]]);
    let Some(dc) = ctx.kernel.gdi.dc(hdc).cloned() else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let Some(paint) = ctx.kernel.gdi.brush_paint(hbr, &dc) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    sync_dib_from_guest(ctx, hdc)?;
    if let Some(mut surf) = surface_for_dc(ctx.kernel, hdc) {
        surf.fill_rect_paint(
            l,
            t,
            r.saturating_sub(l),
            b.saturating_sub(t),
            &paint,
            rop3::PATCOPY,
        );
    }
    sync_dst_dib_to_guest(ctx, hdc)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn rectangle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    draw_closed_shape(ctx, None, false)
}

pub(super) fn round_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let corner = [ctx.arg_u32(5)? as i32, ctx.arg_u32(6)? as i32];
    draw_closed_shape(ctx, Some(corner), false)
}

fn draw_closed_shape(
    ctx: &mut CallCtx<'_>,
    corner: Option<[i32; 2]>,
    ellipse: bool,
) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let rect = [
        ctx.arg_u32(1)? as i32,
        ctx.arg_u32(2)? as i32,
        ctx.arg_u32(3)? as i32,
        ctx.arg_u32(4)? as i32,
    ];
    let Some(meta) = ctx.kernel.gdi.dc(hdc).cloned() else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let fill = (meta.selected_brush != STOCK_NULL_BRUSH)
        .then(|| ctx.kernel.gdi.brush_paint(meta.selected_brush, &meta))
        .flatten();
    let stroke = (meta.selected_pen != STOCK_NULL_PEN).then(|| {
        (
            colorref_to_rgb565(meta.pen_color),
            ctx.kernel
                .gdi
                .pen(meta.selected_pen)
                .map_or(1, |p| p.width)
                .clamp(1, 2048),
        )
    });
    sync_dib_from_guest(ctx, hdc)?;
    if let Some(mut surf) = surface_for_dc(ctx.kernel, hdc) {
        if ellipse {
            surf.ellipse_paint(rect, fill, stroke);
        } else if let Some(corner) = corner {
            surf.round_rect_paint(rect, corner, fill, stroke);
        } else {
            let [l, t, r, b] = rect.map(i64::from);
            if r > l && b > t {
                let (sw, sh) = surf.dimensions();
                if let Some(brush) = fill.as_ref() {
                    let (x, y) = (l.clamp(0, sw as i64), t.clamp(0, sh as i64));
                    let (right, bottom) = (r.clamp(0, sw as i64), b.clamp(0, sh as i64));
                    surf.fill_rect_paint(
                        x as i32,
                        y as i32,
                        (right - x).max(0) as i32,
                        (bottom - y).max(0) as i32,
                        brush,
                        rop3::PATCOPY,
                    );
                }
                let mut paint = |left: i64, top: i64, right: i64, bottom: i64, color: u16| {
                    let (x, y) = (left.max(0).min(sw as i64), top.max(0).min(sh as i64));
                    let (r, b) = (right.max(0).min(sw as i64), bottom.max(0).min(sh as i64));
                    if r > x && b > y {
                        surf.fill_rect(x as i32, y as i32, (r - x) as i32, (b - y) as i32, color);
                    }
                };
                if let Some((color, width)) = stroke {
                    let w = i64::from(width);
                    paint(l, t, r, (t + w).min(b), color);
                    paint(l, (b - w).max(t), r, b, color);
                    paint(l, t, (l + w).min(r), b, color);
                    paint((r - w).max(l), t, r, b, color);
                }
            }
        }
    }
    sync_dst_dib_to_guest(ctx, hdc)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

// A client may retain a GetDC handle across frames without ever calling
// ReleaseDC or EndPaint. Only publish blits to an actual window backing.
fn present_window_blit(ctx: &mut CallCtx<'_>, hdc: u32) {
    if ctx.kernel.window_dcs.values().any(|&dc| dc == hdc) {
        ctx.kernel.present_window_surfaces();
    }
}

pub(super) fn bit_blt(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // BitBlt(hdcDest, x, y, cx, cy, hdcSrc, x1, y1, rop) → BOOL.
    let hdc_dst = ctx.arg_u32(0)?;
    let x = ctx.arg_u32(1)? as i32;
    let y = ctx.arg_u32(2)? as i32;
    let cx = ctx.arg_u32(3)? as i32;
    let cy = ctx.arg_u32(4)? as i32;
    let hdc_src = ctx.arg_u32(5)?;
    let x1 = ctx.arg_u32(6)? as i32;
    let y1 = ctx.arg_u32(7)? as i32;
    let rop = ctx.arg_u32(8)?;
    if let Some(outcome) = before_copy(
        ctx,
        hdc_dst,
        [x, y, cx, cy],
        CopySource::Bitmap(hdc_src),
        rop,
    )? {
        return Ok(outcome);
    }
    log::debug!(
        "BitBlt(dst=0x{hdc_dst:08x} dst=({x},{y},{cx}x{cy}) src=0x{hdc_src:08x} src=({x1},{y1}) rop=0x{rop:08x})"
    );
    bit_blt_inner(ctx, hdc_dst, x, y, cx, cy, hdc_src, x1, y1, rop)?;
    present_window_blit(ctx, hdc_dst);
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// Decode an RGB565 pixel into 8-bit per channel using bit-replication
/// shifts. Equivalent in result to `r * 255 / 31` etc., but a few
/// times faster because the compiler can fold this into a couple of
/// shifts and ORs and avoid the integer divide.
#[inline]
pub(super) fn rgb565_to_888(px: u16) -> (u8, u8, u8) {
    let r5 = ((px >> 11) & 0x1f) as u8;
    let g6 = ((px >> 5) & 0x3f) as u8;
    let b5 = (px & 0x1f) as u8;
    let r = (r5 << 3) | (r5 >> 2);
    let g = (g6 << 2) | (g6 >> 4);
    let b = (b5 << 3) | (b5 >> 2);
    (r, g, b)
}

/// Read a DIB-backed bitmap's current pixels from guest memory and
/// convert them to RGB565. This makes writes the guest performed
/// directly through `ppvBits` (after `CreateDIBSection`) visible to
/// the rendering pipeline.
///
/// Fills the supplied scratch buffer (`out`) with `width * height * 2`
/// bytes of RGB565 pixels and reuses `raw_scratch` for the row read
/// from the guest. Both buffers persist across calls in
/// [`pocket_kernel::KernelState`] so a chatty BitBlt loop doesn't
/// allocate a fresh `Vec<u8>` per call.
pub(crate) fn snapshot_bitmap_pixels(ctx: &mut CallCtx<'_>, handle: u32) -> Option<Vec<u8>> {
    let bitmap = ctx.kernel.gdi.bitmap(handle)?.clone();
    if bitmap.dib_bits_va.is_some() && !bitmap.host_dirty {
        let mut raw = std::mem::take(&mut ctx.kernel.dib_decode_scratch);
        let mut pixels = Vec::new();
        let ok = snapshot_dib_into(ctx.cpu, &bitmap, &mut raw, &mut pixels);
        ctx.kernel.dib_decode_scratch = raw;
        if ok {
            return Some(pixels);
        }
        return None;
    }
    Some(bitmap.pixels)
}

pub(super) fn snapshot_dib_into(
    cpu: &mut dyn pocket_cpu::Cpu,
    bm: &pocket_kernel::gdi::Bitmap,
    raw_scratch: &mut Vec<u8>,
    out: &mut Vec<u8>,
) -> bool {
    let Some(bits_va) = bm.dib_bits_va else {
        return false;
    };
    let raw_len = (bm.dib_row_stride * bm.height) as usize;
    if raw_scratch.len() != raw_len {
        raw_scratch.resize(raw_len, 0);
    }
    if cpu.read_mem_into(bits_va, raw_scratch).is_err() {
        return false;
    }
    let out_len = (bm.width * bm.height * 2) as usize;
    if out.len() != out_len {
        out.resize(out_len, 0);
    }
    let row_bytes = (bm.width * 2) as usize;
    let stride = bm.dib_row_stride as usize;
    let raw = raw_scratch.as_slice();

    // Fast path: 16 bpp top-down DIBs with a row stride that already
    // matches our internal RGB565 layout collapse to a single
    // `copy_from_slice`. This is the common case for sprites the
    // game blits via `CreateDIBSection`. RGB555 DIBs need a per-pixel
    // re-pack instead, since only the blue channel lines up.
    if bm.bpp == 16 {
        for src_y in 0..bm.height {
            let dst_y = if bm.dib_bottom_up {
                bm.height - 1 - src_y
            } else {
                src_y
            };
            let row_off = (src_y as usize) * stride;
            let dst_row = (dst_y as usize) * row_bytes;
            if row_off + row_bytes > raw.len() || dst_row + row_bytes > out.len() {
                continue;
            }
            if bm.dib_rgb555 {
                let src = &raw[row_off..row_off + row_bytes];
                let dst = &mut out[dst_row..dst_row + row_bytes];
                for (s, d) in src.chunks_exact(2).zip(dst.chunks_exact_mut(2)) {
                    let p = pocket_kernel::gdi::rgb555_to_rgb565(u16::from_le_bytes([s[0], s[1]]));
                    d.copy_from_slice(&p.to_le_bytes());
                }
            } else {
                out[dst_row..dst_row + row_bytes]
                    .copy_from_slice(&raw[row_off..row_off + row_bytes]);
            }
        }
        return true;
    }

    for src_y in 0..bm.height {
        let dst_y = if bm.dib_bottom_up {
            bm.height - 1 - src_y
        } else {
            src_y
        };
        let row_off = (src_y as usize) * stride;
        let dst_row = (dst_y as usize) * row_bytes;
        for x in 0..bm.width {
            let rgb = match bm.bpp {
                8 => {
                    let idx = raw[row_off + x as usize] as usize;
                    *bm.dib_palette.get(idx).unwrap_or(&0)
                }
                4 => {
                    let b = raw[row_off + (x as usize) / 2];
                    let nib = if x & 1 == 0 { b >> 4 } else { b & 0x0F };
                    *bm.dib_palette.get(nib as usize).unwrap_or(&0)
                }
                1 => {
                    let b = raw[row_off + (x as usize) / 8];
                    let bit = 7 - (x & 7);
                    let v = ((b >> bit) & 1) as usize;
                    *bm.dib_palette.get(v).unwrap_or(&0)
                }
                24 => pocket_kernel::framebuffer::pack_rgb565(
                    raw[row_off + x as usize * 3 + 2],
                    raw[row_off + x as usize * 3 + 1],
                    raw[row_off + x as usize * 3],
                ),
                32 => pocket_kernel::framebuffer::pack_rgb565(
                    raw[row_off + x as usize * 4 + 2],
                    raw[row_off + x as usize * 4 + 1],
                    raw[row_off + x as usize * 4],
                ),
                _ => 0,
            };
            let off = dst_row + (x as usize) * 2;
            out[off] = rgb as u8;
            out[off + 1] = (rgb >> 8) as u8;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bit_blt_inner(
    ctx: &mut CallCtx<'_>,
    hdc_dst: u32,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    hdc_src: u32,
    x1: i32,
    y1: i32,
    rop: u32,
) -> Result<(), KernelError> {
    // CPU rendering through DIB bits and GDI drawing share the same pixels.
    // Import the destination before a partial blit, otherwise publishing the
    // host cache erases direct guest writes outside the blit (Mini Kayak HUD).
    sync_dib_from_guest(ctx, hdc_dst)?;

    if std::env::var_os("POCKETHLE_CONTROL_PAINT_TRACE").is_some() {
        log::info!(
            "GDI blit dst={hdc_dst:x} ({x},{y},{cx},{cy}) src={hdc_src:x} ({x1},{y1}) rop={rop:x}"
        );
    }
    // Materialise the source pixels into a kernel-level scratch
    // `Vec<u8>` instead of cloning the full source surface every
    // call. Derby is a particularly egregious case: the previous
    // implementation cloned the entire 153 KiB framebuffer on every
    // screen->memory blit, churning megabytes per frame through the
    // allocator. Reusing one buffer across the whole run amortises
    // away that allocation pressure.
    // The pattern operand comes from the destination DC's selected
    // brush. Only a handful of ROP codes reference it, so a missing DC
    // is not itself a reason to bail.
    let pat = ctx
        .kernel
        .gdi
        .dc(hdc_dst)
        .and_then(|dc| ctx.kernel.gdi.brush_paint(dc.selected_brush, dc))
        .unwrap_or(pocket_kernel::gdi::BrushPaint::Solid(0));

    // ROPs that ignore the source (BLACKNESS, WHITENESS, DSTINVERT,
    // PATCOPY, ...) need no source rectangle at all — real GDI does not
    // read one, and requiring a valid `hdcSrc` here would drop the
    // operation entirely.
    if !rop3::uses_src(rop) {
        if hdc_dst == GDI_SCREEN_DC {
            adapt_panel_to_presentation(ctx, x, y, cx, cy);
        }
        if let Some(mut dst) = surface_for_dc(ctx.kernel, hdc_dst) {
            dst.fill_rect_paint(x, y, cx, cy, &pat, rop);
        }
        sync_dst_dib_to_guest(ctx, hdc_dst)?;
        if hdc_dst == GDI_SCREEN_DC {
            ctx.kernel.framebuffer.mark_dirty();
        }
        return Ok(());
    }

    let mut scratch = std::mem::take(&mut ctx.kernel.bit_blt_src_scratch);
    let mut decode_scratch = std::mem::take(&mut ctx.kernel.dib_decode_scratch);

    // Only materialise the clamped source window. For a full-surface
    // request this reads the whole source as before; for the atlas
    // sprite case (a small rect out of a large bitmap) it reads just
    // the bytes that can reach the destination.
    let (full_w, full_h) = blit_source_dims(ctx, hdc_src);
    let (src_w, src_h, ok) = match clamp_source_window(x1, y1, cx, cy, full_w, full_h) {
        Some((sx0, sy0, cw, ch)) if cw < full_w as i32 || ch < full_h as i32 => (
            cw as u32,
            ch as u32,
            read_blit_source_window(
                ctx,
                hdc_src,
                sx0,
                sy0,
                cw,
                ch,
                &mut scratch,
                &mut decode_scratch,
            ),
        ),
        _ => read_blit_source(ctx, hdc_src, &mut scratch, &mut decode_scratch),
    };

    if hdc_dst == GDI_SCREEN_DC {
        adapt_panel_to_presentation(ctx, x, y, cx, cy);
    }

    if ok && src_w != 0 && src_h != 0 {
        if let Some(mut dst) = surface_for_dc(ctx.kernel, hdc_dst) {
            // The scratch holds exactly the clamped window, so replay
            // `blit_from_bytes_rop`'s own mapping: the window's top-left
            // lands where the unclamped blit would have put it.
            let (sx0, sy0, cw, ch) =
                clamp_source_window(x1, y1, cx, cy, full_w, full_h).unwrap_or((x1, y1, cx, cy));
            let dest_x0 = x + (sx0 - x1);
            let dest_y0 = y + (sy0 - y1);
            dst.blit_from_bytes_rop_paint(
                dest_x0, dest_y0, 0, 0, cw, ch, &scratch, src_w, src_h, rop, &pat,
            );
        }
    }

    // Hand the scratch buffers back so the next BitBlt reuses them.
    ctx.kernel.bit_blt_src_scratch = scratch;
    ctx.kernel.dib_decode_scratch = decode_scratch;

    sync_dst_dib_to_guest(ctx, hdc_dst)?;
    if hdc_dst == GDI_SCREEN_DC {
        ctx.kernel.framebuffer.mark_dirty();
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stretch_blt_inner(
    ctx: &mut CallCtx<'_>,
    hdc_dst: u32,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    hdc_src: u32,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    rop: u32,
) -> Result<(), KernelError> {
    // CPU rendering through DIB bits and GDI drawing share the same pixels.
    // Import the destination before a partial blit, otherwise publishing the
    // host cache erases direct guest writes outside the blit (Mini Kayak HUD).
    sync_dib_from_guest(ctx, hdc_dst)?;

    if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 {
        return Ok(());
    }
    let pat = ctx
        .kernel
        .gdi
        .dc(hdc_dst)
        .and_then(|dc| ctx.kernel.gdi.brush_paint(dc.selected_brush, dc))
        .unwrap_or(pocket_kernel::gdi::BrushPaint::Solid(0));
    let mut scratch = std::mem::take(&mut ctx.kernel.bit_blt_src_scratch);
    let mut decode_scratch = std::mem::take(&mut ctx.kernel.dib_decode_scratch);
    let (src_w, src_h, ok) = read_blit_source(ctx, hdc_src, &mut scratch, &mut decode_scratch);
    log::debug!(
        "StretchBlt source resolved: ok={ok} size={src_w}x{src_h} bytes={} nonzero={}",
        scratch.len(),
        scratch.iter().any(|&byte| byte != 0)
    );
    if hdc_dst == GDI_SCREEN_DC {
        adapt_panel_to_presentation(ctx, dx, dy, dw, dh);
    }
    if ok && src_w != 0 && src_h != 0 {
        if let Some(mut dst) = surface_for_dc(ctx.kernel, hdc_dst) {
            for y in 0..dh {
                let source_y = sy + (y * sh / dh);
                for x in 0..dw {
                    let source_x = sx + (x * sw / dw);
                    if source_x < 0
                        || source_y < 0
                        || source_x >= src_w as i32
                        || source_y >= src_h as i32
                    {
                        continue;
                    }
                    let off = (source_y as usize * src_w as usize + source_x as usize) * 2;
                    if off + 1 >= scratch.len() {
                        continue;
                    }
                    let source = u16::from_le_bytes([scratch[off], scratch[off + 1]]);
                    let destination = dst.pixel(dx + x, dy + y);
                    let pixel = pocket_kernel::gdi::rop3::apply(
                        rop,
                        pat.sample(dx + x, dy + y),
                        source,
                        destination,
                    );
                    dst.put_pixel(dx + x, dy + y, pixel);
                }
            }
            dst.mark_dirty();
        }
    }
    ctx.kernel.bit_blt_src_scratch = scratch;
    ctx.kernel.dib_decode_scratch = decode_scratch;
    sync_dst_dib_to_guest(ctx, hdc_dst)?;
    if hdc_dst == GDI_SCREEN_DC {
        ctx.kernel.framebuffer.mark_dirty();
    }
    Ok(())
}

/// Let the emulated panel take the shape of the surface the game
/// presents to the screen.
///
/// Windows Mobile titles frequently draw in an orientation the
/// portrait 240x320 default cannot hold: Sonic Unleashed renders
/// landscape 320x240 and blits that straight to the screen DC,
/// because on the real handheld the display is rotated first. With a
/// pinned portrait panel that blit was clipped and the visible frame
/// was a corner crop of the real image.
///
/// Only full-screen presentations qualify: the blit must start at the
/// top-left and cover at least as many pixels as the current panel,
/// which rules out dirty-rectangle updates shrinking the display.
fn adapt_panel_to_presentation(ctx: &mut CallCtx<'_>, x: i32, y: i32, cx: i32, cy: i32) {
    const MIN_EDGE: i32 = 64;
    const MAX_EDGE: i32 = 2048;
    if x != 0 || y != 0 {
        return;
    }
    if !(MIN_EDGE..=MAX_EDGE).contains(&cx) || !(MIN_EDGE..=MAX_EDGE).contains(&cy) {
        return;
    }
    let (w, h) = (cx as u32, cy as u32);
    let (cur_w, cur_h) = (ctx.kernel.framebuffer.width, ctx.kernel.framebuffer.height);
    if (w, h) == (cur_w, cur_h) || w * h < cur_w * cur_h {
        return;
    }
    log::info!("panel follows presented surface: {cur_w}x{cur_h} -> {w}x{h}");
    ctx.kernel.framebuffer.resize(w, h);
}

/// Resolve the source pixels of a BitBlt into `scratch` (RGB565
/// little-endian, top-down, stride = `width * 2`). Returns
/// `(width, height, ok)`. `decode_scratch` is used internally as
/// the raw guest read buffer when the source is a DIB-backed bitmap.
/// Cheap (width, height) of the surface a blit would read from, without
/// touching any pixel bytes. Callers use this to clamp a source window
/// before materialising anything.
fn blit_source_dims(ctx: &CallCtx<'_>, hdc_src: u32) -> (u32, u32) {
    let Some(dc) = ctx.kernel.gdi.dc(hdc_src) else {
        return (0, 0);
    };
    match dc.surface {
        pocket_kernel::gdi::DcSurface::Screen => {
            let fb = &ctx.kernel.framebuffer;
            (fb.width, fb.height)
        }
        pocket_kernel::gdi::DcSurface::Memory => match dc.selected_bitmap {
            Some(bh) => ctx
                .kernel
                .gdi
                .bitmap(bh)
                .map(|b| (b.width, b.height))
                .unwrap_or((0, 0)),
            None => (0, 0),
        },
    }
}

/// Same clamping `Surface::blit_from_bytes_rop` applies internally:
/// intersect the requested source window with the surface bounds.
/// Returns `(sx0, sy0, copy_w, copy_h)`, all in surface coordinates.
fn clamp_source_window(
    sx: i32,
    sy: i32,
    w: i32,
    h: i32,
    src_w: u32,
    src_h: u32,
) -> Option<(i32, i32, i32, i32)> {
    if w <= 0 || h <= 0 || src_w == 0 || src_h == 0 {
        return None;
    }
    let sx0 = sx.max(0).min(src_w as i32);
    let sy0 = sy.max(0).min(src_h as i32);
    let sx1 = (sx + w).max(0).min(src_w as i32);
    let sy1 = (sy + h).max(0).min(src_h as i32);
    if sx0 >= sx1 || sy0 >= sy1 {
        return None;
    }
    Some((sx0, sy0, sx1 - sx0, sy1 - sy0))
}

/// `read_blit_source`, but only materialise the `window` rectangle of
/// the source surface. The scratch buffer comes back laid out as a
/// dense `copy_w x copy_h` RGB565 image whose (0, 0) is the window's
/// top-left corner, so the caller blits it with the same math
/// `blit_from_bytes_rop` would have used for the unclipped request.
///
/// Sprite atlases make this the common case by construction: a game
/// blits a 20x40 or 40x40 cell out of a much larger bitmap hundreds of
/// times per frame, and the full-surface copy dominated profiles.
#[allow(clippy::too_many_arguments)]
fn read_blit_source_window(
    ctx: &mut CallCtx<'_>,
    hdc_src: u32,
    sx0: i32,
    sy0: i32,
    copy_w: i32,
    copy_h: i32,
    scratch: &mut Vec<u8>,
    decode_scratch: &mut Vec<u8>,
) -> bool {
    let Some(dc) = ctx.kernel.gdi.dc(hdc_src).cloned() else {
        scratch.clear();
        return false;
    };
    ctx.kernel.gdi.resolve_dc_bitmap(&dc);
    let row_bytes = copy_w as usize * 2;
    match dc.surface {
        pocket_kernel::gdi::DcSurface::Screen => {
            let Ok(fb) = ctx
                .kernel
                .framebuffer
                .cpu()
                .map_err(|error| log::error!("GDI blit read: {error}"))
            else {
                scratch.clear();
                return false;
            };
            let fb_stride = fb.width as usize * 2;
            if scratch.len() != row_bytes * copy_h as usize {
                scratch.resize(row_bytes * copy_h as usize, 0);
            }
            for row in 0..copy_h as usize {
                let src_off = (sy0 as usize + row) * fb_stride + sx0 as usize * 2;
                let dst_off = row * row_bytes;
                if src_off + row_bytes > fb.pixels.len() {
                    continue;
                }
                scratch[dst_off..dst_off + row_bytes]
                    .copy_from_slice(&fb.pixels[src_off..src_off + row_bytes]);
            }
            true
        }
        pocket_kernel::gdi::DcSurface::Memory => match dc.selected_bitmap {
            Some(bh) => {
                let dib_meta = ctx
                    .kernel
                    .gdi
                    .bitmap(bh)
                    .filter(|b| b.dib_bits_va.is_some())
                    .cloned();
                if let Some(bm) = dib_meta {
                    let stride = bm.dib_row_stride as usize;
                    let first_row_guest: i32 = if bm.dib_bottom_up {
                        bm.height as i32 - 1 - (sy0 + copy_h - 1)
                    } else {
                        sy0
                    };
                    let bits_per_px: u32 = match bm.bpp {
                        1 => 1,
                        4 => 4,
                        8 => 8,
                        24 => 24,
                        32 => 32,
                        _ => 16,
                    };
                    let aligned_sx = if bits_per_px < 8 { (sx0 / 8) * 8 } else { sx0 };
                    let byte_off = (aligned_sx as u32) * bits_per_px / 8;
                    // Raw rows are `stride` bytes apart; the last row
                    // only needs the bytes from `byte_off` onward, so
                    // a sub-byte read never runs past the DIB tail.
                    let raw_rows = if copy_h > 1 {
                        stride * (copy_h as usize - 1) + stride.saturating_sub(byte_off as usize)
                    } else {
                        stride.saturating_sub(byte_off as usize)
                    };
                    if decode_scratch.len() != raw_rows {
                        decode_scratch.resize(raw_rows, 0);
                    }
                    let base_va = bm
                        .dib_bits_va
                        .map(|va| va + (first_row_guest as u32) * stride as u32 + byte_off);
                    if scratch.len() != row_bytes * copy_h as usize {
                        scratch.resize(row_bytes * copy_h as usize, 0);
                    }
                    if let Some(va) = base_va {
                        if ctx.cpu.read_mem_into(va, decode_scratch).is_ok() {
                            decode_dib_window(
                                &bm,
                                decode_scratch,
                                sx0,
                                aligned_sx,
                                copy_w,
                                copy_h,
                                scratch,
                            );
                            return true;
                        }
                    }
                    // Guest read failed — fall back to the host cache.
                    copy_window_from_host_pixels(&bm, sx0, sy0, copy_w, copy_h, scratch)
                } else {
                    match ctx.kernel.gdi.bitmap(bh) {
                        Some(b) => {
                            copy_window_from_host_pixels(b, sx0, sy0, copy_w, copy_h, scratch)
                        }
                        None => {
                            scratch.clear();
                            false
                        }
                    }
                }
            }
            None => {
                scratch.clear();
                false
            }
        },
    }
}

/// Copy `copy_w x copy_h` from the host-side RGB565 cache into
/// `scratch` as a dense window image.
fn copy_window_from_host_pixels(
    bm: &pocket_kernel::gdi::Bitmap,
    sx0: i32,
    sy0: i32,
    copy_w: i32,
    copy_h: i32,
    scratch: &mut Vec<u8>,
) -> bool {
    let row_bytes = copy_w as usize * 2;
    let stride = bm.width as usize * 2;
    if scratch.len() != row_bytes * copy_h as usize {
        scratch.resize(row_bytes * copy_h as usize, 0);
    }
    for row in 0..copy_h as usize {
        let src_off = (sy0 as usize + row) * stride + sx0 as usize * 2;
        let dst_off = row * row_bytes;
        if src_off + row_bytes > bm.pixels.len() {
            continue;
        }
        scratch[dst_off..dst_off + row_bytes]
            .copy_from_slice(&bm.pixels[src_off..src_off + row_bytes]);
    }
    true
}

/// Decode a window of a guest-side DIB (any supported depth, either
/// orientation) into `scratch` as dense RGB565. `decode_scratch` holds
/// `copy_h` raw rows read from guest memory starting at the row that
/// maps to source row `sy0` (for bottom-up DIBs the reads walk upward,
/// so the first guest row is the *bottom* row of the window).
#[allow(clippy::too_many_arguments)]
pub(super) fn decode_dib_window(
    bm: &pocket_kernel::gdi::Bitmap,
    raw: &[u8],
    sx0: i32,
    aligned_sx: i32,
    copy_w: i32,
    copy_h: i32,
    scratch: &mut [u8],
) {
    let stride = bm.dib_row_stride as usize;
    let row_bytes = copy_w as usize * 2;
    // Byte offset of surface column `sx0` within a guest row. The raw
    // rows were read starting at that offset, so surface column
    // `sx0 + col` lives at raw offset `col * bytes_per_px` relative to
    // the row start... except for sub-byte depths, where the read was
    // aligned down to a byte boundary and the prefix bits must be
    // skipped per pixel.
    let bits_per_px: u32 = match bm.bpp {
        1 => 1,
        4 => 4,
        8 => 8,
        24 => 24,
        32 => 32,
        _ => 16,
    };
    let prefix_bytes = (aligned_sx as u32 * bits_per_px / 8) as usize;
    for row in 0..copy_h as usize {
        let src_row = row * stride;
        // Raw rows arrive in guest fetch order. Bottom-up DIBs store
        // rows upside down, and the fetch started at the guest row of
        // the window's LAST surface row, so raw row `r` maps to
        // surface row `copy_h - 1 - r`.
        let surf_row = if bm.dib_bottom_up {
            copy_h - 1 - row as i32
        } else {
            row as i32
        };
        let dst_row = surf_row as usize * row_bytes;
        // 16 bpp non-555 rows are already RGB565: straight row copy.
        if bm.bpp == 16 && !bm.dib_rgb555 {
            let off = src_row;
            if off + row_bytes <= raw.len() && dst_row + row_bytes <= scratch.len() {
                scratch[dst_row..dst_row + row_bytes].copy_from_slice(&raw[off..off + row_bytes]);
            }
            continue;
        }
        for col in 0..copy_w as usize {
            let x = sx0 + col as i32;
            let bit_pos = (x as u32 * bits_per_px) as usize - prefix_bytes * 8;
            let byte_off = src_row + bit_pos / 8;
            let rgb: u16 = match bm.bpp {
                16 => {
                    let off = byte_off;
                    if off + 1 >= raw.len() {
                        0
                    } else if bm.dib_rgb555 {
                        pocket_kernel::gdi::rgb555_to_rgb565(u16::from_le_bytes([
                            raw[off],
                            raw[off + 1],
                        ]))
                    } else {
                        u16::from_le_bytes([raw[off], raw[off + 1]])
                    }
                }
                8 => {
                    let off = byte_off;
                    *bm.dib_palette
                        .get(raw.get(off).copied().unwrap_or(0) as usize)
                        .unwrap_or(&0)
                }
                4 => {
                    let b = raw.get(byte_off).copied().unwrap_or(0);
                    let nib = if x & 1 == 0 { b >> 4 } else { b & 0x0F };
                    *bm.dib_palette.get(nib as usize).unwrap_or(&0)
                }
                1 => {
                    let b = raw.get(byte_off).copied().unwrap_or(0);
                    let v = ((b >> (7 - (x & 7))) & 1) as usize;
                    *bm.dib_palette.get(v).unwrap_or(&0)
                }
                24 => {
                    let off = byte_off;
                    if off + 2 >= raw.len() {
                        0
                    } else {
                        pocket_kernel::framebuffer::pack_rgb565(
                            raw[off + 2],
                            raw[off + 1],
                            raw[off],
                        )
                    }
                }
                32 => {
                    let off = byte_off;
                    if off + 2 >= raw.len() {
                        0
                    } else {
                        pocket_kernel::framebuffer::pack_rgb565(
                            raw[off + 2],
                            raw[off + 1],
                            raw[off],
                        )
                    }
                }
                _ => 0,
            };
            let off = dst_row + col * 2;
            if off + 1 < scratch.len() {
                scratch[off..off + 2].copy_from_slice(&rgb.to_le_bytes());
            }
        }
    }
}

fn read_blit_source(
    ctx: &mut CallCtx<'_>,
    hdc_src: u32,
    scratch: &mut Vec<u8>,
    decode_scratch: &mut Vec<u8>,
) -> (u32, u32, bool) {
    let dc = match ctx.kernel.gdi.dc(hdc_src).cloned() {
        Some(d) => d,
        None => {
            scratch.clear();
            return (0, 0, false);
        }
    };
    ctx.kernel.gdi.resolve_dc_bitmap(&dc);
    match dc.surface {
        pocket_kernel::gdi::DcSurface::Screen => {
            let Ok(fb) = ctx
                .kernel
                .framebuffer
                .cpu()
                .map_err(|error| log::error!("GDI blit read: {error}"))
            else {
                scratch.clear();
                return (0, 0, false);
            };
            let needed = fb.pixels.len();
            if scratch.len() != needed {
                scratch.resize(needed, 0);
            }
            scratch.copy_from_slice(&fb.pixels);
            (fb.width, fb.height, true)
        }
        pocket_kernel::gdi::DcSurface::Memory => match dc.selected_bitmap {
            Some(bh) => {
                // First decide whether we have to pull pixels from
                // the guest's DIB section (the host-side `pixels`
                // cache may be out of date if the guest wrote
                // through `ppvBits`).
                let dib_meta = ctx
                    .kernel
                    .gdi
                    .bitmap(bh)
                    .filter(|b| b.dib_bits_va.is_some())
                    .cloned();
                if let Some(bm) = dib_meta {
                    if snapshot_dib_into(ctx.cpu, &bm, decode_scratch, scratch) {
                        return (bm.width, bm.height, true);
                    }
                    // Fall back to the host cache if the guest read
                    // failed for any reason.
                    let needed = bm.pixels.len();
                    if scratch.len() != needed {
                        scratch.resize(needed, 0);
                    }
                    scratch.copy_from_slice(&bm.pixels);
                    (bm.width, bm.height, true)
                } else {
                    match ctx.kernel.gdi.bitmap(bh) {
                        Some(b) => {
                            let needed = b.pixels.len();
                            if scratch.len() != needed {
                                scratch.resize(needed, 0);
                            }
                            scratch.copy_from_slice(&b.pixels);
                            (b.width, b.height, true)
                        }
                        None => {
                            scratch.clear();
                            (0, 0, false)
                        }
                    }
                }
            }
            None => {
                scratch.clear();
                (0, 0, false)
            }
        },
    }
}

/// Pocket PC games frequently `BitBlt` an asset into a `CreateDIBSection`
/// memory DC and then read the pixels out by dereferencing the
/// `ppvBits` pointer the section reported. Our drawing primitives keep
/// the canonical pixels in a host-side RGB565 cache (`Bitmap::pixels`),
/// so without an explicit flush the guest's pointer would still point
/// at zero-initialized memory and every subsequent direct-pixel read
/// (e.g. the splash-screen blit-to-FB seen in JumpyBall) would silently
/// produce a black frame.
///
/// After every operation that mutates a DC, call this to push the host
/// pixels back into the guest VA at `dib_bits_va` in the DIB's native
/// bit depth and orientation.
pub(super) fn sync_dst_dib_to_guest(ctx: &mut CallCtx<'_>, hdc: u32) -> Result<(), KernelError> {
    let dc = match ctx.kernel.gdi.dc(hdc).cloned() {
        Some(dc) => dc,
        None => return Ok(()),
    };
    if !matches!(dc.surface, pocket_kernel::gdi::DcSurface::Memory) {
        return Ok(());
    }
    let bm_h = match dc.selected_bitmap {
        Some(h) => h,
        None => return Ok(()),
    };
    sync_bitmap_to_guest(ctx, bm_h)
}

/// EGL pixmaps share GDI's original DIB layout and writeback rules.
pub(crate) fn sync_bitmap_to_guest(ctx: &mut CallCtx<'_>, bm_h: u32) -> Result<(), KernelError> {
    // Skip the encode + write_mem entirely when the host pixels
    // haven't been touched since the previous sync. Pocket Derby
    // and most other GDI-driven games hit this path: the same
    // memory DC is selected for back-to-back BitBlt sources where
    // the bitmap itself only changes once every few frames.
    let (bits_va, w, h, bpp, stride, bottom_up, palette_empty, rgb555) = {
        let bm = match ctx.kernel.gdi.bitmap_mut(bm_h) {
            Some(b) => b,
            None => return Ok(()),
        };
        if !bm.host_dirty {
            return Ok(());
        }
        let Some(va) = bm.dib_bits_va else {
            // No mapped guest memory to push to \u2014 still clear the
            // dirty bit so we don't keep retrying every BitBlt.
            bm.host_dirty = false;
            return Ok(());
        };
        // Optimistically clear the dirty bit; the encode below is
        // the host -> guest sync that satisfies it.
        bm.host_dirty = false;
        (
            va,
            bm.width,
            bm.height,
            bm.bpp,
            bm.dib_row_stride,
            bm.dib_bottom_up,
            bm.dib_palette.is_empty(),
            bm.dib_rgb555,
        )
    };

    // Fast path: 16 bpp top-down RGB565 DIB with stride matching our
    // native row layout collapses to a single `write_mem`. Most
    // memory back-buffers fall into this case.
    if bpp == 16 && stride == w * 2 && !bottom_up && !rgb555 {
        let bm = match ctx.kernel.gdi.bitmap(bm_h) {
            Some(b) => b,
            None => return Ok(()),
        };
        ctx.cpu.write_mem(bits_va, &bm.pixels)?;
        return Ok(());
    }

    // General path. We re-fetch the bitmap by reference here so we
    // don't have to clone its `pixels` (~150 KiB for the Derby
    // back-buffer) every BitBlt.
    let mut buf = std::mem::take(&mut ctx.kernel.dib_sync_scratch);
    let buf_len = (stride * h) as usize;
    if buf.len() != buf_len {
        buf.resize(buf_len, 0);
    }

    {
        let bm = match ctx.kernel.gdi.bitmap(bm_h) {
            Some(b) => b,
            None => {
                ctx.kernel.dib_sync_scratch = buf;
                return Ok(());
            }
        };
        encode_pixels_to_dib(bm, &mut buf);
    }
    let _ = palette_empty;

    ctx.cpu.write_mem(bits_va, &buf)?;
    ctx.kernel.dib_sync_scratch = buf;
    Ok(())
}

/// Encode `bm.pixels` (RGB565 little-endian, top-down) into the DIB
/// pixel layout described by `bm.dib_*` fields and write the result
/// into `buf`. Caller is responsible for sizing `buf` to
/// `bm.dib_row_stride * bm.height` and for actually writing the
/// result back to guest memory.
// Chopper Fight overlays labels on DIB pixels written directly by the guest.
pub(crate) fn sync_dib_from_guest(ctx: &mut CallCtx<'_>, hdc: u32) -> Result<(), KernelError> {
    let bitmap_handle = match ctx.kernel.gdi.dc(hdc).and_then(|dc| dc.selected_bitmap) {
        Some(handle) => handle,
        None => return Ok(()),
    };
    let bitmap = match ctx.kernel.gdi.bitmap(bitmap_handle).cloned() {
        Some(bitmap) if bitmap.dib_bits_va.is_some() && !bitmap.host_dirty => bitmap,
        _ => return Ok(()),
    };
    let mut raw = std::mem::take(&mut ctx.kernel.dib_decode_scratch);
    let mut pixels = std::mem::take(&mut ctx.kernel.dib_sync_scratch);
    if snapshot_dib_into(ctx.cpu, &bitmap, &mut raw, &mut pixels) {
        if let Some(host_bitmap) = ctx.kernel.gdi.bitmap_mut(bitmap_handle) {
            if host_bitmap.pixels.len() == pixels.len() {
                host_bitmap.pixels.copy_from_slice(&pixels);
                host_bitmap.host_dirty = false;
            }
        }
    }
    ctx.kernel.dib_decode_scratch = raw;
    ctx.kernel.dib_sync_scratch = pixels;
    Ok(())
}

pub(super) fn encode_pixels_to_dib(bm: &pocket_kernel::gdi::Bitmap, buf: &mut [u8]) {
    // A palette DIB usually reuses a small set of RGB565 colours. Resolve
    // each distinct colour once per conversion instead of scanning the full
    // palette for every pixel. Keep the first index on exact-colour ties.
    // The cache is local: palette changes between GDI operations remain visible.
    let mut palette_cache = std::collections::HashMap::<u16, u8>::new();
    if bm.bpp == 8 {
        for (i, &colour) in bm.dib_palette.iter().enumerate() {
            palette_cache.entry(colour).or_insert(i as u8);
        }
    }
    let stride = bm.dib_row_stride as usize;
    for src_y in 0..bm.height {
        let dst_y = if bm.dib_bottom_up {
            bm.height - 1 - src_y
        } else {
            src_y
        };
        let src_row = (src_y * bm.width * 2) as usize;
        let dst_row = (dst_y as usize) * stride;
        match bm.bpp {
            16 => {
                let row_bytes = (bm.width * 2) as usize;
                if src_row + row_bytes > bm.pixels.len() || dst_row + row_bytes > buf.len() {
                    continue;
                }
                if bm.dib_rgb555 {
                    let src = &bm.pixels[src_row..src_row + row_bytes];
                    let dst = &mut buf[dst_row..dst_row + row_bytes];
                    for (s, d) in src.chunks_exact(2).zip(dst.chunks_exact_mut(2)) {
                        let p =
                            pocket_kernel::gdi::rgb565_to_rgb555(u16::from_le_bytes([s[0], s[1]]));
                        d.copy_from_slice(&p.to_le_bytes());
                    }
                } else {
                    buf[dst_row..dst_row + row_bytes]
                        .copy_from_slice(&bm.pixels[src_row..src_row + row_bytes]);
                }
            }
            24 => {
                for x in 0..bm.width {
                    let off = src_row + (x as usize) * 2;
                    if off + 1 >= bm.pixels.len() {
                        continue;
                    }
                    let px = u16::from_le_bytes([bm.pixels[off], bm.pixels[off + 1]]);
                    let (r, g, b) = rgb565_to_888(px);
                    let off2 = dst_row + (x as usize) * 3;
                    if off2 + 2 < buf.len() {
                        buf[off2] = b;
                        buf[off2 + 1] = g;
                        buf[off2 + 2] = r;
                    }
                }
            }
            32 => {
                for x in 0..bm.width {
                    let off = src_row + (x as usize) * 2;
                    if off + 1 >= bm.pixels.len() {
                        continue;
                    }
                    let px = u16::from_le_bytes([bm.pixels[off], bm.pixels[off + 1]]);
                    let (r, g, b) = rgb565_to_888(px);
                    let off2 = dst_row + (x as usize) * 4;
                    if off2 + 3 < buf.len() {
                        buf[off2] = b;
                        buf[off2 + 1] = g;
                        buf[off2 + 2] = r;
                        buf[off2 + 3] = 0;
                    }
                }
            }
            8 if !bm.dib_palette.is_empty() => {
                for x in 0..bm.width {
                    let off = src_row + (x as usize) * 2;
                    if off + 1 >= bm.pixels.len() {
                        continue;
                    }
                    let px = u16::from_le_bytes([bm.pixels[off], bm.pixels[off + 1]]);
                    let best_i = if let Some(&index) = palette_cache.get(&px) {
                        index
                    } else {
                        let (r, g, b) = rgb565_to_888(px);
                        let mut best_i = 0u8;
                        let mut best_d = u32::MAX;
                        for (i, &p) in bm.dib_palette.iter().enumerate() {
                            let (pr, pg, pb) = rgb565_to_888(p);
                            let dr = pr.abs_diff(r) as u32;
                            let dg = pg.abs_diff(g) as u32;
                            let db = pb.abs_diff(b) as u32;
                            let d = dr * dr + dg * dg + db * db;
                            if d < best_d {
                                best_d = d;
                                best_i = i as u8;
                            }
                        }
                        palette_cache.insert(px, best_i);
                        best_i
                    };
                    let off2 = dst_row + x as usize;
                    if off2 < buf.len() {
                        buf[off2] = best_i;
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn ellipse(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    draw_closed_shape(ctx, None, true)
}

pub(super) fn pat_blt(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let x = ctx.arg_u32(1)? as i32;
    let y = ctx.arg_u32(2)? as i32;
    let w = ctx.arg_u32(3)? as i32;
    let h = ctx.arg_u32(4)? as i32;
    let rop = ctx.arg_u32(5)?;
    if std::env::var_os("POCKETHLE_CONTROL_PAINT_TRACE").is_some() {
        log::info!("GDI PatBlt dst={hdc:x} ({x},{y},{w},{h}) rop={rop:x}");
    }
    let dc_meta = match ctx.kernel.gdi.dc(hdc).cloned() {
        Some(d) => d,
        None => return Ok(DispatchOutcome::ReturnedR0(0)),
    };
    let paint = ctx
        .kernel
        .gdi
        .brush_paint(dc_meta.selected_brush, &dc_meta)
        .unwrap_or(pocket_kernel::gdi::BrushPaint::Solid(0));
    if let Some(mut surf) = surface_for_dc(ctx.kernel, hdc) {
        // PatBlt has no source operand, so BLACKNESS/WHITENESS/
        // DSTINVERT/PATINVERT are as common here as PATCOPY.
        surf.fill_rect_paint(x, y, w, h, &paint, rop);
    }
    sync_dst_dib_to_guest(ctx, hdc)?;
    if hdc == GDI_SCREEN_DC {
        ctx.kernel.framebuffer.mark_dirty();
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn stretch_blt(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Treat StretchBlt as BitBlt for now — destination and source
    // sizes match in practice for the JumpyBall sprite path.
    let hdc_dst = ctx.arg_u32(0)?;
    let dx = ctx.arg_u32(1)? as i32;
    let dy = ctx.arg_u32(2)? as i32;
    let dw = ctx.arg_u32(3)? as i32;
    let dh = ctx.arg_u32(4)? as i32;
    let hdc_src = ctx.arg_u32(5)?;
    let sx = ctx.arg_u32(6)? as i32;
    let sy = ctx.arg_u32(7)? as i32;
    let sw = ctx.arg_u32(8)? as i32;
    let sh = ctx.arg_u32(9)? as i32;
    let rop = ctx.arg_u32(10)?;
    if let Some(outcome) = before_copy(
        ctx,
        hdc_dst,
        [dx, dy, dw, dh],
        CopySource::Bitmap(hdc_src),
        rop,
    )? {
        return Ok(outcome);
    }
    stretch_blt_inner(ctx, hdc_dst, dx, dy, dw, dh, hdc_src, sx, sy, sw, sh, rop)?;
    present_window_blit(ctx, hdc_dst);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn ext_escape(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const GETGXINFO: u32 = 0x0002_0000;
    const GETRAWFRAMEBUFFER: u32 = 0x0002_0001;
    const KF_DIRECT565: u32 = 0x0000_0080;
    const QUERYESCSUPPORT: u32 = 8;
    let escape = ctx.arg_u32(1)?;
    let columns = pocket_kernel::gapi_uses_columns(ctx.kernel);
    // A legacy landscape driver can expose logical geometry and the base
    // address of rotated LCD storage. Portrait column layouts use the
    // signed strides from RawFrameBufferInfo instead.
    let supports_gxinfo = !columns || ctx.kernel.framebuffer.width > ctx.kernel.framebuffer.height;
    if escape == QUERYESCSUPPORT {
        let input_size = ctx.arg_u32(2)?;
        let input = ctx.arg_u32(3)?;
        if input_size != 4 || input == 0 {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let supported = match ctx.cpu.read_u32_le(input) {
            Ok(GETGXINFO) => supports_gxinfo,
            Ok(GETRAWFRAMEBUFFER) => true,
            _ => false,
        };
        return Ok(DispatchOutcome::ReturnedR0(u32::from(supported)));
    }
    let out_count = ctx.arg_u32(4)?;
    let out_data = ctx.arg_u32(5)?;
    let required_size = match escape {
        GETRAWFRAMEBUFFER => 24,
        GETGXINFO if supports_gxinfo => 0x84,
        _ => return Ok(DispatchOutcome::ReturnedR0(0)),
    };
    if out_data == 0 || out_count < required_size {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    crate::gx::ensure_fb_mapped(ctx)?;
    log::debug!(
        "ExtEscape escape=0x{escape:08x} out_count={out_count} out_data=0x{out_data:08x} fb_mapped={}",
        ctx.kernel.fb_mapped
    );
    match escape {
        GETRAWFRAMEBUFFER if out_count >= 24 => {
            let mut raw = [0u8; 24];
            raw[0..2].copy_from_slice(&1u16.to_le_bytes());
            raw[2..4].copy_from_slice(&(ctx.kernel.framebuffer.bpp as u16).to_le_bytes());
            raw[4..8].copy_from_slice(&pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE.to_le_bytes());
            raw[8..12].copy_from_slice(&(ctx.kernel.framebuffer.bpp / 8).to_le_bytes());
            raw[12..16].copy_from_slice(
                &ctx.kernel
                    .guest_fb_pitch
                    .max(ctx.kernel.framebuffer.stride_bytes())
                    .to_le_bytes(),
            );
            if columns {
                let origin = SYNTHETIC_FRAMEBUFFER_BASE
                    + ctx.kernel.framebuffer.height.saturating_sub(1) * 2;
                raw[4..8].copy_from_slice(&origin.to_le_bytes());
                raw[8..12].copy_from_slice(&(ctx.kernel.framebuffer.height * 2).to_le_bytes());
                raw[12..16].copy_from_slice(&(-2i32).to_le_bytes());
            }
            raw[16..20].copy_from_slice(&ctx.kernel.framebuffer.width.to_le_bytes());
            raw[20..24].copy_from_slice(&ctx.kernel.framebuffer.height.to_le_bytes());
            ctx.cpu.write_mem(out_data, &raw)?;
            Ok(DispatchOutcome::ReturnedR0(24))
        }
        GETGXINFO if out_count >= 0x84 => {
            let mut info = [0u8; 0x84];
            info[0..4].copy_from_slice(&100u32.to_le_bytes());
            info[4..8].copy_from_slice(&pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE.to_le_bytes());
            info[8..12].copy_from_slice(
                &ctx.kernel
                    .guest_fb_pitch
                    .max(ctx.kernel.framebuffer.stride_bytes())
                    .to_le_bytes(),
            );
            info[12..16].copy_from_slice(&ctx.kernel.framebuffer.width.to_le_bytes());
            info[16..20].copy_from_slice(&ctx.kernel.framebuffer.height.to_le_bytes());
            info[20..24].copy_from_slice(&ctx.kernel.framebuffer.bpp.to_le_bytes());
            info[24..28].copy_from_slice(&KF_DIRECT565.to_le_bytes());
            ctx.cpu.write_mem(out_data, &info)?;
            Ok(DispatchOutcome::ReturnedR0(0x84))
        }
        _ => Ok(DispatchOutcome::ReturnedR0(0)),
    }
}

pub(super) const PRIMARY_DISPLAY_NAME: &str = "DISPLAY1";

// ---------- GDI helpers --------------------------------------------

/// `BOOL SetDIBitsToDevice(HDC hdc, int xDest, int yDest, DWORD w,
///                          DWORD h, int xSrc, int ySrc,
///                          UINT StartScan, UINT cLines,
///                          const VOID *lpvBits,
///                          const BITMAPINFO *lpbmi,
///                          UINT ColorUse)`.
///
/// WINMINECE and a number of other Pocket PC titles use this as a
/// one-shot "blit a DIB straight to the screen" path. We decode the
/// DIB header, then walk the pixel data and `put_pixel` it into
/// the destination DC's surface.
#[allow(clippy::too_many_arguments)]
pub(super) fn set_di_bits_to_device(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let x_dst = ctx.arg_u32(1)? as i32;
    let y_dst = ctx.arg_u32(2)? as i32;
    let w = ctx.arg_u32(3)?;
    let h = ctx.arg_u32(4)?;
    let x_src = ctx.arg_u32(5)? as i32;
    let y_src = ctx.arg_u32(6)? as i32;
    let start = ctx.arg_u32(7)?;
    let count = ctx.arg_u32(8)?;
    let p_bits = ctx.arg_u32(9)?;
    let p_bmi = ctx.arg_u32(10)?;
    let _color_use = ctx.arg_u32(11)?;
    if count == 0 || w == 0 || h == 0 || p_bits == 0 || p_bmi == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // lpvBits begins at StartScan, not at the start of the entire image.
    // Intersect in storage order, then convert both offsets to top-down rows.
    let Some(height_addr) = p_bmi.checked_add(8) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let height = ctx.cpu.read_u32_le(height_addr)? as i32;
    let rows = count.min(height.unsigned_abs().saturating_sub(start));
    let band_end = i64::from(start) + i64::from(rows);
    let source_end = i64::from(y_src) + i64::from(h);
    let first = i64::from(start).max(i64::from(y_src));
    let end = band_end.min(source_end);
    if end <= first {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let lines = (end - first) as u32;
    let (src_skip, dst_skip) = if height > 0 {
        (band_end - end, source_end - end)
    } else {
        (first - i64::from(start), first - i64::from(y_src))
    };
    let (Ok(src_y), Ok(dst_y)) = (
        i32::try_from(src_skip),
        i32::try_from(i64::from(y_dst) + dst_skip),
    ) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if let Some(outcome) = before_copy(
        ctx,
        hdc,
        [x_dst, dst_y, w as i32, lines as i32],
        CopySource::Dib,
        rop3::SRCCOPY,
    )? {
        return Ok(outcome);
    }
    let copied = blit_dib(
        ctx, hdc, x_dst, dst_y, w, lines, x_src, src_y, rows, p_bits, p_bmi,
    )?;
    Ok(DispatchOutcome::ReturnedR0(copied))
}

/// `int StretchDIBits(HDC, int xDest, int yDest, int wDest, int hDest,
///                     int xSrc, int ySrc, int wSrc, int hSrc,
///                     CONST VOID *lpBits, CONST BITMAPINFO *lpbmi,
///                     UINT iUsage, DWORD rop)`.
///
/// We don't implement true stretching; if the rectangles are the
/// same size we delegate to the SetDIBitsToDevice path, otherwise
/// we fall back to a per-pixel nearest-neighbour upscale.
#[allow(clippy::too_many_arguments)]
pub(super) fn stretch_di_bits(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let x_dst = ctx.arg_u32(1)? as i32;
    let y_dst = ctx.arg_u32(2)? as i32;
    let w_dst = ctx.arg_u32(3)? as i32;
    let h_dst = ctx.arg_u32(4)? as i32;
    let x_src = ctx.arg_u32(5)? as i32;
    let y_src = ctx.arg_u32(6)? as i32;
    let w_src = ctx.arg_u32(7)? as i32;
    let h_src = ctx.arg_u32(8)? as i32;
    let p_bits = ctx.arg_u32(9)?;
    let p_bmi = ctx.arg_u32(10)?;
    let _usage = ctx.arg_u32(11)?;
    let rop = ctx.arg_u32(12)?;
    if p_bits != 0 && p_bmi != 0 && w_src > 0 && h_src > 0 {
        if let Some(outcome) =
            before_copy(ctx, hdc, [x_dst, y_dst, w_dst, h_dst], CopySource::Dib, rop)?
        {
            return Ok(outcome);
        }
    }
    if w_src <= 0 || h_src <= 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if w_dst == w_src && h_dst == h_src {
        blit_dib(
            ctx,
            hdc,
            x_dst,
            y_dst,
            w_src as u32,
            h_src as u32,
            x_src,
            y_src,
            u32::MAX,
            p_bits,
            p_bmi,
        )?;
    } else {
        // Render src into a host-side buffer, then sample-stretch
        // into dst surface.
        let pixels = decode_dib(ctx, p_bmi, p_bits, u32::MAX)?;
        if let Some((src_pix, sw, sh)) = pixels {
            if let Some(mut dst) = surface_for_dc(ctx.kernel, hdc) {
                let x_src = x_src.max(0) as u32;
                let y_src = y_src.max(0) as u32;
                let w_dst = w_dst.max(0) as u32;
                let h_dst = h_dst.max(0) as u32;
                let w_src_eff = (w_src.max(0) as u32).min(sw.saturating_sub(x_src));
                let h_src_eff = (h_src.max(0) as u32).min(sh.saturating_sub(y_src));
                if w_dst > 0 && h_dst > 0 && w_src_eff > 0 && h_src_eff > 0 {
                    for dy in 0..h_dst {
                        let sy = y_src + (dy * h_src_eff) / h_dst;
                        for dx in 0..w_dst {
                            let sx = x_src + (dx * w_src_eff) / w_dst;
                            let off = (sy * sw + sx) as usize * 2;
                            if off + 1 < src_pix.len() {
                                let px = u16::from_le_bytes([src_pix[off], src_pix[off + 1]]);
                                dst.put_pixel(x_dst + dx as i32, y_dst + dy as i32, px);
                            }
                        }
                    }
                    dst.mark_dirty();
                }
            }
            present_window_blit(ctx, hdc);
        }
    }
    Ok(DispatchOutcome::ReturnedR0(h_dst.max(0) as u32))
}

/// Internal helper used by `SetDIBitsToDevice` and the no-stretch
/// path of `StretchDIBits`.
#[allow(clippy::too_many_arguments)]
fn blit_dib(
    ctx: &mut CallCtx<'_>,
    hdc: u32,
    x_dst: i32,
    y_dst: i32,
    w: u32,
    lines: u32,
    x_src: i32,
    y_src: i32,
    buffer_rows: u32,
    p_bits: u32,
    p_bmi: u32,
) -> Result<u32, KernelError> {
    let pixels = match decode_dib(ctx, p_bmi, p_bits, buffer_rows)? {
        Some(t) => t,
        None => return Ok(0),
    };
    let (src_pix, sw, sh) = pixels;
    if let Some(mut dst) = surface_for_dc(ctx.kernel, hdc) {
        // An in-bounds SRCCOPY can publish coverage once for the whole
        // rectangle. Keep legacy source clamping for partial DIBs.
        let (dw, dh) = dst.dimensions();
        if w > 0
            && lines > 0
            && x_src >= 0
            && y_src >= 0
            && x_dst >= 0
            && y_dst >= 0
            && w <= sw
                .saturating_sub(x_src as u32)
                .min(dw.saturating_sub(x_dst as u32))
            && lines
                <= sh
                    .saturating_sub(y_src as u32)
                    .min(dh.saturating_sub(y_dst as u32))
            && dw <= i32::MAX as u32
            && dh <= i32::MAX as u32
        {
            dst.blit_from_bytes(
                x_dst,
                y_dst,
                x_src,
                y_src,
                w as i32,
                lines as i32,
                &src_pix,
                sw,
                sh,
            );
        } else {
            // Bound the legacy clamping path by the visible destination.
            let (left, top) = (
                x_dst.saturating_neg().max(0) as u32,
                y_dst.saturating_neg().max(0) as u32,
            );
            let right = i64::from(w).min(i64::from(dw) - i64::from(x_dst));
            let bottom = i64::from(lines).min(i64::from(dh) - i64::from(y_dst));
            for row in i64::from(top)..bottom {
                let sy = (i64::from(y_src) + row).max(0);
                if sy >= i64::from(sh) {
                    break;
                }
                for col in i64::from(left)..right {
                    let sx = (i64::from(x_src) + col).max(0);
                    if sx >= i64::from(sw) {
                        break;
                    }
                    let off = (sy as usize * sw as usize + sx as usize) * 2;
                    let px = u16::from_le_bytes([src_pix[off], src_pix[off + 1]]);
                    dst.put_pixel(
                        (i64::from(x_dst) + col) as i32,
                        (i64::from(y_dst) + row) as i32,
                        px,
                    );
                }
            }
            dst.mark_dirty();
        }
    } else {
        return Ok(0);
    }
    present_window_blit(ctx, hdc);
    Ok(lines)
}

/// Decode a guest BITMAPINFO + pixel buffer into a host-side
/// `(Vec<u8>, width, height)` of RGB565. Returns `None` for
/// malformed or unsupported headers.
fn decode_dib(
    ctx: &mut CallCtx<'_>,
    p_bmi: u32,
    p_bits: u32,
    buffer_rows: u32,
) -> Result<Option<(Vec<u8>, u32, u32)>, KernelError> {
    if p_bmi == 0 || p_bits == 0 {
        return Ok(None);
    }
    let hdr = ctx.cpu.read_mem(p_bmi, 40)?;
    let bi_size = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    if bi_size < 40 {
        return Ok(None);
    }
    let bi_width = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let bi_height = i32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
    let bi_bpp = u16::from_le_bytes([hdr[14], hdr[15]]);
    let bi_compression = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
    let bi_colors_used = u32::from_le_bytes([hdr[32], hdr[33], hdr[34], hdr[35]]);
    if bi_width <= 0 || bi_height == 0 || bi_height == i32::MIN || bi_compression > 3 {
        return Ok(None);
    }
    let Some(extra) = p_bmi.checked_add(bi_size) else {
        return Ok(None);
    };
    // 16 bpp under BI_RGB is RGB555; only BI_BITFIELDS with a 0x07E0
    // green mask means our native RGB565. See `create_dib_section`.
    let rgb555 = bi_bpp == 16
        && if bi_compression == 3 {
            let masks = ctx.cpu.read_mem(extra, 12).unwrap_or_default();
            if masks.len() == 12 {
                let green = u32::from_le_bytes([masks[4], masks[5], masks[6], masks[7]]);
                // 0x07E0 is the 6-bit green of RGB565; 0x03E0 is the
                // 5-bit green of RGB555. Anything else we treat as
                // 565, our native layout.
                green == 0x0000_03E0
            } else {
                false
            }
        } else {
            true
        };
    let width = bi_width as u32;
    let bottom_up = bi_height > 0;
    let height = bi_height.unsigned_abs().min(buffer_rows);
    if !matches!(bi_bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return Ok(None);
    }
    let row_bytes = (u64::from(width) * u64::from(bi_bpp)).div_ceil(8);
    let row_stride = (row_bytes + 3) & !3;
    let Some(byte_count) = row_stride
        .checked_mul(u64::from(height))
        .and_then(|n| u32::try_from(n).ok())
    else {
        return Ok(None);
    };
    let Some(decoded_bytes) = width.checked_mul(height).and_then(|n| n.checked_mul(2)) else {
        return Ok(None);
    };
    if p_bits.checked_add(byte_count).is_none() {
        return Ok(None);
    }
    let palette_entries = match bi_bpp {
        1 | 4 | 8 => {
            if bi_colors_used == 0 {
                1u32 << bi_bpp
            } else {
                bi_colors_used
            }
        }
        _ => 0,
    };
    if palette_entries > 256 {
        return Ok(None);
    }
    let mut palette_565 = Vec::with_capacity(palette_entries as usize);
    if palette_entries > 0 {
        let pal_bytes = ctx
            .cpu
            .read_mem(extra, palette_entries * 4)
            .unwrap_or_default();
        for i in 0..palette_entries as usize {
            let p = i * 4;
            if p + 3 < pal_bytes.len() {
                palette_565.push(pocket_kernel::framebuffer::pack_rgb565(
                    pal_bytes[p + 2],
                    pal_bytes[p + 1],
                    pal_bytes[p],
                ));
            } else {
                palette_565.push(0);
            }
        }
    }
    let raw = ctx.cpu.read_mem(p_bits, byte_count)?;
    if bi_bpp == 16 && !rgb555 && row_stride == row_bytes && !bottom_up {
        return Ok(Some((raw, width, height)));
    }
    let mut out = vec![0u8; decoded_bytes as usize];
    for src_y in 0..height {
        let dst_y = if bottom_up { height - 1 - src_y } else { src_y };
        let row_off = src_y as usize * row_stride as usize;
        let dst_row = (dst_y * width * 2) as usize;
        for x in 0..width {
            let rgb = match bi_bpp {
                8 => {
                    let idx = raw[row_off + x as usize] as usize;
                    *palette_565.get(idx).unwrap_or(&0)
                }
                4 => {
                    let b = raw[row_off + (x as usize) / 2];
                    let nib = if x & 1 == 0 { b >> 4 } else { b & 0x0F };
                    *palette_565.get(nib as usize).unwrap_or(&0)
                }
                1 => {
                    let b = raw[row_off + (x as usize) / 8];
                    let bit = 7 - (x & 7);
                    let v = ((b >> bit) & 1) as usize;
                    *palette_565.get(v).unwrap_or(&0)
                }
                16 => {
                    let p = u16::from_le_bytes([
                        raw[row_off + x as usize * 2],
                        raw[row_off + x as usize * 2 + 1],
                    ]);
                    if rgb555 {
                        pocket_kernel::gdi::rgb555_to_rgb565(p)
                    } else {
                        p
                    }
                }
                24 => pocket_kernel::framebuffer::pack_rgb565(
                    raw[row_off + x as usize * 3 + 2],
                    raw[row_off + x as usize * 3 + 1],
                    raw[row_off + x as usize * 3],
                ),
                32 => pocket_kernel::framebuffer::pack_rgb565(
                    raw[row_off + x as usize * 4 + 2],
                    raw[row_off + x as usize * 4 + 1],
                    raw[row_off + x as usize * 4],
                ),
                _ => 0,
            };
            let off = dst_row + (x as usize) * 2;
            out[off] = rgb as u8;
            out[off + 1] = (rgb >> 8) as u8;
        }
    }
    Ok(Some((out, width, height)))
}

/// `COLORREF GetPixel(HDC, int x, int y)`. Reads the destination
/// surface at `(x, y)` and converts the RGB565 pixel back to a
/// COLORREF (`0x00BBGGRR`). Returns `CLR_INVALID` (`0xFFFFFFFF`)
/// for out-of-range reads.
pub(super) fn get_pixel(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let x = ctx.arg_u32(1)? as i32;
    let y = ctx.arg_u32(2)? as i32;
    if let Some(surf) = surface_for_dc(ctx.kernel, hdc) {
        let (sw, sh) = surf.dimensions();
        if x < 0 || y < 0 || (x as u32) >= sw || (y as u32) >= sh {
            return Ok(DispatchOutcome::ReturnedR0(0xFFFF_FFFF));
        }
        let off = (y as u32 * sw + x as u32) as usize * 2;
        let pix = surf.pixels();
        if off + 1 >= pix.len() {
            return Ok(DispatchOutcome::ReturnedR0(0xFFFF_FFFF));
        }
        let p = u16::from_le_bytes([pix[off], pix[off + 1]]);
        let r = (((p >> 11) & 0x1f) as u32 * 255 / 31) & 0xff;
        let g = (((p >> 5) & 0x3f) as u32 * 255 / 63) & 0xff;
        let b = ((p & 0x1f) as u32 * 255 / 31) & 0xff;
        Ok(DispatchOutcome::ReturnedR0(b << 16 | g << 8 | r))
    } else {
        Ok(DispatchOutcome::ReturnedR0(0xFFFF_FFFF))
    }
}

/// `COLORREF SetPixel(HDC, int x, int y, COLORREF cr)`. Writes the
/// pixel and returns the previous COLORREF (or the new one if the
/// surface was empty).
pub(super) fn set_pixel(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let x = ctx.arg_u32(1)? as i32;
    let y = ctx.arg_u32(2)? as i32;
    let cr = ctx.arg_u32(3)?;
    if let Some(mut surf) = surface_for_dc(ctx.kernel, hdc) {
        surf.put_pixel(x, y, colorref_to_rgb565(cr));
        surf.mark_dirty();
    }
    Ok(DispatchOutcome::ReturnedR0(cr))
}

/// WinCE TransparentImage accepts either a source DC or an unselected bitmap.
/// Its eleven arguments include a COLORREF key, not an extra flags word.
pub(super) fn transparent_image(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let dx = ctx.arg_u32(1)? as i32 as i64;
    let dy = ctx.arg_u32(2)? as i32 as i64;
    let dw = (ctx.arg_u32(3)? as i32).unsigned_abs() as i64;
    let dh = (ctx.arg_u32(4)? as i32).unsigned_abs() as i64;
    let src = ctx.arg_u32(5)?;
    let sx = ctx.arg_u32(6)? as i32 as i64;
    let sy = ctx.arg_u32(7)? as i32 as i64;
    let sw = (ctx.arg_u32(8)? as i32).unsigned_abs() as i64;
    let sh = (ctx.arg_u32(9)? as i32).unsigned_abs() as i64;
    let key = colorref_to_rgb565(ctx.arg_u32(10)?);
    if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let temporary = if ctx.kernel.gdi.bitmap(src).is_some() {
        let dc = ctx.kernel.gdi.create_memory_dc();
        ctx.kernel.gdi.select_into(dc, src);
        Some(dc)
    } else {
        None
    };
    let mut pixels = std::mem::take(&mut ctx.kernel.bit_blt_src_scratch);
    let mut decode = std::mem::take(&mut ctx.kernel.dib_decode_scratch);
    let (width, height, valid) =
        read_blit_source(ctx, temporary.unwrap_or(src), &mut pixels, &mut decode);
    if let Some(dc) = temporary {
        ctx.kernel.gdi.delete(dc);
        reclaim_deleted_bitmaps(ctx);
    }
    let mut success = false;
    if valid {
        // Transparent pixels must preserve guest writes to a DIB destination.
        sync_dib_from_guest(ctx, dst)?;
        if let Some(mut surface) = surface_for_dc(ctx.kernel, dst) {
            let (w, h) = surface.dimensions();
            for y in dy.max(0)..(dy + dh).min(h as i64) {
                let source_y = sy + (y - dy) * sh / dh;
                if source_y < 0 || source_y >= height as i64 {
                    continue;
                }
                for x in dx.max(0)..(dx + dw).min(w as i64) {
                    let source_x = sx + (x - dx) * sw / dw;
                    if source_x < 0 || source_x >= width as i64 {
                        continue;
                    }
                    let offset = (source_y as usize * width as usize + source_x as usize) * 2;
                    let color = u16::from_le_bytes([pixels[offset], pixels[offset + 1]]);
                    if color != key {
                        surface.put_pixel(x as i32, y as i32, color);
                    }
                }
            }
            surface.mark_dirty();
            success = true;
        }
        sync_dst_dib_to_guest(ctx, dst)?;
    }
    ctx.kernel.bit_blt_src_scratch = pixels;
    ctx.kernel.dib_decode_scratch = decode;
    Ok(DispatchOutcome::ReturnedR0(u32::from(success)))
}

pub(super) fn set_viewport_org_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let x = ctx.arg_u32(1)?;
    let y = ctx.arg_u32(2)?;
    let previous = ctx.arg_u32(3)?;
    if ctx.kernel.gdi.dc(dc).is_none() {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // Classic CE's HTML renderer resets the viewport before using a memory
    // DC. Only the identity mapping is currently supported by the rasterizer.
    if x != 0 || y != 0 {
        set_thread_error(ctx, ERROR_NOT_SUPPORTED);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if previous != 0 {
        if !crate::guest_memory::access(ctx, previous, 8, Prot::WRITE)? {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        ctx.cpu.write_mem(previous, &[0; 8])?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn select_clip_rgn(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let region = ctx.arg_u32(1)?;
    if ctx.kernel.gdi.dc(dc).is_none() {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let rects = if region == 0 {
        None
    } else {
        let Some(rects) = ctx.kernel.gdi.regions.get(&region).cloned() else {
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        Some(
            rects
                .into_iter()
                .filter(|r| r[0] < r[2] && r[1] < r[3])
                .collect::<Vec<_>>(),
        )
    };
    let complexity = rects.as_deref().map_or(2, clipping::region_kind);
    ctx.kernel.gdi.dc_mut(dc).unwrap().clip_rects = rects;
    Ok(DispatchOutcome::ReturnedR0(complexity))
}
