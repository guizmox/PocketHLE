//! GDI objects, DC state, brushes, palettes and bitmap ownership.

use super::*;

pub(super) fn create_compatible_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.kernel.gdi.create_memory_dc();
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn create_compatible_bitmap(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let _hdc = ctx.arg_u32(0)?;
    let w = ctx.arg_u32(1)?;
    let h = ctx.arg_u32(2)?;
    let handle = ctx.kernel.gdi.create_compatible_bitmap(w, h);
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn create_solid_brush(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let color = ctx.arg_u32(0)?;
    let h = ctx.kernel.gdi.create_solid_brush(color);
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(crate) fn register_gdi_pen(
    kernel: &mut KernelState,
    style: u32,
    width: u32,
    color: u32,
) -> u32 {
    if style & 0xf == 5 {
        STOCK_NULL_PEN
    } else {
        kernel.gdi.create_pen(color, width)
    }
}

pub(super) fn create_pen(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let style = ctx.arg_u32(0)?;
    let width = ctx.arg_u32(1)?;
    let color = ctx.arg_u32(2)?;
    let h = register_gdi_pen(ctx.kernel, style, width, color);
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn create_pen_indirect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let bytes = ctx.cpu.read_mem(ptr, 16)?;
    let field = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    if std::env::var_os("POCKETHLE_GDI_TRACE").is_some() {
        log::info!(
            "GDI LOGPEN: style={} width={} color=0x{:06x}",
            field(0),
            field(4),
            field(12)
        );
    }
    let handle = register_gdi_pen(ctx.kernel, field(0), field(4).max(1), field(12));
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn get_clip_box(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let Some((w, h)) = frame_drawing::dimensions(ctx.kernel, dc) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let mut bounds = [0, 0, w as i32, h as i32];
    let mut complexity = if w == 0 || h == 0 { 1 } else { 2 };
    if let Some(rects) = &ctx.kernel.gdi.dc(dc).unwrap().clip_rects {
        let clipped: Vec<_> = rects
            .iter()
            .map(|r| {
                [
                    r[0].max(0),
                    r[1].max(0),
                    r[2].min(w as i32),
                    r[3].min(h as i32),
                ]
            })
            .filter(|r| r[0] < r[2] && r[1] < r[3])
            .collect();
        bounds = clipped
            .iter()
            .fold([i32::MAX, i32::MAX, i32::MIN, i32::MIN], |b, r| {
                [
                    b[0].min(r[0]),
                    b[1].min(r[1]),
                    b[2].max(r[2]),
                    b[3].max(r[3]),
                ]
            });
        complexity = clipping::region_kind(&clipped);
        if complexity == 1 {
            bounds = [0; 4];
        }
    }
    ctx.cpu.write_mem(
        out,
        &bounds
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    Ok(DispatchOutcome::ReturnedR0(complexity))
}

pub(crate) fn register_gdi_font(kernel: &mut KernelState, raw: [u8; 92]) -> u32 {
    kernel
        .gdi
        .create_logfont(pocket_kernel::gdi::Font::from_logfont(raw))
}

pub(super) fn create_font_indirect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let raw = ctx.cpu.read_mem(pointer, 92)?;
    let h = register_gdi_font(ctx.kernel, raw.try_into().unwrap());
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn selected_text_font(
    kernel: &KernelState,
    dc: u32,
) -> Option<pocket_kernel::gdi::Font> {
    kernel
        .gdi
        .dc(dc)
        .and_then(|d| pocket_kernel::text::selected(&kernel.gdi, d.selected_font))
}

pub(super) fn get_stock_object(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Map stock indices to our pre-registered handles.
    let idx = ctx.arg_u32(0)?;
    let h = match idx {
        0 => STOCK_WHITE_BRUSH,  // WHITE_BRUSH
        1 => STOCK_LTGRAY_BRUSH, // LTGRAY_BRUSH
        2 => STOCK_GRAY_BRUSH,   // GRAY_BRUSH
        3 => STOCK_DKGRAY_BRUSH, // DKGRAY_BRUSH
        4 => STOCK_BLACK_BRUSH,  // BLACK_BRUSH
        5 => STOCK_NULL_BRUSH,   // NULL_BRUSH / HOLLOW_BRUSH
        6 => STOCK_WHITE_PEN,    // WHITE_PEN
        7 => STOCK_BLACK_PEN,    // BLACK_PEN
        8 => STOCK_NULL_PEN,     // NULL_PEN
        15 => pocket_kernel::gdi::STOCK_DEFAULT_PALETTE,
        13 | 17 => STOCK_SYSTEM_FONT, // SYSTEM_FONT / DEFAULT_GUI_FONT
        _ => STOCK_WHITE_BRUSH,
    };
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn select_object(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let obj = ctx.arg_u32(1)?;
    // A window DC borrows its backing bitmap; SelectObject cannot replace it.
    if ctx.kernel.gdi.bitmap(obj).is_some()
        && ctx.kernel.owned_window_dcs().any(|d| {
            d == dc
                || ctx
                    .kernel
                    .gdi
                    .dc(d)
                    .is_some_and(|d| d.selected_bitmap == Some(obj))
        })
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let prev = ctx.kernel.gdi.select_into(dc, obj);
    reclaim_deleted_bitmaps(ctx);
    Ok(DispatchOutcome::ReturnedR0(prev))
}

pub(crate) fn reclaim_deleted_bitmaps(ctx: &mut CallCtx<'_>) {
    for bits in ctx.kernel.gdi.collect_deleted_bitmap_bits() {
        ctx.kernel.heap.free(bits);
    }
}

pub(super) fn get_current_object(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const OBJ_PEN: u32 = 1;
    const OBJ_BRUSH: u32 = 2;
    const OBJ_FONT: u32 = 6;
    const OBJ_BITMAP: u32 = 7;
    let hdc = ctx.arg_u32(0)?;
    let object_type = ctx.arg_u32(1)?;
    let handle = ctx.kernel.gdi.dc(hdc).map_or(0, |dc| match object_type {
        OBJ_PEN => dc.selected_pen,
        OBJ_BRUSH => dc.selected_brush,
        OBJ_FONT => dc.selected_font,
        5 => dc.selected_palette,
        OBJ_BITMAP if matches!(dc.surface, pocket_kernel::gdi::DcSurface::Memory) => {
            dc.selected_bitmap.unwrap_or(STOCK_DEFAULT_BITMAP)
        }
        _ => 0,
    });
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(crate) fn delete_object(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    delete_gdi_object(ctx, h)
}

pub(crate) fn delete_gdi_object(
    ctx: &mut CallCtx<'_>,
    h: u32,
) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.gdi.dc(h).is_some() {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if ctx.kernel.paint_regions.values().any(|&region| region == h) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // A DirectDraw DC borrows its bitmap and surface pixels until ReleaseDC.
    if ctx
        .kernel
        .framebuffer
        .directdraw
        .surface_dcs
        .values()
        .any(|&(_, bitmap)| bitmap == h)
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if ctx.kernel.owned_window_dcs().any(|d| {
        ctx.kernel
            .gdi
            .dc(d)
            .is_some_and(|dc| dc.selected_bitmap == Some(h))
    }) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let dib_bits = ctx.kernel.gdi.bitmap(h).and_then(|b| b.dib_bits_va);
    let deleted = ctx.kernel.gdi.defer_bitmap_delete(h) || ctx.kernel.gdi.delete(h);
    if deleted && ctx.kernel.gdi.bitmap(h).is_none() {
        if let Some(bits) = dib_bits {
            ctx.kernel.heap.free(bits);
        }
    }
    reclaim_deleted_bitmaps(ctx);
    Ok(DispatchOutcome::ReturnedR0(u32::from(deleted)))
}

pub(super) fn delete_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    if ctx.kernel.gdi.dc(h).is_none() {
        set_thread_error(ctx, 6);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if ctx.kernel.owned_window_dcs().any(|d| d == h)
        || ctx
            .kernel
            .framebuffer
            .directdraw
            .surface_dcs
            .values()
            .any(|&(dc, _)| dc == h)
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let deleted = ctx.kernel.gdi.delete(h);
    reclaim_deleted_bitmaps(ctx);
    Ok(DispatchOutcome::ReturnedR0(u32::from(deleted)))
}

pub(super) fn get_bk_mode(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let mode = ctx
        .kernel
        .gdi
        .dc(dc)
        .map_or(0, |dc| if dc.bk_transparent { 1 } else { 2 });
    Ok(DispatchOutcome::ReturnedR0(mode))
}

pub(super) fn set_bk_mode(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let mode = ctx.arg_u32(1)?;
    if !matches!(mode, 1 | 2) {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(d) = ctx.kernel.gdi.dc_mut(dc) else {
        set_thread_error(ctx, 6);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let previous = if d.bk_transparent { 1 } else { 2 };
    d.bk_transparent = mode == 1;
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn set_bk_color(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let color = ctx.arg_u32(1)?;
    let previous = ctx
        .kernel
        .gdi
        .dc_mut(dc)
        .map_or(u32::MAX, |d| std::mem::replace(&mut d.bk_color, color));
    Ok(DispatchOutcome::ReturnedR0(previous))
}

/// COLORREF GetBkColor(HDC hdc) — return the background color stored
/// for this device context. An invalid HDC returns CLR_INVALID.
pub(super) fn get_bk_color(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hdc = ctx.arg_u32(0)?;
    let color = ctx
        .kernel
        .gdi
        .dc(hdc)
        .map(|dc| dc.bk_color)
        .unwrap_or(u32::MAX);
    Ok(DispatchOutcome::ReturnedR0(color))
}

pub(super) fn set_text_color(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let color = ctx.arg_u32(1)?;
    let previous = ctx
        .kernel
        .gdi
        .dc_mut(dc)
        .map(|dc| {
            let previous = dc.text_color;
            dc.text_color = color;
            previous
        })
        .unwrap_or(u32::MAX);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

pub(super) fn get_text_color(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let color = ctx
        .kernel
        .gdi
        .dc(dc)
        .map(|dc| dc.text_color)
        .unwrap_or(u32::MAX);
    Ok(DispatchOutcome::ReturnedR0(color))
}

pub(super) fn set_text_align(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let mode = ctx.arg_u32(1)?;
    let previous = ctx
        .kernel
        .gdi
        .dc_mut(dc)
        .map(|d| {
            let previous = d.text_align;
            d.text_align = mode;
            previous
        })
        .unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(previous))
}

/// CE uses 32-bit handles and pointers, even on a 64-bit host.
pub(super) fn get_object_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::gdi::GdiObject;
    let h = ctx.arg_u32(0)?;
    let cb = ctx.arg_u32(1)?;
    let p = ctx.arg_u32(2)?;
    let output = |ctx: &mut CallCtx<'_>, bytes: &[u8]| -> Result<DispatchOutcome, KernelError> {
        let length = bytes.len() as u32;
        if p != 0 {
            if (cb as i32) < length as i32
                || !crate::guest_memory::access(ctx, p, length, pocket_cpu::Prot::WRITE)?
            {
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
            ctx.cpu.write_mem(p, bytes)?;
        }
        Ok(DispatchOutcome::ReturnedR0(length))
    };
    if let Some(entries) = ctx.kernel.gdi.palette(h) {
        let count = entries.len() as u16;
        return output(ctx, &count.to_le_bytes());
    }
    match ctx.kernel.gdi.get(h) {
        Some(GdiObject::Font(font)) => {
            let raw = font.logfont;
            return output(ctx, &raw);
        }
        Some(GdiObject::Brush(brush)) => {
            let mut raw = [0u8; 12]; // LOGBRUSH, hatch unused
            if h == STOCK_NULL_BRUSH {
                raw[0] = 1;
            } else {
                raw[4..8].copy_from_slice(&brush.color.to_le_bytes());
            }
            return output(ctx, &raw);
        }
        Some(GdiObject::Pen(pen)) => {
            let mut raw = [0u8; 16]; // LOGPEN, width.y unused
            if h == STOCK_NULL_PEN {
                raw[0] = 5;
            } else {
                raw[4..8].copy_from_slice(&pen.width.to_le_bytes());
                raw[12..].copy_from_slice(&pen.color.to_le_bytes());
            }
            return output(ctx, &raw);
        }
        _ => {}
    }
    let (w, ht, bpp, bits_va) = match ctx.kernel.gdi.bitmap(h) {
        Some(b) => (b.width, b.height, b.bpp, b.dib_bits_va.unwrap_or(0)),
        None => return Ok(DispatchOutcome::ReturnedR0(0)),
    };
    // Bejeweled writes directly through `BITMAP.bmBits`, so DIB sections must expose the guest buffer.
    let bpp = if bpp == 0 { 16 } else { bpp };
    let stride = (w * u32::from(bpp)).div_ceil(32) * 4;
    let mut buf = [0u8; 24];
    buf[0..4].copy_from_slice(&0u32.to_le_bytes());
    buf[4..8].copy_from_slice(&w.to_le_bytes());
    buf[8..12].copy_from_slice(&ht.to_le_bytes());
    buf[12..16].copy_from_slice(&stride.to_le_bytes());
    buf[16..18].copy_from_slice(&1u16.to_le_bytes());
    buf[18..20].copy_from_slice(&bpp.to_le_bytes());
    buf[20..24].copy_from_slice(&bits_va.to_le_bytes());
    output(ctx, &buf)
}

// ---------- additional GDI handlers ----------

/// `HBITMAP CreateDIBSection(HDC hdc, const BITMAPINFO *pbmi,
///   UINT usage, void **ppvBits, HANDLE hSection, DWORD dwOffset)`
///
/// We allocate guest-visible memory for the pixel buffer, write the
/// pointer back through `ppvBits`, and register a [`Bitmap`] whose
/// pixel storage lives at that VA. Subsequent `BitBlt` reads are
/// served by re-decoding the guest's pixel store on demand.
pub(super) fn create_dib_section(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let _hdc = ctx.arg_u32(0)?;
    let pbmi = ctx.arg_u32(1)?;
    let _usage = ctx.arg_u32(2)?;
    let pp_bits = ctx.arg_u32(3)?;
    if pbmi == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // BITMAPINFOHEADER is 40 bytes.
    let hdr = ctx.cpu.read_mem(pbmi, 40)?;
    let bi_size = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    if bi_size < 40 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bi_width = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let bi_height = i32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
    let bi_bpp = u16::from_le_bytes([hdr[14], hdr[15]]);
    let bi_compression = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
    let bi_colors_used = u32::from_le_bytes([hdr[32], hdr[33], hdr[34], hdr[35]]);
    // Some CE callers report sizeof(header + fixed RGBQUAD[256]) even
    // for true-colour BI_RGB. Only accept that layout for one plane and
    // no colour table. Keep unknown header sizes and formats invalid.
    let packed_rgb = bi_size == 40 + 256 * 4
        && hdr[12..14] == 1u16.to_le_bytes()
        && matches!(bi_bpp, 16 | 24 | 32)
        && bi_compression == 0
        && bi_colors_used == 0;
    // V2/V3 and V4/V5 retain the first 40 bytes and embed their colour
    // masks at offset 40. Treating these headers as malformed silently
    // replaced small sprites and decoded images with screen-sized buffers.
    let malformed = !(packed_rgb || matches!(bi_size, 40 | 52 | 56 | 108 | 124))
        || bi_width <= 0
        || bi_height == 0;
    if malformed {
        log::debug!("CreateDIBSection rejects invalid header at 0x{pbmi:08x}: size={bi_size} width={bi_width} height={bi_height}");
        if pp_bits != 0 {
            ctx.cpu.write_mem(pp_bits, &0u32.to_le_bytes())?;
        }
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    log::debug!(
        "CreateDIBSection info=0x{pbmi:08x} size={bi_size} width={bi_width} height={bi_height} bpp={bi_bpp} compression={bi_compression} colors={bi_colors_used}"
    );
    if bi_width < 0 || bi_height == 0 || (bi_compression != 0 && bi_compression != 3) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let width = bi_width as u32;
    let bottom_up = bi_height > 0;
    let height = bi_height.unsigned_abs();
    let row_bytes = match bi_bpp {
        1 => width.div_ceil(8),
        4 => width.div_ceil(2),
        8 => width,
        16 => width * 2,
        24 => width * 3,
        32 => width * 4,
        _ => return Ok(DispatchOutcome::ReturnedR0(0)),
    };
    let row_stride = (row_bytes + 3) & !3;
    let pixel_size = row_stride.saturating_mul(height);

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
    // Decide the 16-bpp channel layout. Win32 says `biBitCount = 16`
    // with `BI_RGB` is 5-5-5 (top bit unused); 5-6-5 requires
    // `BI_BITFIELDS` plus an explicit mask triple stored immediately
    // after the header. Asphalt 2's Motorola Q9 build asks for
    // `16bpp/BI_RGB` and writes genuine 555 pixels, so reading them
    // as 565 shifted every channel and turned the artwork green.
    let rgb555 = bi_bpp == 16
        && if bi_compression == 3 {
            let masks = ctx.cpu.read_mem(pbmi + 40, 12).unwrap_or_default();
            masks.len() == 12
                && u32::from_le_bytes([masks[4], masks[5], masks[6], masks[7]]) == 0x0000_03E0
        } else {
            true
        };

    let palette_off = bi_size as usize;
    let mut palette_565 = Vec::with_capacity(palette_entries as usize);
    if palette_entries > 0 {
        let pal_bytes = ctx
            .cpu
            .read_mem(pbmi + palette_off as u32, palette_entries * 4)?;
        for i in 0..palette_entries as usize {
            let p = i * 4;
            palette_565.push(pocket_kernel::framebuffer::pack_rgb565(
                pal_bytes[p + 2],
                pal_bytes[p + 1],
                pal_bytes[p],
            ));
        }
    }

    let bits_va = match ctx.kernel.heap.alloc(pixel_size.max(1)) {
        Some(p) => p,
        None => {
            log::warn!("CreateDIBSection: heap exhausted (need {pixel_size} bytes)");
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    // Zero-fill so the buffer is well-defined before the game paints
    // into it.
    let zeros = vec![0u8; pixel_size as usize];
    ctx.cpu.write_mem(bits_va, &zeros)?;
    if pp_bits != 0 {
        ctx.cpu.write_mem(pp_bits, &bits_va.to_le_bytes())?;
    }

    let bm = pocket_kernel::gdi::Bitmap::new_dib(
        width,
        height,
        bi_bpp,
        bits_va,
        row_stride,
        bottom_up,
        palette_565,
        rgb555,
    );
    let handle = ctx.kernel.gdi.register_dib(bm);
    log::debug!(
        "CreateDIBSection({}x{}, {}bpp{}, {}-up) -> 0x{:08x} bits=0x{:08x}",
        width,
        height,
        bi_bpp,
        if rgb555 { " RGB555" } else { "" },
        if bottom_up { "bottom" } else { "top" },
        handle,
        bits_va
    );
    Ok(DispatchOutcome::ReturnedR0(handle))
}

/// Create a DDB from a COPY of the caller's top-down, WORD-aligned bits.
/// SimCity renders its custom menus into RGB565 memory and recreates a DDB
/// for each paint. Ignoring lpBits replaced every completed menu with black.
pub(super) fn create_bitmap(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let w = ctx.arg_u32(0)?;
    let h = ctx.arg_u32(1)?;
    let planes = ctx.arg_u32(2)?;
    let bpp = ctx.arg_u32(3)?;
    let bits = ctx.arg_u32(4)?;
    if planes != 1
        || !matches!(bpp, 1 | 8 | 16 | 24 | 32)
        || w > 16384
        || h > 16384
        || u64::from(w) * u64::from(h) * 2 > 64 * 1024 * 1024
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if w == 0 || h == 0 {
        return Ok(DispatchOutcome::ReturnedR0(
            ctx.kernel.gdi.create_compatible_bitmap(1, 1),
        ));
    }
    let stride = ((w * bpp + 15) / 16) * 2;
    let mut bitmap = pocket_kernel::gdi::Bitmap::new(w, h);
    bitmap.bpp = bpp as u16;
    bitmap.dib_row_stride = stride;
    if bpp == 8 {
        bitmap.ddb_indices = Some(vec![0; (w * h) as usize]);
    }
    if bpp == 1 {
        bitmap.dib_palette = vec![0, 0xffff];
    }
    if bits != 0 {
        let raw = match ctx.cpu.read_mem(bits, stride * h) {
            Ok(raw) => raw,
            Err(_) => {
                set_thread_error(ctx, 998);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        };
        if let Some(indices) = &mut bitmap.ddb_indices {
            for (row, out) in raw
                .chunks_exact(stride as usize)
                .zip(indices.chunks_exact_mut(w as usize))
            {
                out.copy_from_slice(&row[..w as usize]);
            }
        }
        let mut pixels = vec![0; bitmap.pixels.len()];
        decode_dib_window(&bitmap, &raw, 0, 0, w as i32, h as i32, &mut pixels);
        bitmap.pixels = pixels;
    }
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel.gdi.register_dib(bitmap),
    ))
}

/// `LONG SetBitmapBits(HBITMAP hbmp, DWORD cb, const void *bits)`.
///
/// DoubleSkill creates a 240x320 16-bpp DDB, fills it with one complete
/// RGB565 frame, then selects it into a memory DC and blits it to the
/// screen in `WM_PAINT`. Returning zero leaves the source bitmap black,
/// so the game appears to run while every rendered frame is blank.
pub(super) fn set_bitmap_bits(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let bitmap = ctx.arg_u32(0)?;
    let byte_count = ctx.arg_u32(1)?;
    let bits = ctx.arg_u32(2)?;
    if bits == 0 || byte_count == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    let Some(target) = ctx.kernel.gdi.bitmap_mut(bitmap) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if target.bpp == 8 && target.dib_bits_va.is_none() {
        let stride = (target.width + 1) & !1;
        let expected = stride * target.height;
        let count = byte_count.min(expected);
        let data = ctx.cpu.read_mem(bits, count)?;
        let mut indices = target
            .ddb_indices
            .take()
            .unwrap_or_else(|| vec![0; (target.width * target.height) as usize]);
        for (offset, byte) in data.into_iter().enumerate() {
            let x = offset as u32 % stride;
            let y = offset as u32 / stride;
            if x < target.width {
                indices[(y * target.width + x) as usize] = byte;
            }
        }
        target.mark_painted();
        target.ddb_indices = Some(indices);
        return Ok(DispatchOutcome::ReturnedR0(count));
    }
    let expected = target.pixels.len() as u32;
    let count = byte_count.min(expected) as usize;
    let data = ctx.cpu.read_mem(bits, count as u32)?;
    target.pixels[..count].copy_from_slice(&data);
    target.mark_painted();
    Ok(DispatchOutcome::ReturnedR0(count as u32))
}

pub(super) fn get_device_caps(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let _hdc = ctx.arg_u32(0)?;
    let index = ctx.arg_u32(1)?;
    let (screen_w, screen_h) = screen_dims(ctx);
    let v = match index {
        8 => screen_w,                               // HORZRES
        10 => screen_h,                              // VERTRES
        12 => 16,                                    // BITSPIXEL
        14 => 1,                                     // PLANES
        88 | 90 => u32::from(ctx.kernel.user_dpi()), // LOGPIXELSX/Y
        _ => 0,
    };
    Ok(DispatchOutcome::ReturnedR0(v))
}

/// `DWORD GetSysColor(int nIndex)`. We map a small subset to
/// reasonable Pocket PC defaults; everything else falls back to
/// silver.
pub(super) fn get_sys_color(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let idx = ctx.arg_u32(0)? as i32;
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel.gdi.system_color(idx),
    ))
}

const MAX_SYS_COLOR: u32 = 32;

pub(super) fn set_sys_colors(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let count = ctx.arg_u32(0)?;
    let elements = ctx.arg_u32(1)?;
    let values = ctx.arg_u32(2)?;
    let invalid = |ctx: &mut CallCtx<'_>| {
        set_thread_error(ctx, 87); // ERROR_INVALID_PARAMETER
        Ok(DispatchOutcome::ReturnedR0(0))
    };
    if !(1..=MAX_SYS_COLOR).contains(&count) || elements == 0 || values == 0 {
        return invalid(ctx);
    }
    let size = count * 4;
    if elements.checked_add(size - 1).is_none() || values.checked_add(size - 1).is_none() {
        return invalid(ctx);
    }
    let (Ok(indices), Ok(colors)) = (
        ctx.cpu.read_mem(elements, size),
        ctx.cpu.read_mem(values, size),
    ) else {
        return invalid(ctx);
    };
    // Validate the entire request before mutating stock objects or notifying windows.
    let mut changes = Vec::with_capacity(count as usize);
    for (index, color) in indices.chunks_exact(4).zip(colors.chunks_exact(4)) {
        let index = u32::from_le_bytes(index.try_into().unwrap()) & !0x4000_0000;
        if index >= MAX_SYS_COLOR {
            return invalid(ctx);
        }
        changes.push((
            index as i32,
            u32::from_le_bytes(color.try_into().unwrap()) & 0x00ff_ffff,
        ));
    }
    ctx.kernel.gdi.set_system_colors(&changes);
    const WM_SYSCOLORCHANGE: u32 = 0x0015;
    enqueue_window_message(ctx.kernel, 0xffff, WM_SYSCOLORCHANGE, 0, 0);
    invalidate_all_windows(ctx.kernel, true);
    Ok(DispatchOutcome::ReturnedR0(1))
}

#[cfg(test)]
pub(super) fn sys_color(idx: i32) -> u32 {
    pocket_kernel::gdi_frame::system_color(idx)
}

/// Resolve a `WNDCLASS::hbrBackground` to the `COLORREF` the client
/// area should be erased with, or `None` for "the app paints it all".
///
/// The field is allowed to be a real `HBRUSH` or the integer
/// `COLOR_xxx + 1`, and the two are told apart by magnitude — every
/// handle we hand out is a `0xDEAD_xxxx` value, far above the couple
/// dozen system colour indices.
///
/// HelloWorld hardcodes a third form, `0x4000_0006`: the shorthand
/// with bit 30 set as a "this is not a pointer" tag. Its own
/// `RegisterClassW` never calls `GetStockObject`, so the constant is
/// baked in at compile time by whatever SDK header it was built
/// against. Masking the tag off gives `COLOR_WINDOW + 1` — white,
/// which is what the reference screenshot shows.
pub(super) fn class_background_color(ctx: &CallCtx<'_>, hbr: u32) -> Option<u32> {
    match hbr {
        0 => None,
        1..=MAX_SYS_COLOR => Some(ctx.kernel.gdi.system_color(hbr as i32 - 1)),
        _ => {
            if let Some(b) = ctx.kernel.gdi.brush(hbr) {
                return Some(b.color);
            }
            // Not a handle we issued — try the tagged shorthand.
            let untagged = hbr & !0x4000_0000;
            (untagged != hbr && (1..=MAX_SYS_COLOR).contains(&untagged))
                .then(|| ctx.kernel.gdi.system_color(untagged as i32 - 1))
        }
    }
}

/// `HBRUSH GetSysColorBrush(int nIndex)` — return a stable stock
/// handle so subsequent `SelectObject` calls have something to do.
pub(super) fn get_sys_color_brush(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let idx = ctx.arg_u32(0)? as i32 & !0x4000_0000;
    let h = ctx.kernel.gdi.system_brush(idx);
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn set_rop2(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    select_mode(ctx, true)
}
pub(super) fn set_stretch_blt_mode(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    select_mode(ctx, false)
}
fn select_mode(ctx: &mut CallCtx<'_>, rop: bool) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let value = ctx.arg_u32(1)?;
    let Some(dc) = ctx.kernel.gdi.dc_mut(handle) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let (slot, highest) = if rop {
        (&mut dc.rop2, 16)
    } else {
        (&mut dc.stretch_mode, 4)
    };
    if !(1..=highest).contains(&value) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(std::mem::replace(slot, value)))
}
#[test]
fn modes_follow_dc_save_restore_and_reject_invalid_values() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut k, mut d) = setup();
    let h = k.gdi.create_memory_dc();
    let other = k.gdi.create_memory_dc();
    for (name, default, invalid) in [("SetROP2", 13, 17), ("SetStretchBltMode", 3, 5)] {
        let level = k.gdi.save_dc(h).unwrap();
        for (dc, mode, expected) in [
            (h, 2, default),
            (h, invalid, 0),
            (other, 1, default),
            (h, 1, 2),
        ] {
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "coredll.dll", name, &[dc, mode]),
                DispatchOutcome::ReturnedR0(expected)
            );
        }
        assert!(k.gdi.restore_dc(h, level as i32));
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "coredll.dll", name, &[h, 2]),
            DispatchOutcome::ReturnedR0(default)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{STOCK_NULL_BRUSH, STOCK_NULL_PEN};
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::DispatchOutcome::ReturnedR0;

    #[test]
    fn get_object_reports_ce_pen_and_brush_layouts_without_overwriting_neighbors() {
        let (mut cpu, mut k, mut d) = setup();
        let pen = k.gdi.create_pen(0x00112233, 3);
        let brush = k.gdi.create_solid_brush(0x00445566);
        for (h, words) in [
            (pen, vec![0u32, 3, 0, 0x00112233]),
            (brush, vec![0, 0x00445566, 0]),
            (STOCK_NULL_BRUSH, vec![1, 0, 0]),
            (STOCK_NULL_PEN, vec![5, 0, 0, 0]),
        ] {
            let size = words.len() as u32 * 4;
            cpu.write_mem(0x1100, &[0xAA; 20]).unwrap();
            for (cb, out, want) in [
                (0, 0, size),
                (size - 1, 0x1100, 0),
                (u32::MAX, 0x1100, 0),
                (size, 0x4fff, 0),
                (size, 0x1100, size),
            ] {
                assert_eq!(
                    call(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "coredll.dll",
                        "GetObjectW",
                        &[h, cb, out]
                    ),
                    ReturnedR0(want)
                );
                if want == 0 {
                    assert_eq!(cpu.read_mem(0x1100, 20).unwrap(), [0xAA; 20]);
                }
            }
            for (i, w) in words.iter().enumerate() {
                assert_eq!(cpu.read_u32_le(0x1100 + i as u32 * 4).unwrap(), *w);
            }
            assert_eq!(cpu.read_u32_le(0x1100 + size).unwrap(), 0xAAAA_AAAA);
        }
    }

    #[test]
    fn deletion_respects_handle_types_and_directdraw_ownership() {
        let (mut cpu, mut k, mut d) = setup();
        let dc = k.gdi.create_memory_dc();
        let bitmap = k.gdi.create_compatible_bitmap(2, 2);
        k.framebuffer
            .directdraw
            .surface_dcs
            .insert(0x1234, (dc, bitmap));
        for (name, h) in [
            ("DeleteDC", bitmap),
            ("DeleteObject", dc),
            ("DeleteDC", dc),
            ("DeleteObject", bitmap),
        ] {
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "coredll.dll", name, &[h]),
                ReturnedR0(0)
            );
        }
        assert!(k.gdi.dc(dc).is_some());
        assert!(k.gdi.bitmap(bitmap).is_some());
        k.framebuffer.directdraw.surface_dcs.remove(&0x1234);
        for (name, h) in [("DeleteDC", dc), ("DeleteObject", bitmap)] {
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "coredll.dll", name, &[h]),
                ReturnedR0(1)
            );
        }
    }
}
