//! Microsoft GAPI (Game API) — `gx.dll`.
//!
//! GAPI exposes nine functions that give a Pocket PC game direct
//! access to the framebuffer. The interface is small and very stable
//! across devices: `GXOpenDisplay` once, `GXBeginDraw` to obtain a
//! pointer to the back-buffer, write pixels, `GXEndDraw` to flush.
//!
//! PocketHLE backs this with the same software [`pocket_kernel::Framebuffer`] that
//! the GDI handlers paint into. We map an extra page-aligned region
//! at [`SYNTHETIC_FB_BASE`] in the guest VA space lazily, on the
//! first call to `GXOpenDisplay`, so the guest can write pixels
//! through that pointer; `GXEndDraw` then copies them back into the
//! host-visible [`pocket_kernel::Framebuffer`].

use pocket_cpu::Prot;
use pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE;
use pocket_kernel::{DispatchOutcome, KernelError};

use crate::{CallCtx, WinCeDispatcher};

/// Synthetic framebuffer base address. Mapped lazily by
/// `gx_open_display`. The value is chosen well above the thunk
/// pool so it cannot collide with normal allocations.
pub const SYNTHETIC_FB_BASE: u32 = SYNTHETIC_FRAMEBUFFER_BASE;
/// Default screen geometry. The *live* geometry comes from
/// [`pocket_kernel::Framebuffer`], which the frontend may resize (a
/// landscape smartphone title wants 320×240, not the Pocket PC
/// 240×320 portrait default); these constants only describe the
/// out-of-the-box configuration.
pub const SCREEN_WIDTH: u32 = pocket_kernel::framebuffer::FB_WIDTH;
pub const SCREEN_HEIGHT: u32 = pocket_kernel::framebuffer::FB_HEIGHT;
/// 16 bpp framebuffer, default Pocket PC depth.
pub const SCREEN_BPP: u32 = pocket_kernel::framebuffer::FB_BPP;

pub fn register(d: &mut WinCeDispatcher) {
    let dll = "gx.dll";
    // The names below are the *demangled* C++ names used in the
    // import directory of the JumpyBall PE. We strip mangling for
    // dispatch lookup.
    d.register_handler(dll, "?GXOpenDisplay@@YAHPAUHWND__@@K@Z", gx_open_display);
    d.register_handler(dll, "?GXCloseDisplay@@YAHXZ", gx_close_display);
    d.register_handler(dll, "?GXBeginDraw@@YAPAXXZ", gx_begin_draw);
    d.register_handler(dll, "?GXEndDraw@@YAHXZ", gx_end_draw);
    d.register_handler(dll, "?GXSuspend@@YAHXZ", gx_suspend);
    d.register_handler(dll, "?GXResume@@YAHXZ", gx_resume);
    d.register_handler(dll, "?GXOpenInput@@YAHXZ", gx_open_input);
    d.register_handler(dll, "?GXCloseInput@@YAHXZ", gx_close_input);
    d.register_handler(
        dll,
        "?GXGetDefaultKeys@@YA?AUGXKeyList@@H@Z",
        gx_get_default_keys,
    );
    d.register_handler(
        dll,
        "?GXGetDisplayProperties@@YA?AUGXDisplayProperties@@XZ",
        gx_get_display_properties,
    );
    // `BOOL GXIsDisplayDRAMBuffer()` — Pocket Derby Day asks whether
    // the framebuffer pointer returned by `GXBeginDraw` lives in the
    // device's "DRAM" (i.e. is a regular RAM-backed surface) or VRAM
    // (some hardware framebuffer that doesn't tolerate dword writes).
    // Our synthetic buffer at [`SYNTHETIC_FB_BASE`] is plain RAM, so
    // we always answer "yes" — that's the answer Derby expects on
    // Pocket PC 2003 devices and the path it has the most testing on.
    d.register_handler(
        dll,
        "?GXIsDisplayDRAMBuffer@@YAHXZ",
        gx_is_display_dram_buffer,
    );
    d.register_handler(dll, "?GXSetViewport@@YAHKKKK@Z", gx_set_viewport);
}

/// Round `size` up to the next multiple of `0x1000` so we can mmap
/// it as whole pages.
const fn page_align_up(size: u32) -> u32 {
    (size + 0xfff) & !0xfff
}

fn guest_pitch_bytes(ctx: &CallCtx<'_>) -> u32 {
    let native_pitch = ctx.kernel.framebuffer.stride_bytes();
    if ctx.kernel.guest_fb_pitch == 0 {
        native_pitch
    } else {
        ctx.kernel.guest_fb_pitch
    }
}

fn initial_guest_pitch(ctx: &CallCtx<'_>) -> u32 {
    if pocket_kernel::gapi_uses_columns(ctx.kernel) {
        return ctx.kernel.framebuffer.stride_bytes();
    }
    if ctx
        .kernel
        .module_path
        .to_ascii_lowercase()
        .contains("pocket bass pro")
    {
        512
    } else {
        ctx.kernel.framebuffer.stride_bytes()
    }
}

pub(crate) fn ensure_fb_mapped(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    if ctx.kernel.fb_mapped {
        return Ok(());
    }
    let pitch = initial_guest_pitch(ctx);
    ctx.kernel.guest_fb_pitch = pitch;
    let bytes = page_align_up(
        pitch
            .saturating_mul(ctx.kernel.framebuffer.height)
            .max(ctx.kernel.framebuffer.byte_size()),
    );
    ctx.cpu
        .map_region(SYNTHETIC_FB_BASE, bytes, Prot::READ | Prot::WRITE)?;
    let row_bytes = ctx.kernel.framebuffer.stride_bytes() as usize;
    if pocket_kernel::gapi_uses_columns(ctx.kernel) {
        push_column_framebuffer(ctx)?;
    } else {
        for row in 0..ctx.kernel.framebuffer.height as usize {
            let src = row * row_bytes;
            let dst = SYNTHETIC_FB_BASE + (row * pitch as usize) as u32;
            ctx.cpu.write_mem(
                dst,
                &ctx.kernel
                    .framebuffer
                    .cpu()
                    .map_err(KernelError::Dispatch)?
                    .pixels[src..src + row_bytes],
            )?;
        }
    }
    ctx.kernel.gx_readback_scratch.clone_from(
        &ctx.kernel
            .framebuffer
            .cpu()
            .map_err(KernelError::Dispatch)?
            .pixels,
    );
    ctx.kernel.gx_last_pushed_counter = ctx.kernel.framebuffer.frame_counter;
    ctx.kernel.fb_mapped = true;
    Ok(())
}

fn gx_open_display(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.gx_suspended = false;
    ctx.kernel.gx_explicit_present = false;
    ensure_fb_mapped(ctx)?;
    if ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN {
        ctx.kernel.controls.direct_surface_hwnd = ctx.arg_u32(0)?;
        if let Some(bitmap) = ctx
            .kernel
            .window_dcs
            .get(&ctx.kernel.controls.direct_surface_hwnd)
            .and_then(|dc| ctx.kernel.gdi.dc(*dc))
            .and_then(|d| d.selected_bitmap)
        {
            if let Some(mask) = ctx
                .kernel
                .gdi
                .bitmap_mut(bitmap)
                .and_then(|b| b.painted.as_mut())
            {
                mask.fill(0);
            }
        }
        ctx.kernel.gdi.shell_menus.gx_fullscreen = ctx.arg_u32(1)? & 1 != 0;
    }
    let pc = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::Pc).unwrap_or(0);
    let lr = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::Lr).unwrap_or(0);
    log::info!(
        "GXOpenDisplay() -> 1 (FB at 0x{:08x}, {}×{}×{}bpp, pc=0x{:08x}, lr=0x{:08x})",
        SYNTHETIC_FB_BASE,
        ctx.kernel.framebuffer.width,
        ctx.kernel.framebuffer.height,
        ctx.kernel.framebuffer.bpp,
        pc,
        lr
    );
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn gx_close_display(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.gx_draw_active = false;
    ctx.kernel.framebuffer.presentation_stats.reset();
    ctx.kernel.gx_suspended = false;
    ctx.kernel.gx_explicit_present = false;
    ctx.kernel.controls.direct_surface_hwnd = 0;
    ctx.kernel.gdi.shell_menus.gx_fullscreen = false;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn push_column_framebuffer(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    ctx.kernel
        .gx_layout_scratch
        .resize(ctx.kernel.framebuffer.byte_size() as usize, 0);
    pocket_kernel::gapi_copy_columns(
        ctx.kernel.framebuffer.width as usize,
        ctx.kernel.framebuffer.height as usize,
        &ctx.kernel
            .framebuffer
            .cpu()
            .map_err(KernelError::Dispatch)?
            .pixels,
        &mut ctx.kernel.gx_layout_scratch,
        true,
    );
    ctx.cpu
        .write_mem(SYNTHETIC_FB_BASE, &ctx.kernel.gx_layout_scratch)?;
    Ok(())
}

/// Fold this fullscreen window's GDI pixels into the display before granting
/// direct access. Otherwise its retained background can cover later GX pixels.
fn merge_fullscreen_window_backing(ctx: &mut CallCtx<'_>) -> Result<bool, KernelError> {
    let kernel = &mut ctx.kernel;
    let hwnd = kernel.controls.direct_surface_hwnd;
    if !kernel.window_aux.classic.enabled
        || !kernel.gdi.shell_menus.gx_fullscreen
        || !kernel.window_tree_visible(hwnd, |_| false)
    {
        return Ok(false);
    }
    let Some((x, y)) = kernel.window_client_origin(hwnd) else {
        return Ok(false);
    };
    let Some((w, h)) = kernel.window_client_size(hwnd) else {
        return Ok(false);
    };
    if x < 0
        || y < 0
        || w <= 0
        || h <= 0
        || x.saturating_add(w) > kernel.framebuffer.width as i32
        || y.saturating_add(h) > kernel.framebuffer.height as i32
    {
        return Ok(false);
    }
    let Some(bitmap) = kernel
        .window_dcs
        .get(&hwnd)
        .and_then(|dc| kernel.gdi.dc(*dc))
        .and_then(|dc| dc.selected_bitmap)
        .and_then(|handle| kernel.gdi.bitmap_mut(handle))
    else {
        return Ok(false);
    };
    if (bitmap.width, bitmap.height) != (w as u32, h as u32)
        || !bitmap
            .painted
            .as_ref()
            .is_some_and(|mask| mask.iter().any(|&pixel| pixel != 0))
    {
        return Ok(false);
    }
    let frame = kernel
        .framebuffer
        .cpu_mut()
        .map_err(KernelError::Dispatch)?;
    pocket_kernel::gdi::Surface::Screen(frame).blit_window(x, y, bitmap);
    bitmap.painted.as_mut().unwrap().fill(0);
    Ok(true)
}

fn gx_begin_draw(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.gx_suspended {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ensure_fb_mapped(ctx)?;
    let merged_gdi = merge_fullscreen_window_backing(ctx)?;
    // Push the current host framebuffer state into the guest mapping
    // so the guest sees what was previously painted (e.g. a partial
    // background). Skip the 150 KiB write_mem when nothing on the
    // host side has touched the framebuffer since our last EndDraw —
    // i.e. the guest is the sole producer of pixels (the JumpyBall
    // hot loop). `gx_last_pushed_counter` is bumped at end-of-frame;
    // any GDI handler that paints into the host fb calls
    // `mark_dirty()`, which advances `frame_counter`, so a mismatch
    // here means somebody else dirtied the host fb and we have to
    // re-prime the guest mapping.
    if merged_gdi
        || ctx.kernel.framebuffer.frame_counter != ctx.kernel.gx_last_pushed_counter
            && !ctx
                .kernel
                .framebuffer
                .cpu()
                .map_err(KernelError::Dispatch)?
                .is_all_black()
    {
        let pitch = guest_pitch_bytes(ctx) as usize;
        let row_bytes = ctx.kernel.framebuffer.stride_bytes() as usize;
        if pocket_kernel::gapi_uses_columns(ctx.kernel) {
            push_column_framebuffer(ctx)?;
        } else if pitch == row_bytes {
            ctx.cpu.write_mem(
                SYNTHETIC_FB_BASE,
                &ctx.kernel
                    .framebuffer
                    .cpu()
                    .map_err(KernelError::Dispatch)?
                    .pixels,
            )?;
        } else {
            for row in 0..ctx.kernel.framebuffer.height as usize {
                let src = row * row_bytes;
                let dst = SYNTHETIC_FB_BASE + (row * pitch) as u32;
                ctx.cpu.write_mem(
                    dst,
                    &ctx.kernel
                        .framebuffer
                        .cpu()
                        .map_err(KernelError::Dispatch)?
                        .pixels[src..src + row_bytes],
                )?;
            }
        }
        ctx.kernel.gx_readback_scratch.clone_from(
            &ctx.kernel
                .framebuffer
                .cpu()
                .map_err(KernelError::Dispatch)?
                .pixels,
        );
        ctx.kernel.gx_last_pushed_counter = ctx.kernel.framebuffer.frame_counter;
    }
    ctx.kernel.gx_draw_active = true;
    ctx.kernel.gx_draw_thread = ctx.kernel.current_thread;
    let origin = if pocket_kernel::gapi_uses_columns(ctx.kernel) {
        SYNTHETIC_FB_BASE + ctx.kernel.framebuffer.height.saturating_sub(1) * 2
    } else {
        SYNTHETIC_FB_BASE
    };
    log::trace!("GXBeginDraw() -> 0x{:08x}", origin);
    Ok(DispatchOutcome::ReturnedR0(origin))
}

fn gx_end_draw(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.gx_suspended {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !ctx.kernel.fb_mapped {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let repaint = ctx
        .kernel
        .message_frames
        .get(&ctx.kernel.current_thread)
        .and_then(|frames| frames.last())
        .is_some_and(|frame| frame.message == 0x000f);
    if repaint {
        readback_framebuffer(ctx)?;
        ctx.kernel.gx_draw_active = false;
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    // GXEndDraw presents to the same modeled LCD as DirectDraw and EGL.
    // Without this, a timer-driven GAPI game (Snails) advances its animation
    // at hundreds of frames/s even though the frontend only shows 60 Hz.
    // Wait before readback, including unchanged frames, and preserve the
    // deadline on cooperative scheduler reentry.
    if let Some(outcome) = crate::ddraw::wait_display(ctx, None)? {
        return Ok(outcome);
    }
    readback_framebuffer(ctx)?;
    ctx.kernel.framebuffer.observe_ips();
    ctx.kernel.framebuffer.presentation_stats.record_present();
    // Explicit presentation takes precedence over the retained-pointer bulk-copy
    // fallback. A whole-screen background copy need not be the finished frame.
    ctx.kernel.gx_explicit_present = true;
    ctx.kernel.gx_draw_active = false;
    ctx.kernel.framebuffer.directdraw.last_present = Some(std::time::Instant::now());
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// GAPI exposes display memory, which remains visible while held. A voluntary
/// drawing-thread sleep or message-pump poll is a presentation boundary for direct writers that retain
/// that pointer across frames. Unlimited keeps the existing immediate readback.
/// A user cap paces changed frames at this boundary, never individual writes or
/// unchanged message polls. CPU slice preemption never exposes a partial draw.
pub(crate) fn publish_held_framebuffer(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if !ctx.kernel.gx_suspended
        && ctx.kernel.gx_draw_thread == ctx.kernel.current_thread
        && ctx.kernel.fb_mapped
        && ctx.kernel.gx_draw_active
    {
        if ctx.kernel.framebuffer.directdraw.frame_rate_limit.is_some() {
            read_guest_framebuffer(ctx)?;
            if ctx.kernel.gx_readback_scratch
                != ctx
                    .kernel
                    .framebuffer
                    .cpu()
                    .map_err(KernelError::Dispatch)?
                    .pixels
            {
                if let Some(outcome) = crate::ddraw::wait_display(ctx, None)? {
                    return Ok(Some(outcome));
                }
                publish_readback(ctx)?;
                ctx.kernel.framebuffer.directdraw.last_present = Some(std::time::Instant::now());
            } else {
                // A repaint/worker may have made the pending snapshot redundant.
                // Do not leave a stale deadline or throttle idle/input polling.
                let key = (
                    ctx.kernel.current_thread,
                    ctx.thunk.thunk_va,
                    ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::Sp)?,
                );
                if ctx
                    .kernel
                    .framebuffer
                    .directdraw
                    .pending
                    .remove(&key)
                    .is_some()
                {
                    ctx.kernel.wait_deadlines.remove(&key);
                }
            }
        } else {
            readback_framebuffer(ctx)?;
        }
    }
    Ok(None)
}

fn readback_framebuffer(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    read_guest_framebuffer(ctx)?;
    publish_readback(ctx)?;
    Ok(())
}

pub(crate) fn read_guest_framebuffer(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    let pitch = guest_pitch_bytes(ctx) as usize;
    let row_bytes = ctx.kernel.framebuffer.stride_bytes() as usize;
    let fb_len = ctx.kernel.framebuffer.byte_size() as usize;
    if ctx.kernel.gx_readback_scratch.len() != fb_len {
        ctx.kernel.gx_readback_scratch.resize(fb_len, 0);
    }
    if pocket_kernel::gapi_uses_columns(ctx.kernel) {
        ctx.kernel.gx_layout_scratch.resize(fb_len, 0);
        ctx.cpu
            .read_mem_into(SYNTHETIC_FB_BASE, &mut ctx.kernel.gx_layout_scratch)?;
        pocket_kernel::gapi_copy_columns(
            ctx.kernel.framebuffer.width as usize,
            ctx.kernel.framebuffer.height as usize,
            &ctx.kernel.gx_layout_scratch,
            &mut ctx.kernel.gx_readback_scratch,
            false,
        );
    } else if pitch == row_bytes {
        ctx.cpu
            .read_mem_into(SYNTHETIC_FB_BASE, &mut ctx.kernel.gx_readback_scratch)?;
    } else {
        for row in 0..ctx.kernel.framebuffer.height as usize {
            let src = SYNTHETIC_FB_BASE + (row * pitch) as u32;
            let dst = row * row_bytes;
            ctx.cpu.read_mem_into(
                src,
                &mut ctx.kernel.gx_readback_scratch[dst..dst + row_bytes],
            )?;
        }
    }
    Ok(())
}

fn publish_readback(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    ctx.kernel.pending_gapi_copy = false;
    let signature = sample_signature(
        &ctx.kernel.gx_readback_scratch,
        ctx.kernel.framebuffer.stride_bytes() as usize,
    );
    let changed = ctx.kernel.gx_readback_scratch
        != ctx
            .kernel
            .framebuffer
            .cpu()
            .map_err(KernelError::Dispatch)?
            .pixels;
    if changed {
        ctx.kernel
            .framebuffer
            .cpu_mut()
            .map_err(KernelError::Dispatch)?
            .pixels
            .copy_from_slice(&ctx.kernel.gx_readback_scratch);
        ctx.kernel.framebuffer.mark_dirty();
        ctx.kernel.gx_guest_signature = Some(signature);
        ctx.kernel.gx_last_pushed_counter = ctx.kernel.framebuffer.frame_counter;
    }
    Ok(())
}

fn sample_signature(bytes: &[u8], stride_bytes: usize) -> u64 {
    let stride = stride_bytes.max(1);
    let mut hash = 14695981039346656037u64;
    for row in bytes.chunks(stride) {
        for byte in row.iter().step_by(16) {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(1099511628211);
        }
    }
    hash
}

fn gx_suspend(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.gx_suspended = true;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn gx_resume(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.gx_suspended = false;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn gx_open_input(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.gx_input_open = true;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn gx_close_input(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.gx_input_open = false;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn gx_get_default_keys(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // The function returns a `GXKeyList` value via a hidden pointer
    // passed in r0 (sret on ARM AAPCS). The struct holds 8 key
    // entries of `{SHORT vkXxx; POINT ptXxx;}` — 12 bytes each
    // (with 2 bytes of padding before the 4-aligned POINT) for a
    // total of `0x60` bytes. Writing past that is exactly what was
    // smashing Expresso's saved LR on the way out of GXOpenInput.
    //
    // Real Pocket PC devices fill this with the standard hardware
    // mapping: D-pad up/down/left/right + the central "action"
    // button + three soft keys. Returning all-zero (i.e. "vk = 0")
    // tells games every key is unmapped, which is why JumpyBall and
    // similar PPC titles never advance past the title screen under
    // PocketHLE — their menu logic short-circuits when the key list
    // is degenerate. We return the canonical Windows Mobile defaults
    // matching the PPC2003 SDK header `gx.h` order:
    //   vkUp, vkDown, vkLeft, vkRight, vkA, vkB, vkC, vkStart.
    // The exact codes live in `pocket_kernel::gapi` so that the guest,
    // the frontends and the message pump all agree on which virtual key
    // is the A button.
    let sret = ctx.arg_u32(0)?;
    let options = ctx.arg_u32(1)?;
    let buf = pocket_kernel::gapi::key_list_for_options(ctx.kernel.gapi_action_key, options);
    debug_assert_eq!(buf.len(), 0x60);
    ctx.cpu.write_mem(sret, &buf)?;
    // Legacy/Gizmondo confirm follows vkA after this query. PocketPC GAPI
    // advertises its four application buttons C1..C4; the central physical
    // select key remains Return, distinct from those hardware buttons.
    ctx.kernel.gapi_keys_queried = true;
    Ok(DispatchOutcome::ReturnedR0(sret))
}

fn gx_is_display_dram_buffer(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn gx_set_viewport(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let top = ctx.arg_u32(0)?;
    let height = ctx.arg_u32(1)?;
    let reserved1 = ctx.arg_u32(2)?;
    let reserved2 = ctx.arg_u32(3)?;
    log::debug!(
        "GXSetViewport(top={top}, height={height}, reserved1={reserved1}, reserved2={reserved2}) -> 1"
    );
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn gx_get_display_properties(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // GXDisplayProperties is returned by value under the ARM ABI: the
    // hidden structure-return pointer is in r0, while the visible
    // function has no arguments. The import trace confirms that the
    // caller reserves the result at r0 and passes unrelated register
    // values in r1-r3. Treating r0 as an ordinary argument is correct,
    // but keep the pitch fields in the documented units: cbxPitch is
    // bytes to move one logical pixel in X and Y, respectively. Both
    // are signed: early portrait LCDs can use columns and negative Y.
    let sret = ctx.arg_u32(0)?;
    let width = ctx.kernel.framebuffer.width;
    let height = ctx.kernel.framebuffer.height;
    let bpp = ctx.kernel.framebuffer.bpp;
    let mut buf = Vec::with_capacity(24);
    buf.extend_from_slice(&width.to_le_bytes());
    buf.extend_from_slice(&height.to_le_bytes());
    let (x_pitch, y_pitch) = if pocket_kernel::gapi_uses_columns(ctx.kernel) {
        ((height * 2) as i32, -2i32)
    } else {
        ((bpp / 8) as i32, guest_pitch_bytes(ctx) as i32)
    };
    buf.extend_from_slice(&x_pitch.to_le_bytes());
    buf.extend_from_slice(&y_pitch.to_le_bytes());
    buf.extend_from_slice(&bpp.to_le_bytes());
    // kfDirect565 is 0x80 in the WinCE GAPI header. The direct flag
    // is not a pixel-format bit and must not be ORed into ffFormat.
    buf.extend_from_slice(&0x0000_0080u32.to_le_bytes());
    ctx.cpu.write_mem(sret, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(sret))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
    use pocket_kernel::framebuffer::FB_BYTES;
    use pocket_kernel::{vfs::Vfs, Framebuffer, GdiState, Heap, KernelState, Thunk};
    use pocket_pe::ImportBinding;

    /// A blank `KernelState`. Shared with the other DLL test modules
    /// (see [`crate::gles`]) so the ~100-field literal lives in one
    /// place.
    pub(crate) fn fresh_kernel() -> KernelState {
        use pocket_kernel::audio::{AudioEngine, GuestFormat};
        KernelState {
            ce_version: None,
            shell_registration: Default::default(),
            com: Default::default(),
            console: Default::default(),
            device_settings: Default::default(),
            system_sounds: Default::default(),
            control_panel: None,
            timed_send: Default::default(),
            fibers: Default::default(),
            ce_runtime: Default::default(),
            heap: Heap::new(0x5000_0000, 0x10000),
            vfs: Vfs::new(),
            internet: pocket_kernel::internet::State::default(),
            registry: pocket_kernel::registry::Registry::new(),
            find_handles: std::collections::HashMap::new(),
            next_find_handle: 0,
            module_path: "\\Program Files\\Game\\Game.exe".to_string(),
            process_launch_enabled: false,
            pending_process_launch: None,
            suspended_process_launch: None,
            scheduled_process_launches: Default::default(),
            command_line_cache: None,
            command_line: None,
            process_launch_results: Default::default(),
            child_processes: std::collections::HashMap::new(),
            next_process_id: 1,
            process_exit_code: None,
            memory_division: None,
            main_thread: pocket_kernel::MainThreadState::default(),
            object_handles: pocket_kernel::handles::HandleTable::default(),
            crypto: Default::default(),
            cedb: Default::default(),
            mapped_views: Default::default(),
            msxml: Default::default(),
            random_seed: 0x1234_abcd,
            pending_startup: std::collections::VecDeque::new(),
            framebuffer: pocket_kernel::framebuffer::deferred::DeferredFramebuffer::default(),
            gdi: GdiState::new(),
            resources: vec![],
            image_base: 0,
            image_size: 0,
            image_entry: 0,
            dynamic_exports: std::collections::HashMap::new(),
            image_imports: Vec::new(),
            gles_local_ordinals: std::collections::HashMap::new(),
            runtime_thunks: std::collections::HashMap::new(),
            module_attach_frames: Vec::new(),
            static_module_roots: Vec::new(),
            disabled_dll_thread_notifications: std::collections::BTreeSet::new(),
            dll_notification_frame: None,
            next_module_handle: 0x1000_0001,
            modules: Vec::new(),
            next_module_base: pocket_kernel::MODULE_REGION_BASE,
            free_module_bases: Vec::new(),
            image_metadata: Default::default(),
            module_search_dirs: Vec::new(),
            fb_mapped: false,
            guest_fb_pitch: 0,
            direct_fb_frames: 0,
            pending_gapi_copy: false,
            gx_readback_scratch: Vec::new(),
            gx_previous_readback: Vec::new(),
            gx_layout_scratch: Vec::new(),
            gapi_column_major: false,
            mem_op_scratch: Vec::new(),
            mem_op_scratch_b: Vec::new(),
            bit_blt_src_scratch: Vec::new(),
            dib_sync_scratch: Vec::new(),
            dib_decode_scratch: Vec::new(),
            gx_last_pushed_counter: 0,
            local_document: None,
            gx_suspended: false,
            gx_input_open: false,
            all_keys: false,
            gx_draw_active: false,
            gx_draw_thread: 0,
            gx_explicit_present: false,
            gx_guest_signature: None,
            gles_strings: std::collections::HashMap::new(),
            synthetic_message_count: 0,
            synthetic_message_budget: 240,
            synthetic_peek_paint_yield: Default::default(),
            peek_idle_observed: false,
            wnd_proc: 0,
            window_class_procs: std::collections::HashMap::new(),
            window_background: None,
            window_background_erase_pending: false,
            pending_create: None,
            window_procs: std::collections::HashMap::new(),
            window_userdata: std::collections::HashMap::new(),
            window_classes: std::collections::HashMap::new(),
            window_titles: std::collections::HashMap::new(),
            window_class_controls: std::collections::HashMap::new(),
            control_class_prototypes: std::collections::HashMap::new(),
            window_styles: std::collections::HashMap::new(),
            window_parents: std::collections::HashMap::new(),
            window_threads: std::collections::HashMap::new(),
            window_input_contexts: std::collections::HashMap::new(),
            input_contexts: Default::default(),
            paint_regions: Default::default(),
            window_rects: std::collections::HashMap::new(),
            window_dcs: std::collections::HashMap::new(),
            window_visibility: std::collections::HashMap::new(),
            window_user_data: 0,
            timers: Default::default(),
            synthetic_paint_next_ms: 0,
            synthetic_create_sent: false,
            synthetic_size_sent: false,
            create_frame: None,
            create_frame_hwnd: 0,
            create_frame_stack: Vec::new(),
            window_create_scratch: std::collections::HashMap::new(),
            create_stage: pocket_kernel::CreateStage::Idle,
            dialog_frame: None,
            dialog_frame_hwnd: 0,
            active_window: 0,
            window_ids: std::collections::HashMap::new(),
            serial_ports: std::collections::HashMap::new(),
            scroll_info: std::collections::HashMap::new(),
            window_extra: std::collections::HashMap::new(),
            dialog_default_frames: Vec::new(),
            dialog_frame_stack: Vec::new(),
            parked_dialog_callbacks: std::collections::HashMap::new(),
            window_destroy_frames: Vec::new(),
            control_notify_frames: Vec::new(),
            gesture_frames: Vec::new(),
            dialog_key_frames: Vec::new(),
            accelerator_frames: Vec::new(),
            shell_status: None,
            status_bar: None,
            message_frames: Default::default(),
            notify_message_frames: Default::default(),
            clipboard: pocket_kernel::clipboard::Clipboard::default(),
            window_aux: Default::default(),
            property_sheets: Default::default(),
            controls: Default::default(),
            pending_input: std::collections::VecDeque::new(),
            stylus_stick: Default::default(),
            touch_steering: Default::default(),
            virtual_tilt_axes: None,
            accelerometer_to_arrows: false,
            gapi_keys_queried: false,
            pocketpc_processor: None,
            gapi_action_key: pocket_kernel::gapi::VK_A,
            pending_message: None,
            threads: Vec::new(),
            events: Default::default(),
            semaphores: Default::default(),
            mutexes: Default::default(),
            current_thread: 0,
            thread_last_errors: Default::default(),
            thread_proc_permissions: Default::default(),
            legacy_winsock: Default::default(),
            ipv4: Default::default(),
            notification_icons: Default::default(),
            winsock_last_errors: Default::default(),
            crt_new_handler: 0,
            crt_new_mode: 0,
            cpp_new_handler: 0,
            worker_schedule_cursor: 0,
            worker_round_seen: Vec::new(),
            worker_preempt_after_ms: 0,
            wait_deadlines: std::collections::HashMap::new(),
            wait_retry_delay: None,
            guest_fpscr: std::collections::HashMap::new(),
            guest_nonvolatile_vfp: Default::default(),
            timer_period_requests: std::collections::BTreeMap::new(),
            critical_sections: std::collections::HashMap::new(),
            pressed_keys: [false; 256],
            async_keys: Default::default(),
            held_keys: Vec::new(),
            key_repeat_next_ms: None,
            key_repeat_cursor: 0,
            should_stop: false,
            tls_slots_used: 0,
            tls_owner: 0,
            inline_kernel_ids: None,
            thread_tls: Default::default(),
            vector_iter_stack: Vec::new(),
            qsort_frames: std::collections::HashMap::new(),
            strtok_pos: 0,
            security_cookie: 0,
            audio: AudioEngine::new(),
            wave_out_format: GuestFormat::default(),
            multimedia_timer_joins: Default::default(),
            multimedia_timers: Default::default(),
            wave_out: Default::default(),
            hss: Default::default(),
            gz_files: Default::default(),
            zlib_streams: Default::default(),
            crt_pushback: Default::default(),
            crt_stream_errors: Default::default(),
            sdl: Default::default(),
            posted_messages: Default::default(),
            msg_queues: std::collections::HashMap::new(),
            next_msg_queue_handle: 0xDEAD_E500,
            registry_notifications: Default::default(),
            power_notifications: Default::default(),
            device_notification_queues: Default::default(),
            next_device_notification: 0xda80_0000,
            battery_alerts: Default::default(),
            menus: std::collections::HashMap::new(),
            menu_items: std::collections::HashMap::new(),
            window_menus: std::collections::HashMap::new(),
            next_menu_handle: 0xDEAD_2000,
            sub_menus: std::collections::HashMap::new(),
            modal: None,
            shell_keyboard: pocket_kernel::shell_keyboard::ShellKeyboard::default(),
            message_box_spins: 0,
            outbound_sms: None,
            modal_dialog: None,
        }
    }

    fn dummy_thunk() -> Thunk {
        Thunk {
            thunk_va: 0x70000000,
            iat_va: 0x4000_0000,
            dll: "gx.dll".to_string(),
            binding: ImportBinding::Ordinal(0),
            friendly_name: None,
        }
    }

    #[test]
    fn column_display_profile_roundtrips_pixels_and_advertises_physical_pitches() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        let mut kernel = fresh_kernel();
        // No executable-name recognition: this works for any guest.
        kernel.gapi_column_major = true;
        kernel.framebuffer =
            pocket_kernel::framebuffer::deferred::DeferredFramebuffer::new(Framebuffer::new(3, 2))
                .unwrap();
        kernel
            .framebuffer
            .cpu_mut()
            .unwrap()
            .pixels
            .copy_from_slice(&[1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);
        cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        gx_get_display_properties(&mut ctx).unwrap();
        assert_eq!(
            ctx.cpu.read_mem(0x1108, 8).unwrap(),
            [4i32.to_le_bytes(), (-2i32).to_le_bytes()].concat()
        );
        assert_eq!(
            gx_begin_draw(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(SYNTHETIC_FB_BASE + 2)
        );
        assert_eq!(
            ctx.cpu.read_mem(SYNTHETIC_FB_BASE, 12).unwrap(),
            [4, 0, 1, 0, 5, 0, 2, 0, 6, 0, 3, 0]
        );
        ctx.cpu
            .write_mem(SYNTHETIC_FB_BASE + 8, &9u16.to_le_bytes())
            .unwrap();
        readback_framebuffer(&mut ctx).unwrap();
        assert_eq!(
            ctx.kernel.framebuffer.cpu().unwrap().pixels,
            [1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 9, 0]
        );
        // Both directions must also handle GDI repaint followed by BeginDraw.
        ctx.kernel.framebuffer.cpu_mut().unwrap().pixels[0..2].copy_from_slice(&7u16.to_le_bytes());
        ctx.kernel.framebuffer.mark_dirty();
        gx_begin_draw(&mut ctx).unwrap();
        assert_eq!(
            ctx.cpu.read_mem(SYNTHETIC_FB_BASE + 2, 2).unwrap(),
            7u16.to_le_bytes()
        );
    }

    #[test]
    fn set_viewport_returns_success() {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let t = dummy_thunk();
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        cpu.write_reg(ArmReg::R1, 320).unwrap();
        cpu.write_reg(ArmReg::R2, 0).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            gx_set_viewport(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
    }

    #[test]
    fn suspend_retains_draw_memory_and_releases_only_gapi_input() {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let t = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        };
        gx_open_display(&mut ctx).unwrap();
        gx_open_input(&mut ctx).unwrap();
        assert!(ctx.kernel.captures_all_keys());
        gx_begin_draw(&mut ctx).unwrap();
        gx_suspend(&mut ctx).unwrap();
        assert!(!ctx.kernel.captures_all_keys());
        ctx.kernel.all_keys = true;
        assert!(ctx.kernel.captures_all_keys());
        ctx.kernel.all_keys = false;
        ctx.cpu.write_mem(SYNTHETIC_FB_BASE, &[0x1f, 0xf8]).unwrap();
        let before = ctx.kernel.framebuffer.frame_counter;
        assert_eq!(
            gx_begin_draw(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            gx_end_draw(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(publish_held_framebuffer(&mut ctx).unwrap(), None);
        assert_eq!(ctx.kernel.framebuffer.frame_counter, before);
        gx_resume(&mut ctx).unwrap();
        assert!(ctx.kernel.captures_all_keys());
        gx_end_draw(&mut ctx).unwrap();
        assert_eq!(
            &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
            &[0x1f, 0xf8]
        );
        gx_close_input(&mut ctx).unwrap();
        assert!(!ctx.kernel.captures_all_keys());
    }

    #[test]
    fn open_display_maps_fb_region() {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let t = dummy_thunk();
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        let r = gx_open_display(&mut c).unwrap();
        assert_eq!(r, DispatchOutcome::ReturnedR0(1));
        assert!(c.kernel.fb_mapped);
        // Region must be readable.
        let bytes = c.cpu.read_mem(SYNTHETIC_FB_BASE, 4).unwrap();
        assert_eq!(bytes.len(), 4);
    }

    #[test]
    fn main_message_poll_does_not_publish_another_threads_incomplete_gapi_draw() {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        gx_open_display(&mut ctx).unwrap();
        ctx.kernel.current_thread = 1;
        gx_begin_draw(&mut ctx).unwrap();
        ctx.cpu.write_mem(SYNTHETIC_FB_BASE, &[0x1f, 0xf8]).unwrap();
        let before = ctx.kernel.framebuffer.cpu().unwrap().pixels.clone();
        ctx.kernel.current_thread = 0;
        assert_eq!(publish_held_framebuffer(&mut ctx).unwrap(), None);
        assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, before);
        ctx.kernel.current_thread = 1;
        // A worker retaining its pointer can still publish at its own yield.
        assert_eq!(publish_held_framebuffer(&mut ctx).unwrap(), None);
        assert_eq!(
            &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
            &[0x1f, 0xf8]
        );
        ctx.cpu.write_mem(SYNTHETIC_FB_BASE, &[0xe0, 0x07]).unwrap();
        gx_end_draw(&mut ctx).unwrap();
        assert_eq!(
            &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
            &[0xe0, 0x07]
        );
    }

    #[test]
    fn held_framebuffer_publishes_on_main_yield_without_releasing_access() {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let t = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        gx_open_display(&mut ctx).unwrap();
        gx_begin_draw(&mut ctx).unwrap();
        // A title may switch from explicit menu frames to a retained pointer.
        ctx.kernel.gx_explicit_present = true;
        ctx.cpu.write_mem(SYNTHETIC_FB_BASE, &[0x1f, 0xf8]).unwrap();
        let before = ctx.kernel.framebuffer.cpu().unwrap().pixels.clone();
        ctx.kernel.current_thread = 1;
        assert_eq!(publish_held_framebuffer(&mut ctx).unwrap(), None);
        assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, before);
        ctx.kernel.current_thread = 0;
        assert_eq!(publish_held_framebuffer(&mut ctx).unwrap(), None);
        assert_eq!(
            &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
            &[0x1f, 0xf8]
        );
        assert!(ctx.kernel.gx_draw_active);
        ctx.cpu.write_mem(SYNTHETIC_FB_BASE, &[0x00, 0x07]).unwrap();
        assert_eq!(publish_held_framebuffer(&mut ctx).unwrap(), None);
        assert_eq!(
            &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
            &[0x00, 0x07]
        );
        assert!(ctx.kernel.gx_draw_active);
    }

    #[test]
    fn retained_frame_cap_waits_before_publish_but_not_on_idle_polls() {
        use std::time::{Duration, Instant};
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        gx_open_display(&mut ctx).unwrap();
        gx_begin_draw(&mut ctx).unwrap();
        ctx.cpu
            .write_reg(pocket_cpu::regs::ArmReg::Sp, 0x4000)
            .unwrap();
        ctx.kernel.framebuffer.directdraw.frame_rate_limit = Some(20);
        let anchor = Instant::now() + Duration::from_secs(60);
        ctx.kernel.framebuffer.directdraw.last_present = Some(anchor);
        let before = ctx.kernel.framebuffer.cpu().unwrap().pixels.clone();
        ctx.cpu.write_mem(SYNTHETIC_FB_BASE, &[0x1f, 0xf8]).unwrap();
        let key = (0, thunk.thunk_va, 0x4000);
        for _ in 0..2 {
            assert_eq!(
                publish_held_framebuffer(&mut ctx).unwrap(),
                Some(DispatchOutcome::JumpTo(thunk.thunk_va))
            );
            assert_eq!(
                ctx.kernel.framebuffer.directdraw.pending[&key],
                anchor + Duration::from_millis(50)
            );
            assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, before);
        }
        ctx.kernel
            .framebuffer
            .directdraw
            .pending
            .insert(key, Instant::now() - Duration::from_secs(1));
        assert_eq!(publish_held_framebuffer(&mut ctx).unwrap(), None);
        assert_eq!(
            &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
            &[0x1f, 0xf8]
        );
        let last = ctx.kernel.framebuffer.directdraw.last_present;
        assert_eq!(publish_held_framebuffer(&mut ctx).unwrap(), None);
        assert_eq!(ctx.kernel.framebuffer.directdraw.last_present, last);
        assert!(ctx.kernel.framebuffer.directdraw.pending.is_empty());
        assert!(ctx.kernel.gx_draw_active);
    }

    #[test]
    fn retained_frame_cap_limits_actual_changed_presentations() {
        use std::time::{Duration, Instant};
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        gx_open_display(&mut ctx).unwrap();
        gx_begin_draw(&mut ctx).unwrap();
        ctx.kernel.framebuffer.directdraw.frame_rate_limit = Some(20);
        let counter = ctx.kernel.framebuffer.frame_counter;
        let start = Instant::now();
        for pixel in 1..=6u16 {
            ctx.cpu
                .write_mem(SYNTHETIC_FB_BASE, &pixel.to_le_bytes())
                .unwrap();
            while publish_held_framebuffer(&mut ctx).unwrap().is_some() {}
        }
        assert!(start.elapsed() >= Duration::from_millis(250));
        assert_eq!(ctx.kernel.framebuffer.frame_counter, counter + 6);
    }

    #[test]
    fn end_draw_copies_guest_pixels_to_host_framebuffer() {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let t = dummy_thunk();
        // Open display + begin draw to map the region.
        {
            let mut c = CallCtx {
                cpu: &mut cpu,
                thunk: &t,
                kernel: &mut kernel,
            };
            gx_open_display(&mut c).unwrap();
            assert_eq!(
                gx_begin_draw(&mut c).unwrap(),
                DispatchOutcome::ReturnedR0(SYNTHETIC_FB_BASE)
            );
        }
        assert!(kernel.gx_draw_active);
        // Guest writes a magenta pixel at (0,0): RGB565 0xF81F (LE: 1F F8).
        cpu.write_mem(SYNTHETIC_FB_BASE, &[0x1f, 0xf8]).unwrap();
        // Set sp to a sane value so arg_u32 doesn't trip.
        cpu.write_reg(ArmReg::Sp, 0x4000).unwrap();
        let pre_counter;
        {
            let mut c = CallCtx {
                cpu: &mut cpu,
                thunk: &t,
                kernel: &mut kernel,
            };
            pre_counter = c.kernel.framebuffer.frame_counter;
            assert_eq!(gx_end_draw(&mut c).unwrap(), DispatchOutcome::ReturnedR0(1));
        }
        assert!(!kernel.gx_draw_active);
        // The host framebuffer must have observed those pixels and
        // bumped its dirty counter.
        assert_eq!(kernel.framebuffer.resident_cpu().unwrap().pixels[0], 0x1f);
        assert_eq!(kernel.framebuffer.resident_cpu().unwrap().pixels[1], 0xf8);
        assert!(kernel.framebuffer.frame_counter > pre_counter);
        assert_eq!(
            kernel.framebuffer.resident_cpu().unwrap().pixels.len(),
            FB_BYTES as usize
        );
    }
    #[test]
    fn dispatched_window_repaint_publishes_pixels_without_a_second_game_frame_deadline() {
        use std::time::{Duration, Instant};
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        cpu.write_reg(ArmReg::Sp, 0x4000).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        gx_open_display(&mut ctx).unwrap();
        let anchor = Instant::now() + Duration::from_secs(60);
        ctx.kernel.framebuffer.directdraw.last_present = Some(anchor);
        ctx.kernel.message_frames.insert(
            0,
            vec![pocket_kernel::DispatchMessageFrame::capture(ctx.cpu, 0x000f).unwrap()],
        );
        ctx.cpu.write_mem(SYNTHETIC_FB_BASE, &[0x1f, 0xf8]).unwrap();
        assert_eq!(
            gx_end_draw(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(
            &ctx.kernel.framebuffer.resident_cpu().unwrap().pixels[..2],
            &[0x1f, 0xf8]
        );
        assert_eq!(ctx.kernel.framebuffer.directdraw.last_present, Some(anchor));
        assert_eq!(ctx.kernel.framebuffer.presentation_stats.completed(), 0);
        assert!(ctx.kernel.framebuffer.directdraw.pending.is_empty());
        // A timer callback nested in that paint still represents game work.
        ctx.kernel
            .message_frames
            .get_mut(&0)
            .unwrap()
            .push(pocket_kernel::DispatchMessageFrame::capture(ctx.cpu, 0x0113).unwrap());
        assert_eq!(
            gx_end_draw(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(thunk.thunk_va)
        );
    }

    #[test]
    fn end_draw_waits_before_readback_and_paces_unchanged_frames() {
        use pocket_kernel::framebuffer::DirectDrawTiming;
        use std::time::{Duration, Instant};
        for action in [pocket_kernel::gapi::VK_A, pocket_kernel::gapi::VK_RETURN] {
            let mut cpu = StubCpu::new();
            let mut kernel = fresh_kernel();
            kernel.gapi_action_key = action;
            let thunk = dummy_thunk();
            cpu.write_reg(ArmReg::Sp, 0x4000).unwrap();
            let mut c = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            };
            gx_open_display(&mut c).unwrap();
            c.kernel.framebuffer.enable_ips();
            c.cpu.write_mem(SYNTHETIC_FB_BASE, &[0x1f, 0xf8]).unwrap();
            let before = c.kernel.framebuffer.resident_cpu().unwrap().pixels.clone();
            let anchor = Instant::now() + Duration::from_secs(60);
            c.kernel.framebuffer.directdraw.last_present = Some(anchor);
            let key = (0, thunk.thunk_va, 0x4000);
            for _ in 0..2 {
                assert_eq!(c.kernel.framebuffer.presentation_stats.completed(), 0);
                assert_eq!(
                    gx_end_draw(&mut c).unwrap(),
                    DispatchOutcome::JumpTo(thunk.thunk_va)
                );
                assert_eq!(
                    c.kernel.framebuffer.directdraw.pending[&key],
                    anchor + DirectDrawTiming::PERIOD
                );
                assert_eq!(c.kernel.framebuffer.resident_cpu().unwrap().pixels, before);
            }
            // Simulate an elapsed deadline without a timing-sensitive sleep.
            c.kernel
                .framebuffer
                .directdraw
                .pending
                .insert(key, Instant::now() - Duration::from_secs(1));
            assert_eq!(gx_end_draw(&mut c).unwrap(), DispatchOutcome::ReturnedR0(1));
            assert_eq!(
                &c.kernel.framebuffer.resident_cpu().unwrap().pixels[..2],
                &[0x1f, 0xf8]
            );
            assert!(c.kernel.framebuffer.directdraw.pending.is_empty());
            assert_eq!(c.kernel.framebuffer.presentation_stats.completed(), 1);
            let counter = c.kernel.framebuffer.frame_counter;
            c.kernel.framebuffer.directdraw.last_present = Some(anchor);
            assert_eq!(
                gx_end_draw(&mut c).unwrap(),
                DispatchOutcome::JumpTo(thunk.thunk_va)
            );
            c.kernel
                .framebuffer
                .directdraw
                .pending
                .insert(key, Instant::now() - Duration::from_secs(1));
            assert_eq!(gx_end_draw(&mut c).unwrap(), DispatchOutcome::ReturnedR0(1));
            assert_eq!(c.kernel.framebuffer.frame_counter, counter);
            assert_eq!(c.kernel.framebuffer.presentation_stats.completed(), 2);
            assert_eq!(c.kernel.framebuffer.presentation_stats.ips(), Some(1.0));
            // Intermediate drawing can replace the host pixels without
            // producing a new completed GX image.
            c.kernel.framebuffer.fill(0xffff);
            c.kernel
                .framebuffer
                .directdraw
                .pending
                .insert(key, Instant::now() - Duration::from_secs(1));
            assert_eq!(gx_end_draw(&mut c).unwrap(), DispatchOutcome::ReturnedR0(1));
            assert_eq!(c.kernel.framebuffer.presentation_stats.completed(), 3);
            assert_eq!(c.kernel.framebuffer.presentation_stats.ips(), Some(1.0));
            // DirectDraw's explicit vertical-blank wait is a one-shot credit.
            c.kernel.framebuffer.directdraw.last_present = Some(anchor);
            c.kernel
                .framebuffer
                .directdraw
                .recent_blank
                .insert(0, Instant::now());
            assert_eq!(gx_end_draw(&mut c).unwrap(), DispatchOutcome::ReturnedR0(1));
            assert!(!c
                .kernel
                .framebuffer
                .directdraw
                .recent_blank
                .contains_key(&0));
        }
    }

    #[test]
    fn landscape_query_uses_r1_after_arm_struct_return_pointer() {
        for action in [pocket_kernel::gapi::VK_A, pocket_kernel::gapi::VK_RETURN] {
            for options in [2, 3] {
                let mut cpu = StubCpu::new();
                cpu.map_region(
                    0x1000,
                    0x1000,
                    pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE,
                )
                .unwrap();
                cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
                cpu.write_reg(ArmReg::R1, options).unwrap();
                cpu.write_mem(0x1060, &[0xa5; 4]).unwrap();
                let mut kernel = fresh_kernel();
                kernel.gapi_action_key = action;
                let thunk = dummy_thunk();
                let mut ctx = CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut kernel,
                    thunk: &thunk,
                };
                gx_get_default_keys(&mut ctx).unwrap();
                assert_eq!(
                    ctx.cpu.read_mem(0x1000, 0x60).unwrap(),
                    pocket_kernel::gapi::key_list_for_options(action, options)
                );
                assert_eq!(ctx.cpu.read_mem(0x1060, 4).unwrap(), [0xa5; 4]);
            }
        }
    }

    #[test]
    fn gapi_profiles_advertise_the_key_delivered_to_the_guest() {
        use pocket_kernel::{gapi, InputEvent};
        for action in [gapi::VK_A, gapi::VK_RETURN] {
            let mut cpu = StubCpu::new();
            cpu.map_region(
                0x1000,
                0x1000,
                pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE,
            )
            .unwrap();
            cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
            cpu.write_mem(0x1060, &[0xa5; 4]).unwrap();
            let mut kernel = fresh_kernel();
            assert_eq!(kernel.gapi_action_key, gapi::VK_A);
            kernel.gapi_action_key = action;
            let t = dummy_thunk();
            let mut c = CallCtx {
                cpu: &mut cpu,
                thunk: &t,
                kernel: &mut kernel,
            };
            assert_eq!(
                gx_get_default_keys(&mut c).unwrap(),
                DispatchOutcome::ReturnedR0(0x1000)
            );
            assert_eq!(
                c.cpu.read_mem(0x1000, 0x60).unwrap(),
                gapi::key_list_with_action(action)
            );
            assert_eq!(c.cpu.read_mem(0x1060, 4).unwrap(), vec![0xa5; 4]);
            assert!(c.kernel.gapi_keys_queried);
            for input in [InputEvent::KeyDown { vk: 13 }, InputEvent::KeyUp { vk: 13 }] {
                let expected = match input {
                    InputEvent::KeyDown { .. } => InputEvent::KeyDown { vk: action },
                    _ => InputEvent::KeyUp { vk: action },
                };
                assert_eq!(crate::coredll::remap_input(input, true, action), expected);
            }
        }
    }
}

#[cfg(test)]
mod taskbar_lifecycle_tests {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn fullscreen_ce_draw_inherits_gdi_pixels_without_replaying_the_backing() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let hwnd = 0xdead0001;
        kernel.set_classic_windows(true);
        kernel.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
        kernel.window_styles.insert(hwnd, (0x10000000, 0));
        kernel.window_rects.insert(hwnd, (0, 0, 2, 1));
        kernel.window_visibility.insert(hwnd, true);
        kernel.framebuffer.fill(0xf800);
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "gx.dll",
            "?GXOpenDisplay@@YAHPAUHWND__@@K@Z",
            &[hwnd, 1],
        );
        let dc = kernel.gdi.create_memory_dc();
        let bitmap = kernel.gdi.create_compatible_bitmap(2, 1);
        kernel.gdi.dc_mut(dc).unwrap().selected_bitmap = Some(bitmap);
        kernel.window_dcs.insert(hwnd, dc);
        kernel.gdi.bitmap_mut(bitmap).unwrap().painted = Some(vec![1, 0]);

        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "gx.dll",
            "?GXBeginDraw@@YAPAXXZ",
            &[],
        );
        let pixels = super::SYNTHETIC_FB_BASE;
        assert_eq!(cpu.read_mem(pixels, 4).unwrap(), [0, 0, 0, 0xf8]);
        cpu.write_mem(pixels, &0x07e0u16.to_le_bytes()).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "gx.dll",
            "?GXEndDraw@@YAHXZ",
            &[],
        );
        let frame = kernel.window_presentation_framebuffer().unwrap();
        assert_eq!(&frame.pixels[..4], &[0xe0, 0x07, 0, 0xf8]);
    }

    #[test]
    fn gapi_fullscreen_hides_shell_until_close_and_preserves_explicit_hide() {
        let (mut cpu, mut k, mut d) = setup();
        k.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
        assert!(k.pocket_pc_taskbar_visible());
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "gx.dll",
            "?GXOpenDisplay@@YAHPAUHWND__@@K@Z",
            &[0xdead0001, 1],
        );
        assert!(!k.pocket_pc_taskbar_visible());
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "gx.dll",
            "?GXCloseDisplay@@YAHXZ",
            &[],
        );
        assert!(k.pocket_pc_taskbar_visible());
        k.gdi.shell_menus.taskbar_visibility = pocket_kernel::shell_menu::TaskbarVisibility::Hidden;
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "gx.dll",
            "?GXOpenDisplay@@YAHPAUHWND__@@K@Z",
            &[0xdead0001, 1],
        );
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "gx.dll",
            "?GXCloseDisplay@@YAHXZ",
            &[],
        );
        assert!(!k.pocket_pc_taskbar_visible());
    }
}
