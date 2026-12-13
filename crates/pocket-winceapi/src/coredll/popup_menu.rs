//! Modal menu callbacks stay on their owning guest thread. Portable Explorer
//! supplies itemData rather than labels and draws its Start menu and banner.
use super::*;
use crate::guest_callbacks::{self, Frame, WINCE};
use pocket_kernel::shell_menu::{Action, MenuCallback, MenuPaint, TrackingMenu, TRACKING_HANDLE};

fn restore_call(ctx: &mut CallCtx<'_>, frame: GuestCallFrame) -> Result<(), KernelError> {
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(frame.args)
    {
        ctx.cpu.write_reg(reg, value)?;
    }
    ctx.cpu.write_reg(ArmReg::Sp, frame.sp)?;
    ctx.cpu.write_reg(ArmReg::Lr, frame.lr)?;
    Ok(())
}

fn callback(
    ctx: &mut CallCtx<'_>,
    message: u32,
    wp: u32,
    lp: u32,
    kind: MenuCallback,
) -> Result<DispatchOutcome, KernelError> {
    scratch(ctx)?;
    let t = ctx.kernel.gdi.shell_menus.tracking.as_mut().unwrap();
    t.callback = true;
    t.drawing.callback = Some(kind);
    let owner = t.owner;
    let module = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, module)?;
    frame.call_service(ctx, 1, "SendMessageW", &[owner, message, wp, lp])
}

fn discard_paint(ctx: &mut CallCtx<'_>) {
    let paints = ctx
        .kernel
        .gdi
        .shell_menus
        .tracking
        .as_mut()
        .map(|t| std::mem::take(&mut t.drawing.paints))
        .unwrap_or_default();
    for p in paints {
        ctx.kernel.gdi.delete(p.dc);
        ctx.kernel.gdi.delete(p.bitmap);
    }
}

fn finish(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    let Some(result) = ctx
        .kernel
        .gdi
        .shell_menus
        .tracking
        .as_ref()
        .and_then(|t| t.result)
    else {
        return Ok(None);
    };
    discard_paint(ctx);
    let t = ctx.kernel.gdi.shell_menus.tracking.take().unwrap();
    ctx.kernel.gdi.shell_menus.close();
    ctx.kernel.gdi.shell_menus.measurements.clear();
    ctx.kernel.gdi.shell_menus.bars.remove(&TRACKING_HANDLE);
    ctx.kernel.framebuffer.mark_dirty();
    restore_call(ctx, t.frame)?;
    if result != 0 && t.flags & (0x100 | 0x80) == 0 {
        ctx.kernel
            .posted_messages
            .push_back((t.owner, WM_COMMAND, result, 0));
    }
    Ok(Some(DispatchOutcome::ReturnedR0(if t.flags & 0x100 != 0 {
        result
    } else {
        u32::from(result != 0)
    })))
}

fn scratch(ctx: &mut CallCtx<'_>) -> Result<u32, KernelError> {
    let current = ctx
        .kernel
        .gdi
        .shell_menus
        .tracking
        .as_ref()
        .unwrap()
        .drawing
        .scratch;
    if current != 0 {
        return Ok(current);
    }
    let module = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, module)?;
    // DRAWITEMSTRUCT fits in the existing generic frame's data area. The
    // frame owns this storage across callbacks and nonlocal/thread exits.
    let pointer = frame.address + 48;
    ctx.kernel
        .gdi
        .shell_menus
        .tracking
        .as_mut()
        .unwrap()
        .drawing
        .scratch = pointer;
    Ok(pointer)
}

fn save_menu_draw_dc(gdi: &mut pocket_kernel::gdi::GdiState, dc: u32, state: u32) -> Option<u32> {
    let saved = gdi.save_dc(dc)?;

    // GWES initializes an owner-draw menu HDC for the item state. Explorer's
    // compact task selector sets the highlight text color and relies on the
    // supplied background color when drawing the title in OPAQUE mode.
    let selected = state & 1 != 0;
    let background = gdi.system_color(if selected { 13 } else { 4 });
    let text = gdi.system_color(if state & 6 != 0 {
        17
    } else if selected {
        14
    } else {
        7
    });
    let dc = gdi.dc_mut(dc)?;
    dc.bk_color = background;
    dc.text_color = text;
    Some(saved)
}

fn prepare_paint(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    let shell = &ctx.kernel.gdi.shell_menus;
    let t = shell.tracking.as_ref().unwrap();
    let owner = t.owner;
    if ctx.kernel.window_procs.get(&owner).copied().unwrap_or(0) == 0 {
        return Ok(None);
    }
    let layouts = shell.popup_layouts(
        ctx.kernel.framebuffer.width as i32,
        ctx.kernel.framebuffer.height as i32,
        &ctx.kernel.menu_items,
    );
    let pixels = |layout: &pocket_kernel::shell_menu::PopupLayout| {
        u64::from(layout.width.max(0) as u32) * u64::from(layout.height.max(0) as u32)
    };
    let required_pixels = layouts.iter().map(pixels).sum::<u64>();
    let max_pixels = pocket_kernel::shell_menu::MAX_POPUP_PIXELS;
    if layouts.len() > 16 || required_pixels > max_pixels {
        ctx.kernel.gdi.shell_menus.tracking.as_mut().unwrap().result = Some(0);
        set_thread_error(ctx, 8);
        return Ok(None);
    }
    let measure = layouts.iter().find_map(|layout| {
        ctx.kernel
            .menu_items
            .get(&layout.menu)?
            .iter()
            .enumerate()
            .find(|(index, item)| {
                item.kind & 0x100 != 0 && !shell.measurements.contains_key(&(layout.menu, *index))
            })
            .map(|(index, item)| (layout.menu, index, item.clone()))
    });
    if let Some((menu, index, item)) = measure {
        let pointer = scratch(ctx)?;
        if pointer == 0 {
            return Ok(None);
        }
        let fields: [u32; 6] = [1, 0, item.id, 64, 20, item.data];
        let bytes: Vec<_> = fields.into_iter().flat_map(u32::to_le_bytes).collect();
        ctx.cpu.write_mem(pointer, &bytes)?;
        return callback(ctx, 0x2c, 0, pointer, MenuCallback::Measure { menu, index }).map(Some);
    }
    let snapshots: Vec<_> = layouts
        .into_iter()
        .map(|layout| {
            let items = ctx
                .kernel
                .menu_items
                .get(&layout.menu)
                .cloned()
                .unwrap_or_default();
            let states: Vec<_> = items
                .iter()
                .map(|item| {
                    ctx.kernel
                        .menus
                        .get(&layout.menu)
                        .and_then(|m| m.get(&item.id))
                        .copied()
                        .unwrap_or(0)
                })
                .collect();
            (layout, items, states)
        })
        .collect();
    let old = std::mem::take(
        &mut ctx
            .kernel
            .gdi
            .shell_menus
            .tracking
            .as_mut()
            .unwrap()
            .drawing
            .paints,
    );
    let mut spare_slots = 16 - snapshots.len();
    let mut spare_pixels = max_pixels - required_pixels;
    for p in old {
        let current = snapshots.iter().any(|(layout, items, states)| {
            p.layout == *layout && p.items == *items && p.states == *states
        });
        let fallback = !current
            && spare_slots != 0
            && pixels(&p.layout) <= spare_pixels
            && snapshots
                .iter()
                .any(|(layout, items, _)| p.covers(layout, items));
        if fallback {
            spare_slots -= 1;
            spare_pixels -= pixels(&p.layout);
        }
        if current || fallback {
            ctx.kernel
                .gdi
                .shell_menus
                .tracking
                .as_mut()
                .unwrap()
                .drawing
                .paints
                .push(p);
        } else {
            ctx.kernel.gdi.delete(p.dc);
            ctx.kernel.gdi.delete(p.bitmap);
        }
    }
    for (layout, items, states) in snapshots {
        if ctx
            .kernel
            .gdi
            .shell_menus
            .tracking
            .as_ref()
            .unwrap()
            .drawing
            .paints
            .iter()
            .any(|p| p.layout == layout && p.items == items && p.states == states)
        {
            continue;
        }
        let dc = ctx.kernel.gdi.create_memory_dc();
        let bitmap = ctx
            .kernel
            .gdi
            .create_compatible_bitmap(layout.width as u32, layout.height as u32);
        ctx.kernel.gdi.select_into(dc, bitmap);
        let color = colorref_to_rgb565(ctx.kernel.gdi.system_color(4));
        let bm = ctx.kernel.gdi.bitmap_mut(bitmap).unwrap();
        Surface::Bitmap(bm).fill_rect(0, 0, layout.width, layout.height, color);
        ctx.kernel
            .gdi
            .shell_menus
            .tracking
            .as_mut()
            .unwrap()
            .drawing
            .paints
            .push(MenuPaint {
                layout,
                items,
                states,
                dc,
                bitmap,
                next: 0,
                ready: false,
            });
    }
    loop {
        let paints = &mut ctx
            .kernel
            .gdi
            .shell_menus
            .tracking
            .as_mut()
            .unwrap()
            .drawing
            .paints;
        let Some(p) = paints.iter_mut().find(|p| !p.ready) else {
            return Ok(None);
        };
        let Some(&(index, r)) = p.layout.rows.get(p.next) else {
            let (menu, bitmap) = (p.layout.menu, p.bitmap);
            p.ready = true;
            if let Some(previous) = paints.iter().position(|paint| {
                paint.ready && paint.layout.menu == menu && paint.bitmap != bitmap
            }) {
                let retired = paints.swap_remove(previous);
                ctx.kernel.gdi.delete(retired.dc);
                ctx.kernel.gdi.delete(retired.bitmap);
            }
            ctx.kernel.framebuffer.mark_dirty();
            continue;
        };
        p.next += 1;
        let item = &p.items[index];
        if item.kind & 0x100 == 0 {
            continue;
        }
        let state = u32::from(index == p.layout.selected)
            | if p.states[index] & 3 != 0 { 4 } else { 0 }
            | (p.states[index] & 8);
        let fields: [u32; 12] = [
            1,
            0,
            item.id,
            1,
            state,
            p.layout.menu,
            p.dc,
            (r[0] - p.layout.left) as u32,
            (r[1] - p.layout.top) as u32,
            (r[2] - p.layout.left) as u32,
            (r[3] - p.layout.top) as u32,
            item.data,
        ];
        let dc = p.dc;
        let pointer = scratch(ctx)?;
        if pointer == 0 {
            return Ok(None);
        }
        let bytes: Vec<_> = fields.into_iter().flat_map(u32::to_le_bytes).collect();
        ctx.cpu.write_mem(pointer, &bytes)?;
        let saved = save_menu_draw_dc(&mut ctx.kernel.gdi, dc, state).unwrap_or(0);
        return callback(ctx, 0x2b, 0, pointer, MenuCallback::Draw { dc, saved }).map(Some);
    }
}

pub(super) fn track(ctx: &mut CallCtx<'_>, ex: bool) -> Result<DispatchOutcome, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let thunk = ctx.thunk.thunk_va;
    let thread = ctx.kernel.current_thread;
    if let Some(t) = ctx.kernel.gdi.shell_menus.tracking.as_mut() {
        if t.thread != thread || t.thunk != thunk || t.frame.sp != sp {
            set_thread_error(ctx, 1446);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let pending = t.drawing.callback.take();
        t.callback = false;
        let pointer = t.drawing.scratch;
        if let Some(MenuCallback::Measure { menu, index }) = pending {
            let width = ctx
                .cpu
                .read_u32_le(pointer + 12)?
                .clamp(1, ctx.kernel.framebuffer.width.max(1));
            let height = ctx
                .cpu
                .read_u32_le(pointer + 16)?
                .clamp(1, ctx.kernel.framebuffer.height.max(1));
            ctx.kernel
                .gdi
                .shell_menus
                .measurements
                .insert((menu, index), (width, height));
        }
        if let Some(MenuCallback::Draw { dc, saved }) = pending {
            if saved != 0 {
                ctx.kernel.gdi.restore_dc(dc, saved as i32);
            }
        }
        if pending.is_some() {
            let module = guest_callbacks::owner(ctx, WINCE.continue_name)?;
            let callback_frame = Frame::enter(ctx, WINCE, module)?;
            let argument = callback_frame.arg(ctx, 0)?;
            callback_frame.finish(ctx, 0)?;
            ctx.cpu.write_reg(ArmReg::R0, argument)?;
            ctx.kernel
                .gdi
                .shell_menus
                .tracking
                .as_mut()
                .unwrap()
                .drawing
                .scratch = 0;
        }
    } else {
        let menu = ctx.arg_u32(0)?;
        let flags = ctx.arg_u32(1)?;
        let x = ctx.arg_u32(2)? as i32;
        let y = ctx.arg_u32(3)? as i32;
        let owner = ctx.arg_u32(if ex { 4 } else { 5 })?;
        if !ctx.kernel.menu_items.contains_key(&menu) || !window_is_visible(ctx.kernel, owner) {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let frame = GuestCallFrame {
            args: [menu, flags, x as u32, y as u32],
            sp,
            lr: ctx.cpu.read_reg(ArmReg::Lr)?,
        };
        let proc = ctx.kernel.window_procs.get(&owner).copied().unwrap_or(0);
        ctx.kernel.gdi.shell_menus.begin_tracking(
            TrackingMenu {
                thread,
                thunk,
                frame,
                owner,
                flags,
                point: (x, y),
                result: None,
                callback: false,
                drawing: Default::default(),
            },
            menu,
        );

        system_sound::play_event(
            ctx.kernel,
            pocket_kernel::system_sound::SystemEvent::MenuPopup,
        );
        ctx.kernel.framebuffer.mark_dirty();
        if proc != 0 && flags & 0x80 == 0 {
            return callback(ctx, 0x117, menu, 0, MenuCallback::Initialize);
        }
    }
    if let Some(outcome) = finish(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = prepare_paint(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = finish(ctx)? {
        return Ok(outcome);
    }
    while let Some(event) = take_pending_input(ctx) {
        update_key_state(ctx, event);
        let action = ctx.kernel.gdi.shell_menus.input(
            TRACKING_HANDLE,
            event,
            ctx.kernel.framebuffer.width as i32,
            ctx.kernel.framebuffer.height as i32,
            &ctx.kernel.menu_items,
            &ctx.kernel.menus,
            &ctx.kernel.gdi.shell_toolbars,
        );
        ctx.kernel.framebuffer.mark_dirty();
        match action {
            Some(Action::Command(_, id)) => {
                system_sound::play_event(
                    ctx.kernel,
                    pocket_kernel::system_sound::SystemEvent::MenuSelect,
                );
                ctx.kernel.gdi.shell_menus.tracking.as_mut().unwrap().result = Some(id)
            }
            Some(Action::Open(owner, menu)) => {
                system_sound::play_event(
                    ctx.kernel,
                    pocket_kernel::system_sound::SystemEvent::MenuPopup,
                );
                if ctx.kernel.window_procs.get(&owner).copied().unwrap_or(0) != 0
                    && ctx.kernel.gdi.shell_menus.tracking.as_ref().unwrap().flags & 0x80 == 0
                {
                    return callback(ctx, 0x117, menu, 0, MenuCallback::Initialize);
                }
            }
            _ => {}
        }
        if ctx
            .kernel
            .gdi
            .shell_menus
            .tracking
            .as_ref()
            .unwrap()
            .result
            .is_some()
        {
            break;
        }
    }
    if let Some(outcome) = finish(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = prepare_paint(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = wait_display_until(
        ctx,
        std::time::Instant::now() + std::time::Duration::from_millis(1),
    )? {
        return Ok(outcome);
    }
    Ok(DispatchOutcome::JumpTo(thunk))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_draw_menu_dc_uses_each_item_palette_and_restores_its_state() {
        let mut gdi = pocket_kernel::gdi::GdiState::new();
        let dc = gdi.create_memory_dc();
        for (state, background, text) in [(1, 13, 14), (0, 4, 7), (4, 4, 17)] {
            let saved = save_menu_draw_dc(&mut gdi, dc, state).unwrap();
            let item = gdi.dc(dc).unwrap();
            assert_eq!(item.bk_color, sys_color(background));
            assert_eq!(item.text_color, sys_color(text));
            assert!(!item.bk_transparent);
            assert!(gdi.restore_dc(dc, saved as i32));
            assert_eq!(gdi.dc(dc).unwrap().bk_color, sys_color(5));
            assert_eq!(gdi.dc(dc).unwrap().text_color, sys_color(7));
        }
    }
}
