//! Window paint scheduling, invalidation and paint DC lifecycle.

use super::*;

// ---------- GDI ----------

/// Refresh an existing window DC from the current client geometry.
pub(crate) fn resize_window_dc(kernel: &mut KernelState, hwnd: u32) {
    let size = window_client_size(kernel, hwnd);
    if let Some((w, h)) = size {
        resize_window_backing(kernel, hwnd, w, h);
    }
}

/// Window DC identity survives MoveWindow/SetWindowPos. Its backing and
/// client-space clip change with the window, even if the guest caches its HDC.
fn resize_window_backing(kernel: &mut KernelState, hwnd: u32, width: i32, height: i32) {
    let Some(dc) = kernel.window_dcs.get(&hwnd).copied() else {
        return;
    };
    let Some(bitmap) = kernel.gdi.dc(dc).and_then(|d| d.selected_bitmap) else {
        return;
    };
    let (w, h) = (width.clamp(1, 2048) as u32, height.clamp(1, 2048) as u32);
    let Some(old) = kernel.gdi.bitmap_mut(bitmap) else {
        return;
    };
    if old.width == w && old.height == h {
        return;
    }
    let mut resized = pocket_kernel::gdi::Bitmap::new(w, h);
    resized.painted = Some(vec![0; (w * h) as usize]);
    let cols = old.width.min(w) as usize;
    for y in 0..old.height.min(h) as usize {
        let (src, dst) = (y * old.width as usize, y * w as usize);
        resized.pixels[dst * 2..(dst + cols) * 2]
            .copy_from_slice(&old.pixels[src * 2..(src + cols) * 2]);
        if let Some(mask) = old.painted.as_ref() {
            resized.painted.as_mut().unwrap()[dst..dst + cols]
                .copy_from_slice(&mask[src..src + cols]);
        } else {
            resized.painted.as_mut().unwrap()[dst..dst + cols].fill(1);
        }
    }
    // Preserve revision identity when a persistent window HDC is resized.
    resized.paint_generation = old.paint_generation.wrapping_add(1);
    resized.published_generation = old.paint_generation;
    *old = resized;
    kernel.gdi.pending_window_erases.insert(hwnd);
}

pub(super) fn window_dc(ctx: &mut CallCtx<'_>, hwnd: u32) -> u32 {
    if hwnd == 0
        || (hwnd == FAKE_HWND
            && !ctx.kernel.window_rects.contains_key(&hwnd)
            && ctx.kernel.controls.panel(hwnd).is_none())
    {
        // The legacy implicit canvas has no native window to bind. Once a
        // window is created, even a fullscreen primary gets an owned DC.
        return GDI_SCREEN_DC;
    }
    // Modeless template dialogs and their children live in Controls, without
    // necessarily having a window_rects entry. Their DC must still be local
    // and backed: painting directly into the screen gets erased by the next
    // dialog composition (SimCity's custom Select Mode bitmap).
    let size = window_client_size(ctx.kernel, hwnd);
    let Some((w, h)) = size else {
        return GDI_SCREEN_DC;
    };
    let w = w.clamp(1, 2048) as u32;
    let h = h.clamp(1, 2048) as u32;
    if let Some(dc) = ctx.kernel.window_dcs.get(&hwnd).copied() {
        resize_window_backing(ctx.kernel, hwnd, w as i32, h as i32);
        return dc;
    }
    let dc = ctx.kernel.gdi.create_memory_dc();
    let bitmap = ctx.kernel.gdi.create_compatible_bitmap(w, h);
    ctx.kernel.gdi.bitmap_mut(bitmap).unwrap().painted = Some(vec![0; (w * h) as usize]);
    ctx.kernel.gdi.dc_mut(dc).unwrap().selected_bitmap = Some(bitmap);
    // Measure control text with the same template font used for painting.
    if let Some(font) = ctx
        .kernel
        .controls
        .get(hwnd)
        .map(|c| c.font)
        .filter(|f| *f != 0)
    {
        ctx.kernel.gdi.dc_mut(dc).unwrap().selected_font = font;
    }
    ctx.kernel.window_dcs.insert(hwnd, dc);
    ctx.kernel.gdi.pending_window_erases.insert(hwnd);
    dc
}

pub(super) fn mul_div(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let product = i64::from(ctx.arg_u32(0)? as i32) * i64::from(ctx.arg_u32(1)? as i32);
    let divisor = i64::from(ctx.arg_u32(2)? as i32);
    if divisor == 0 {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let magnitude = (product.abs() + divisor.abs() / 2) / divisor.abs();
    let signed = if (product < 0) ^ (divisor < 0) {
        -magnitude
    } else {
        magnitude
    };
    Ok(DispatchOutcome::ReturnedR0(
        i32::try_from(signed).unwrap_or(-1) as u32,
    ))
}

pub(super) fn get_dc_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(1)? == 0 && ctx.arg_u32(2)? == 0 {
        return get_dc(ctx);
    }
    set_thread_error(ctx, ERROR_NOT_SUPPORTED);
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn get_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(window_dc(ctx, hwnd)))
}

pub(super) fn release_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(1)?;
    if let Some(hwnd) = ctx
        .kernel
        .window_aux
        .classic
        .window_dcs
        .iter()
        .find_map(|(&h, &d)| (d == dc).then_some(h))
    {
        let client = window_dc(ctx, hwnd);
        let [x, y, _, _] = ctx.kernel.window_metrics(hwnd).insets();
        ctx.kernel.gdi.commit_window_client(dc, client, (x, y));
        ctx.kernel.present_window_surfaces();
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if ctx.kernel.window_dcs.values().any(|&h| h == dc) {
        ctx.kernel.present_window_surfaces();
    } else {
        ctx.kernel.composite_controls();
        ctx.kernel.framebuffer.mark_dirty();
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// Chopper Fight opens a display DC when it enters its game canvas.
pub(super) fn create_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let driver_p = ctx.arg_u32(0)?;
    let device_p = ctx.arg_u32(1)?;
    let output = ctx.arg_u32(2)?;
    let init_data = ctx.arg_u32(3)?;
    let driver = if driver_p == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&read_wstr(ctx, driver_p, 128)?)
            .trim_end_matches('\0')
            .to_string()
    };
    let device = if device_p == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&read_wstr(ctx, device_p, 128)?)
            .trim_end_matches('\0')
            .to_string()
    };
    let driver_file = driver.rsplit(['\\', '/']).next().unwrap_or(&driver);
    let is_display = driver_p == 0
        || driver_file.eq_ignore_ascii_case("display")
        || driver_file.eq_ignore_ascii_case("display.dll")
        || driver_file.eq_ignore_ascii_case("display.drv");
    let handle = if is_display { GDI_SCREEN_DC } else { 0 };
    log::debug!(
        "CreateDCW(driver={driver:?}, device={device:?}, output=0x{output:08x}, init=0x{init_data:08x}) -> 0x{handle:08x}"
    );
    Ok(DispatchOutcome::ReturnedR0(handle))
}

/// Fill the client area with the registered class background brush and
/// let the controls repaint on top, as a device's `DefWindowProc` plus
/// display driver would.
fn window_class_brush_paint(
    ctx: &CallCtx<'_>,
    hwnd: u32,
    dc: u32,
) -> Option<pocket_kernel::gdi::BrushPaint> {
    let class = ctx.kernel.window_classes.get(&hwnd)?;
    let brush = ctx
        .kernel
        .gdi
        .class_values
        .get(&(class.to_ascii_lowercase(), -10))?;
    let meta = ctx.kernel.gdi.dc(dc)?;
    ctx.kernel.gdi.brush_paint(*brush, meta)
}

pub(super) fn erase_window_background(ctx: &mut CallCtx<'_>) {
    ctx.kernel.window_background_erase_pending = false;
    let paint =
        window_class_brush_paint(ctx, ctx.kernel.active_window, GDI_SCREEN_DC).or_else(|| {
            ctx.kernel
                .window_background
                .map(|color| pocket_kernel::gdi::BrushPaint::Solid(colorref_to_rgb565(color)))
        });
    let Some(paint) = paint else {
        return;
    };
    // A guest holding the GAPI framebuffer owns every pixel; erasing
    // would fight its own back-buffer.
    if ctx.kernel.fb_mapped {
        return;
    }
    let (w, h) = (
        ctx.kernel.framebuffer.width as i32,
        ctx.kernel.framebuffer.height as i32,
    );
    {
        let Ok(frame) = ctx
            .kernel
            .framebuffer
            .cpu_mut()
            .map_err(|error| log::error!("GDI repaint access: {error}"))
        else {
            return;
        };
        let mut surf = Surface::Screen(frame);
        surf.fill_rect_paint(0, 0, w, h, &paint, rop3::PATCOPY);
    }
    repaint_controls(ctx);
    repaint_status_bar(ctx);
    ctx.kernel.framebuffer.mark_dirty();
}

pub(super) fn erase_child_background(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    dc: u32,
) -> Result<bool, KernelError> {
    let brush = ctx
        .kernel
        .window_classes
        .get(&hwnd)
        .and_then(|name| {
            ctx.kernel
                .gdi
                .class_values
                .get(&(name.to_ascii_lowercase(), -10))
        })
        .copied()
        .unwrap_or(0);
    let color = class_background_color(ctx, brush).or_else(|| {
        // A system toolbar has its own default background even when the
        // subclass did not register a class brush. Native MFC painting draws
        // only its icons/borders and relies on this erase for vacated slots.
        ctx.kernel
            .controls
            .get(hwnd)
            .filter(|c| c.class == ControlClass::Toolbar)
            .map(|_| ctx.kernel.gdi.system_color(15))
    });
    let paint = window_class_brush_paint(ctx, hwnd, dc).or_else(|| {
        color.map(|color| pocket_kernel::gdi::BrushPaint::Solid(colorref_to_rgb565(color)))
    });
    let Some(paint) = paint else {
        return Ok(false);
    };
    sync_dib_from_guest(ctx, dc)?;
    if let Some(mut surf) = surface_for_dc(ctx.kernel, dc) {
        let (w, h) = surf.dimensions();
        surf.fill_rect_paint(0, 0, w as i32, h as i32, &paint, rop3::PATCOPY);
        surf.mark_dirty();
    }
    sync_dst_dib_to_guest(ctx, dc)?;
    Ok(true)
}

pub(super) fn begin_paint(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let resumed = callback_frame_index(
        &ctx.kernel.gdi.paint_erase_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |f| (f.thread, f.thunk, f.frame.sp),
    );
    let mut erase_unhandled = false;
    let mut resumed_update = None;
    if let Some(index) = resumed {
        erase_unhandled = ctx.cpu.read_reg(ArmReg::R0)? == 0;
        let saved = ctx.kernel.gdi.paint_erase_frames.remove(index);
        resumed_update = saved.update_rect;
        let f = saved.frame;
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
            .into_iter()
            .zip(f.args)
        {
            ctx.cpu.write_reg(reg, value)?;
        }
        ctx.cpu.write_reg(ArmReg::Lr, f.lr)?;
    }

    // BeginPaint(hwnd, lpPaint) -> HDC. Apply and report any pending
    // class-brush erase, then fill the PAINTSTRUCT fields games read.
    let hwnd = ctx.arg_u32(0)?;
    let lp_paint = ctx.arg_u32(1)?;
    if lp_paint != 0 && !crate::guest_memory::access(ctx, lp_paint, PAINTSTRUCT_BYTES, Prot::WRITE)?
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let region_rects = ctx.kernel.gdi.pending_window_updates.get(&hwnd).cloned();
    let update = resumed_update.or_else(|| {
        ctx.kernel
            .gdi
            .pending_window_updates
            .get(&hwnd)
            .map(|r| window_graphics::bounds(r))
    });
    if resumed.is_none() {
        validate_window_paint(ctx.kernel, hwnd);
    }
    let dc = window_dc(ctx, hwnd);
    if lp_paint != 0 && resumed.is_none() {
        let key = (ctx.kernel.current_thread, hwnd, lp_paint);
        if !ctx.kernel.paint_regions.contains_key(&key) {
            if ctx.kernel.paint_regions.len() >= 1024 {
                set_thread_error(ctx, 8);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
            let (w, h) = window_client_size(ctx.kernel, hwnd).unwrap_or_else(|| {
                let (w, h) = screen_dims(ctx);
                (w as i32, h as i32)
            });
            let (x, y) = ctx.kernel.window_client_origin(hwnd).unwrap_or((0, 0));
            let rects = region_rects
                .unwrap_or_else(|| vec![[0, 0, w, h]])
                .into_iter()
                .map(|r| {
                    [
                        r[0].saturating_add(x),
                        r[1].saturating_add(y),
                        r[2].saturating_add(x),
                        r[3].saturating_add(y),
                    ]
                })
                .collect();
            let region = ctx.kernel.gdi.create_region(rects);
            ctx.kernel.paint_regions.insert(key, region);
        }
    }
    if resumed.is_none() {
        paint_presentation::begin(ctx, hwnd, dc);
    }
    if resumed.is_none()
        && dc != GDI_SCREEN_DC
        && ctx.kernel.gdi.pending_window_erases.remove(&hwnd)
    {
        if let Some(proc) = ctx
            .kernel
            .window_procs
            .get(&hwnd)
            .copied()
            .filter(|p| *p != 0)
        {
            let frame = GuestCallFrame {
                args: [hwnd, lp_paint, ctx.arg_u32(2)?, ctx.arg_u32(3)?],
                sp,
                lr: ctx.cpu.read_reg(ArmReg::Lr)?,
            };
            ctx.kernel
                .gdi
                .paint_erase_frames
                .push(pocket_kernel::gdi::PaintEraseFrame {
                    thread: ctx.kernel.current_thread,
                    thunk: ctx.thunk.thunk_va,
                    frame,
                    update_rect: update,
                });
            ctx.cpu.write_reg(ArmReg::R0, hwnd)?;
            ctx.cpu.write_reg(ArmReg::R1, WM_ERASEBKGND)?;
            ctx.cpu.write_reg(ArmReg::R2, dc)?;
            ctx.cpu.write_reg(ArmReg::R3, 0)?;
            ctx.cpu.write_reg(ArmReg::Lr, ctx.thunk.thunk_va)?;
            return Ok(DispatchOutcome::JumpTo(proc));
        }
        erase_unhandled = !erase_child_background(ctx, hwnd, dc)?;
    }
    let (screen_w, screen_h) = if dc == GDI_SCREEN_DC {
        screen_dims(ctx)
    } else {
        ctx.kernel
            .gdi
            .dc(dc)
            .and_then(|d| d.selected_bitmap)
            .and_then(|b| ctx.kernel.gdi.bitmap(b))
            .map(|b| (b.width, b.height))
            .unwrap_or((0, 0))
    };
    let erase = (hwnd == 0 || hwnd == FAKE_HWND) && ctx.kernel.window_background_erase_pending;
    if erase {
        erase_window_background(ctx);
    }
    let scroll_erased = window_graphics::erase_scroll_region(ctx, hwnd, dc)?;
    if lp_paint != 0 {
        let mut buf = [0u8; PAINTSTRUCT_BYTES as usize];
        // hdc
        buf[0..4].copy_from_slice(&dc.to_le_bytes());
        buf[4..8]
            .copy_from_slice(&u32::from(erase || scroll_erased || erase_unhandled).to_le_bytes());
        let rect = update.unwrap_or([0, 0, screen_w as i32, screen_h as i32]);
        for (i, value) in rect.into_iter().enumerate() {
            buf[8 + i * 4..12 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        // Native CE USER clients use the first reserved DWORD as an update
        // HRGN in screen coordinates. Keep it alive across the whole paint;
        // applications still receive the public 64-byte PAINTSTRUCT ABI.
        if let Some(region) =
            ctx.kernel
                .paint_regions
                .get(&(ctx.kernel.current_thread, hwnd, lp_paint))
        {
            buf[32..36].copy_from_slice(&region.to_le_bytes());
        }
        ctx.cpu.write_mem(lp_paint, &buf)?;
    }
    Ok(DispatchOutcome::ReturnedR0(dc))
}

pub(super) fn end_paint(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = paint_presentation::finish(ctx)? {
        return Ok(outcome);
    }
    let hwnd = ctx.arg_u32(0)?;
    let ps = ctx.arg_u32(1)?;
    if let Some(region) = ctx
        .kernel
        .paint_regions
        .remove(&(ctx.kernel.current_thread, hwnd, ps))
    {
        ctx.kernel.gdi.delete(region);
    }
    // Mapping GAPI display memory does not disable GDI: an application can
    // use GAPI for one screen and native WM_PAINT for the next. Publish real
    // backing changes even while that mapping exists. The paint revision
    // check keeps an empty EndPaint from replaying a stale GDI background.
    ctx.kernel.present_window_surfaces();
    // Shell overlays remain deferred while a direct display is mapped.
    if !ctx.kernel.fb_mapped {
        repaint_controls(ctx);
        repaint_status_bar(ctx);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL InvalidateRect(HWND, const RECT*, BOOL bErase)`.
///
/// Marking a region invalid asks for a *future* `WM_PAINT`; it changes
/// no pixels by itself. `frame_counter` is what the hosts use to decide
/// a new frame is ready to present, so bumping it here fabricates
/// frames out of a request to draw one.
///
/// Toy Golf makes that visible: it invalidates from its idle loop and
/// calls this ~100 000 times over a couple of million slices, so the
/// counter advanced on nearly every slice boundary. The CLI's dump hook
/// spent its whole `--max-frames` budget on identical black frames
/// captured before the game had drawn anything, and the run stopped
/// with twelve black PPMs while the framebuffer went on to receive a
/// fully rendered 320x240 image.
///
/// The pixels that do change all arrive through drawing calls that mark
/// the framebuffer dirty themselves — `BitBlt`, `PatBlt`, the GDI
/// primitives in `pocket_kernel::gdi`, and `sync_direct_framebuffer_write`
/// for guests that write the mapping directly — so nothing needs this
/// one to notice a repaint. `bErase = TRUE` is remembered for the next
/// paint; fabricated periodic paints alone do not erase the screen.
pub(crate) fn queue_window_paint(kernel: &mut KernelState, hwnd: u32) {
    queue_generated_paint(kernel, hwnd, true);
}

pub(super) fn queue_generated_paint(kernel: &mut KernelState, hwnd: u32, invalidate: bool) {
    if !kernel.window_procs.contains_key(&hwnd) {
        return;
    }
    if invalidate {
        if let Some((width, height)) = window_client_size(kernel, hwnd) {
            kernel
                .gdi
                .pending_window_updates
                .insert(hwnd, vec![[0, 0, width, height]]);
        }
    }
    if window_is_visible(kernel, hwnd)
        && kernel.posted_messages.len() < 256
        && !kernel
            .posted_messages
            .iter()
            .any(|m| m.0 == hwnd && m.1 == WM_PAINT)
    {
        kernel.posted_messages.push_back((hwnd, WM_PAINT, 0, 0));
        kernel.gdi.generated_window_paints.insert(hwnd);
    }
}

/// An opaque top-level backing can completely cover another native window.
/// Keep its invalid region pending so it can repaint when it is exposed.
pub(super) fn generated_paint_occluded(kernel: &KernelState, hwnd: u32) -> bool {
    const WS_CHILD: u32 = 0x4000_0000;
    const WS_EX_TRANSPARENT: u32 = 0x20;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    let order = &kernel.window_aux.classic.z_order;
    let Some(index) = order.iter().position(|&window| window == hwnd) else {
        return false;
    };
    if kernel.window_aux.classic.enabled
        || kernel
            .window_styles
            .get(&hwnd)
            .is_none_or(|s| s.0 & WS_CHILD != 0)
    {
        return false;
    }
    let Some((x, y, w, h)) = kernel.native_window_screen_rect(hwnd) else {
        return false;
    };
    order[index + 1..].iter().copied().any(|above| {
        let Some((style, ex_style)) = kernel.window_styles.get(&above) else {
            return false;
        };
        if style & WS_CHILD != 0
            || ex_style & (WS_EX_TRANSPARENT | WS_EX_LAYERED) != 0
            || !window_is_visible(kernel, above)
            || kernel.window_aux.regions.contains_key(&above)
        {
            return false;
        }
        let Some((left, top, width, height)) = kernel.native_window_screen_rect(above) else {
            return false;
        };
        left <= x
            && top <= y
            && left.saturating_add(width) >= x.saturating_add(w)
            && top.saturating_add(height) >= y.saturating_add(h)
            && kernel
                .window_dcs
                .get(&above)
                .and_then(|&dc| kernel.gdi.dc(dc))
                .and_then(|dc| dc.selected_bitmap)
                .and_then(|bitmap| kernel.gdi.bitmap(bitmap))
                .is_some_and(|bitmap| {
                    bitmap.width as i32 == width
                        && bitmap.height as i32 == height
                        && bitmap
                            .painted
                            .as_ref()
                            .is_none_or(|mask| !mask.contains(&0))
                })
    })
}

/// A real invalidation is level-triggered. Ultima's WM_PAINT handler draws
/// through GAPI without BeginPaint: polling must keep offering that update,
/// while input and explicitly posted messages remain higher priority.
pub(super) fn invalidated_window_paint(
    ctx: &mut CallCtx<'_>,
    window: u32,
    low: u32,
    high: u32,
) -> Option<(u32, u32, u32, u32)> {
    let hwnd = ctx
        .kernel
        .gdi
        .pending_window_updates
        .keys()
        .copied()
        .filter(|hwnd| window_is_visible(ctx.kernel, *hwnd))
        .filter(|hwnd| {
            ctx.kernel.window_threads.get(hwnd).copied().unwrap_or(0) == ctx.kernel.current_thread
        })
        .filter(|hwnd| {
            message_queue::matches(ctx.kernel, (*hwnd, WM_PAINT, 0, 0), window, low, high)
        })
        .filter(|hwnd| !generated_paint_occluded(ctx.kernel, *hwnd))
        .min()?;
    ctx.kernel.gdi.generated_window_paints.insert(hwnd);
    Some((hwnd, WM_PAINT, 0, 0))
}

pub(super) fn validate_window_paint(kernel: &mut KernelState, hwnd: u32) {
    kernel.gdi.pending_window_updates.remove(&hwnd);
    cancel_generated_paint(kernel, hwnd);
}

pub(super) fn cancel_generated_paint(kernel: &mut KernelState, hwnd: u32) {
    if kernel.gdi.generated_window_paints.remove(&hwnd) {
        kernel
            .posted_messages
            .retain(|m| *m != (hwnd, WM_PAINT, 0, 0));
    }
}

pub(super) fn cancel_hidden_generated_paints(kernel: &mut KernelState) {
    let hidden: Vec<_> = kernel
        .gdi
        .generated_window_paints
        .iter()
        .copied()
        .filter(|hwnd| !window_is_visible(kernel, *hwnd))
        .collect();
    for hwnd in hidden {
        cancel_generated_paint(kernel, hwnd);
    }
}

pub(super) fn queue_visible_window_paints(kernel: &mut KernelState, hwnd: u32) {
    kernel.gdi.pending_window_erases.insert(hwnd);
    queue_window_paint(kernel, hwnd);
    let mut children: Vec<_> = kernel
        .window_procs
        .keys()
        .copied()
        .filter(|child| *child != hwnd && focus_belongs_to_window(kernel, *child, hwnd))
        .collect();
    children.sort_unstable();
    for child in children {
        kernel.gdi.pending_window_erases.insert(child);
        queue_window_paint(kernel, child);
    }
}

pub(super) fn redraw_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const INVALIDATE: u32 = 0x001;
    const INTERNAL_PAINT: u32 = 0x002;
    const ERASE: u32 = 0x004;
    const VALIDATE: u32 = 0x008;
    const NO_INTERNAL_PAINT: u32 = 0x010;
    const NO_ERASE: u32 = 0x020;
    const NO_CHILDREN: u32 = 0x040;
    const ALL_CHILDREN: u32 = 0x080;

    let hwnd = ctx.arg_u32(0)?;
    let rect = ctx.arg_u32(1)?;
    let region = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    if hwnd != 0 && !is_legacy_hwnd_namespace(hwnd) && !window_exists(ctx.kernel, hwnd) {
        set_thread_error(ctx, 1400); // ERROR_INVALID_WINDOW_HANDLE
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let empty = if region != 0 {
        let Some(rects) = ctx.kernel.gdi.regions.get(&region) else {
            set_thread_error(ctx, ERROR_INVALID_HANDLE);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        rects.is_empty()
    } else if rect != 0 {
        let bytes = match ctx.cpu.read_mem(rect, 16) {
            Ok(bytes) => bytes,
            Err(_) => {
                set_thread_error(ctx, ERROR_INVALID_PARAMETER);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        };
        let coordinate =
            |index: usize| i32::from_le_bytes(bytes[index..index + 4].try_into().unwrap());
        coordinate(0) >= coordinate(8) || coordinate(4) >= coordinate(12)
    } else {
        false
    };
    let mut windows: Vec<_> = if hwnd == 0 {
        ctx.kernel
            .window_procs
            .keys()
            .copied()
            .filter(|window| {
                flags & NO_CHILDREN == 0 || !ctx.kernel.window_parents.contains_key(window)
            })
            .collect()
    } else {
        vec![hwnd]
    };
    if hwnd != 0 && flags & (ALL_CHILDREN | NO_CHILDREN) == ALL_CHILDREN {
        let mut index = 0;
        while index < windows.len() {
            let parent = windows[index];
            for (&child, &owner) in &ctx.kernel.window_parents {
                if owner == parent && !windows.contains(&child) {
                    windows.push(child);
                }
            }
            index += 1;
        }
    }
    windows.sort_unstable();
    for window in windows {
        if flags & (VALIDATE | NO_INTERNAL_PAINT) != 0 && !empty {
            validate_window_paint(ctx.kernel, window);
        }
        if flags & NO_ERASE != 0 {
            ctx.kernel.gdi.pending_window_erases.remove(&window);
            if window == FAKE_HWND {
                ctx.kernel.window_background_erase_pending = false;
            }
        }
        if (flags & INVALIDATE != 0 && !empty)
            || flags & (INTERNAL_PAINT | NO_INTERNAL_PAINT) == INTERNAL_PAINT
        {
            // Retain asynchronous invalidation here; UpdateWindow sends its paint directly.
            queue_generated_paint(ctx.kernel, window, flags & INVALIDATE != 0);
            if flags & (INVALIDATE | ERASE | NO_ERASE) == INVALIDATE | ERASE && !empty {
                ctx.kernel.gdi.pending_window_erases.insert(window);
                if window == FAKE_HWND {
                    ctx.kernel.window_background_erase_pending = true;
                }
            }
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn validate_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    if window_client_size(ctx.kernel, hwnd).is_none() {
        set_thread_error(ctx, 1400); // ERROR_INVALID_WINDOW_HANDLE
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let rect = ctx.arg_u32(1)?;
    if rect == 0 {
        validate_window_paint(ctx.kernel, hwnd);
    } else {
        let bytes = ctx.cpu.read_mem(rect, 16)?;
        let area: [i32; 4] = std::array::from_fn(|i| {
            i32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        });
        if let Some(pending) = ctx.kernel.gdi.pending_window_updates.get_mut(&hwnd) {
            *pending = pending
                .iter()
                .flat_map(|old| window_graphics::subtract(*old, area))
                .collect();
            if pending.is_empty() {
                validate_window_paint(ctx.kernel, hwnd);
            }
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn invalidate_window_area(kernel: &mut KernelState, hwnd: u32, area: [i32; 4]) -> bool {
    let Some((width, height)) = window_client_size(kernel, hwnd) else {
        return false;
    };
    let area = window_graphics::intersection(area, [0, 0, width, height]);
    if area == [0; 4] {
        return false;
    }
    let pending = kernel.gdi.pending_window_updates.entry(hwnd).or_default();
    // Keep the union disjoint. Repeated invalidations of the same area must
    // not accumulate allocations while an application leaves it pending.
    let mut additions = vec![area];
    for old in pending.iter() {
        additions = additions
            .into_iter()
            .flat_map(|new| window_graphics::subtract(new, *old))
            .collect();
        if additions.is_empty() {
            break;
        }
    }
    pending.extend(additions);
    queue_generated_paint(kernel, hwnd, false);
    true
}

pub(super) fn invalidate_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let rect = ctx.arg_u32(1)?;
    if rect == 0 {
        queue_window_paint(ctx.kernel, hwnd);
    } else {
        let bytes = ctx.cpu.read_mem(rect, 16)?;
        let area = std::array::from_fn(|i| {
            i32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
        });
        invalidate_window_area(ctx.kernel, hwnd, area);
    }
    if ctx.arg_u32(2)? != 0 {
        ctx.kernel.gdi.pending_window_erases.insert(hwnd);
    }
    if ctx.arg_u32(2)? != 0 && (hwnd == 0 || hwnd == FAKE_HWND) {
        ctx.kernel.window_background_erase_pending = true;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn invalidate_all_windows(kernel: &mut KernelState, erase: bool) {
    let mut windows: Vec<_> = kernel.window_procs.keys().copied().collect();
    windows.sort_unstable();
    for window in windows {
        queue_window_paint(kernel, window);
        if erase {
            kernel.gdi.pending_window_erases.insert(window);
        }
    }
}

/// `BOOL InvalidateRgn(HWND, HRGN, BOOL)`.
/// Agaju calls this with NULL window/region: invalidate known visible windows,
/// without drawing or manufacturing a presented frame. The existing update
/// pipeline repaints the full client (as InvalidateRect/GetUpdateRect do);
/// region handles are GDI objects, never guest RECT pointers. Empty regions
/// have no effect and erasure remains deferred until BeginPaint.
pub(super) fn invalidate_rgn(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let region = ctx.arg_u32(1)?;
    let erase = ctx.arg_u32(2)? != 0;
    if region != 0 {
        let Some(rects) = ctx.kernel.gdi.regions.get(&region) else {
            set_thread_error(ctx, 6); // ERROR_INVALID_HANDLE
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        if !rects.iter().any(|r| r[0] < r[2] && r[1] < r[3]) {
            return Ok(DispatchOutcome::ReturnedR0(1));
        }
    }
    if hwnd == 0 {
        invalidate_all_windows(ctx.kernel, erase);
    } else {
        queue_window_paint(ctx.kernel, hwnd);
        if erase {
            ctx.kernel.gdi.pending_window_erases.insert(hwnd);
        }
    }
    if erase && (hwnd == 0 || hwnd == FAKE_HWND) {
        ctx.kernel.window_background_erase_pending = true;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL GetUpdateRect(HWND hWnd, LPRECT lpRect, BOOL bErase)`.
///
/// The full-client invalidation model shares its pending state with both
/// message pumps. An internal/explicit paint alone does not create a region.
pub(super) fn get_update_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let lp_rect = ctx.arg_u32(1)?;
    let rect = ctx
        .kernel
        .gdi
        .pending_window_updates
        .get(&hwnd)
        .map(|r| window_graphics::bounds(r))
        .unwrap_or([0; 4]);
    if lp_rect != 0 {
        ctx.cpu.write_mem(
            lp_rect,
            &rect
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(rect != [0; 4])))
}
