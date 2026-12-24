//! Classic controls, notifications, owner draw and stateful control messages.

use super::*;

/// Handle a message addressed to the status bar control.
///
/// Returns `None` for messages we don't model, so the caller can fall
/// through to its default handling. The control is a *real* window on a
/// device, so none of these may reach the application's WndProc.
pub(super) fn status_bar_message(
    ctx: &mut CallCtx<'_>,
    message: u32,
    wparam: u32,
    lparam: u32,
) -> Result<Option<u32>, KernelError> {
    match message {
        sb::SETPARTS => {
            // wParam = part count, lParam = array of right-hand edges.
            let count = (wparam as usize).min(256);
            let mut edges = Vec::with_capacity(count);
            for i in 0..count {
                let addr = lparam.wrapping_add((i * 4) as u32);
                edges.push(ctx.cpu.read_u32_le(addr).unwrap_or(0) as i32);
            }
            log::debug!("SB_SETPARTS({count}) edges={edges:?}");
            let bar = ctx.kernel.status_bar.get_or_insert_with(Default::default);
            bar.set_parts(edges);
            Ok(Some(1))
        }
        sb::SETTEXTW | sb::SETTEXTA => {
            // The low byte of wParam is the part index; the high byte
            // carries drawing style flags (SBT_OWNERDRAW etc.) we don't
            // model. lParam may be NULL to clear the part.
            let part = (wparam & 0xff) as usize;
            const MAX_PART_TEXT: u32 = 256;
            let text = if lparam == 0 {
                String::new()
            } else if message == sb::SETTEXTW {
                String::from_utf16_lossy(&read_wstr(ctx, lparam, MAX_PART_TEXT)?)
            } else {
                read_cstr_string(ctx, lparam, MAX_PART_TEXT)?
            };
            log::debug!("SB_SETTEXT(part={part}) {text:?}");
            let bar = ctx.kernel.status_bar.get_or_insert_with(Default::default);
            bar.set_part_text(part, text);
            // The control repaints itself; the app never invalidates it.
            repaint_status_bar(ctx);
            Ok(Some(1))
        }
        sb::GETPARTS => {
            let bar = match ctx.kernel.status_bar.as_ref() {
                Some(b) => b,
                None => return Ok(Some(0)),
            };
            let have = bar.part_edges.len();
            let want = (wparam as usize).min(have);
            let edges: Vec<i32> = bar.part_edges[..want].to_vec();
            if lparam != 0 {
                for (i, edge) in edges.iter().enumerate() {
                    let addr = lparam.wrapping_add((i * 4) as u32);
                    ctx.cpu.write_mem(addr, &edge.to_le_bytes())?;
                }
            }
            Ok(Some(have as u32))
        }
        sb::GETTEXTW | sb::GETTEXTA => {
            let part = (wparam & 0xff) as usize;
            let text = ctx
                .kernel
                .status_bar
                .as_ref()
                .and_then(|b| b.part_text.get(part))
                .cloned()
                .unwrap_or_default();
            if lparam != 0 {
                if message == sb::GETTEXTW {
                    let mut buf: Vec<u8> =
                        text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
                    buf.extend_from_slice(&[0, 0]);
                    ctx.cpu.write_mem(lparam, &buf)?;
                } else {
                    let mut buf: Vec<u8> = text.bytes().collect();
                    buf.push(0);
                    ctx.cpu.write_mem(lparam, &buf)?;
                }
            }
            // LOWORD = length; HIWORD = drawing style (0 = plain).
            Ok(Some(text.chars().count() as u32 & 0xffff))
        }
        // SB_SIMPLE toggles between the multi-part and single-part
        // views. We always render the parts we were given, so just
        // acknowledge it.
        sb::SIMPLE => Ok(Some(1)),
        _ => Ok(None),
    }
}

/// Repaint the status bar strip straight into the framebuffer.
///
/// On a device the control owns those pixels and invalidates itself
/// when its text changes; the application never repaints it, so waiting
/// for the guest's next `WM_PAINT` would leave the bar blank (and the
/// guest's own paint would overdraw it anyway).
pub(super) fn repaint_status_bar(ctx: &mut CallCtx<'_>) {
    let Some(bar) = ctx.kernel.status_bar.clone() else {
        return;
    };
    let Ok(frame) = ctx
        .kernel
        .framebuffer
        .cpu_mut()
        .map_err(|error| log::error!("GDI repaint access: {error}"))
    else {
        return;
    };
    let mut surf = Surface::Screen(frame);
    bar.render(&mut surf);
    ctx.kernel.framebuffer.mark_dirty();
}

/// Repaint every built-in control over whatever the guest just drew.
///
/// Same reasoning as [`repaint_status_bar`]: the controls are sibling
/// windows that paint *after* the parent has filled its client area, so
/// an application that fills the whole client rect on `WM_PAINT` — which
/// is exactly what CERF BlankApp does — would otherwise erase them.
pub(crate) fn repaint_controls(ctx: &mut CallCtx<'_>) {
    ctx.kernel.refresh_control_visibility();
    // Registered startup windows can survive for the entire game while
    // hidden. Acquiring CPU pixels for their empty repaint would invalidate
    // the latest EGL image even though render_with_images paints nothing.
    if !ctx.kernel.controls.has_visible_content() {
        return;
    }
    if ctx.kernel.window_aux.classic.enabled {
        // Classic windows and modal controls already belong to the shared
        // presentation compositor. Painting them into the guest screen leaves
        // closed dialogs burned underneath later windows (IE Browse/Open).
        ctx.kernel.composite_controls();
        return;
    }
    let controls = ctx.kernel.controls.clone();
    let Ok(frame) = ctx
        .kernel
        .framebuffer
        .cpu_mut()
        .map_err(|error| log::error!("GDI repaint access: {error}"))
    else {
        return;
    };
    let mut surf = Surface::Screen(frame);
    controls.render_with_images(&mut surf, &ctx.kernel.gdi);
    ctx.kernel.framebuffer.mark_dirty();
}

/// Initial list-view data surface used by CoPilot's startup menu. Keep
/// guest row data and indices; never manufacture menu labels or actions.
pub(super) fn list_view_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = match message {
        0x100e => return list_item_rect(ctx, hwnd, message, wp, lp),
        0x1000 | 0x1023 => {
            let c = ctx.kernel.controls.get(hwnd).unwrap();
            if message == 0x1000 {
                c.list_background
            } else {
                c.list_text_color
            }
        }
        0x1001 | 0x1024 => {
            let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
            if message == 0x1001 {
                c.list_background = lp;
            } else {
                c.list_text_color = lp;
            }
            repaint_controls(ctx);
            1
        }
        0x1035 => return list_set_spacing(ctx, hwnd, message, wp, lp),
        0x100f | 0x1031 => return list_position_item(ctx, hwnd, message, wp, lp),
        0x1010 => return list_get_position(ctx, hwnd, message, wp, lp),
        0x1040 => return list_approximate_view_rect(ctx, hwnd, message, wp, lp),
        0x1012 => return list_hit_test(ctx, hwnd, message, wp, lp),
        0x1003 => return list_set_image_list(ctx, hwnd, message, wp, lp),
        0x1002 => ctx
            .kernel
            .controls
            .get(hwnd)
            .unwrap()
            .list_image_lists
            .get(wp as usize)
            .copied()
            .unwrap_or(0),
        0x1014 => return list_scroll(ctx, hwnd, message, wp, lp),
        0x1013 => {
            let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
            if wp as usize >= c.list_items.len() {
                return Ok(0);
            }
            c.list_ensure_visible(wp as usize);
            repaint_controls(ctx);
            1
        }
        0x1004 => ctx.kernel.controls.get(hwnd).unwrap().list_items.len() as u32,
        0x1005 | 0x104b | 0x102d | 0x1073 => return list_get_item(ctx, hwnd, message, wp, lp),
        0x102e | 0x1074 => return list_set_item_text(ctx, hwnd, message, wp, lp),
        0x1007 | 0x104d | 0x1006 | 0x104c => return list_write_item(ctx, hwnd, message, wp, lp),
        0x1008 => return list_delete_item(ctx, hwnd, message, wp),
        0x1009 => return list_clear_items(ctx, hwnd, message, wp),
        0x100c => return list_next_item(ctx, hwnd, message, wp, lp),
        0x1042 => ctx
            .kernel
            .controls
            .get(hwnd)
            .unwrap()
            .list_selection_mark()
            .map_or(u32::MAX, |i| i as u32),
        0x1043 => ctx
            .kernel
            .controls
            .get_mut(hwnd)
            .unwrap()
            .set_list_selection_mark((lp != u32::MAX).then_some(lp as usize))
            .map_or(u32::MAX, |i| i as u32),
        0x102b => return list_set_item_state(ctx, hwnd, message, wp, lp),
        0x102c => {
            ctx.kernel
                .controls
                .get(hwnd)
                .unwrap()
                .list_item_state(wp as usize)
                & lp
        }
        0x1032 => {
            let c = ctx.kernel.controls.get(hwnd).unwrap();
            (0..c.list_items.len())
                .filter(|&i| c.list_item_state(i) & 2 != 0)
                .count() as u32
        }
        0x101b | 0x1061 | 0x101a | 0x1060 => return list_write_column(ctx, hwnd, message, wp, lp),
        0x101c | 0x101d | 0x101e => return list_column_width_or_delete(ctx, hwnd, message, wp, lp),
        _ => 0,
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn finish_list(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    result: u32,
) -> Result<u32, KernelError> {
    if matches!(
        message,
        0x1007 | 0x104d | 0x1006 | 0x104c | 0x1008 | 0x1009 | 0x102b | 0x102e | 0x1074
    ) {
        repaint_controls(ctx);
    }
    if matches!(message, 0x1007 | 0x104d) && result != u32::MAX {
        for m in &mut ctx.kernel.posted_messages {
            if m.0 == hwnd && m.1 == LIST_SELECTION_NOTIFY && m.2 >= result {
                m.2 = m.2.saturating_add(1);
            }
        }
    } else if message == 0x1008 && result != 0 {
        ctx.kernel
            .posted_messages
            .retain(|m| !(m.0 == hwnd && m.1 == LIST_SELECTION_NOTIFY && m.2 == wp));
        for m in &mut ctx.kernel.posted_messages {
            if m.0 == hwnd && m.1 == LIST_SELECTION_NOTIFY && m.2 > wp {
                m.2 -= 1;
            }
        }
    } else if message == 0x1009 {
        ctx.kernel
            .posted_messages
            .retain(|m| !(m.0 == hwnd && m.1 == LIST_SELECTION_NOTIFY));
    }
    queue_list_selection_changes(ctx.kernel);
    Ok(result)
}

fn list_item_rect(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        // LVM_GETITEMRECT: RECT.left is the requested LVIR_* part on
        // entry. Native custom-draw handlers use these local bounds.
        let part = ctx.cpu.read_u32_le(lp)?;
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        if wp as usize >= c.list_items.len() || part > 3 {
            return Ok(0);
        }
        let (x, y) = c.list_item_position(wp as usize);
        let y = y.saturating_sub(c.list_scroll_y);
        let (_, iw, ih) = c.list_image_list();
        let (width, height) = c.list_item_size();
        let mut rect = [x, y, x.saturating_add(width), y.saturating_add(height)];
        if part == 1 {
            rect[0] = x.saturating_add(if c.list_icon_view() {
                (width - iw as i32) / 2
            } else {
                2
            });
            rect[1] = y.saturating_add(if c.list_icon_view() {
                2
            } else {
                (height - ih as i32) / 2
            });
            rect[2] = rect[0].saturating_add(iw as i32);
            rect[3] = rect[1].saturating_add(ih as i32);
        } else if part == 2 {
            if c.list_icon_view() {
                rect[1] = y.saturating_add(ih as i32 + 5);
            } else {
                rect[0] = x.saturating_add(iw as i32 + 5);
            }
        }
        ctx.cpu.write_mem(
            lp,
            &rect
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        1
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_set_spacing(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        let old = c.list_spacing;
        c.list_spacing = if lp == u32::MAX {
            (75, 75)
        } else {
            ((lp & 0xffff).max(4) as i32, (lp >> 16).max(4) as i32)
        };
        repaint_controls(ctx);
        (old.0 as u32 & 0xffff) | ((old.1 as u32) << 16)
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_position_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        if wp as usize >= c.list_items.len() || c.style & 3 == 1 || c.style & 3 == 3 {
            return Ok(0);
        }
        let point = if message == 0x100f {
            (lp as u16 as i16 as i32, (lp >> 16) as u16 as i16 as i32)
        } else {
            (
                ctx.cpu.read_u32_le(lp)? as i32,
                ctx.cpu.read_u32_le(lp + 4)? as i32,
            )
        };
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        c.list_positions.resize(c.list_items.len(), None);
        c.list_positions[wp as usize] = Some(point);
        repaint_controls(ctx);
        1
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_get_position(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        if wp as usize >= c.list_items.len() {
            return Ok(0);
        }
        let (x, y) = c.list_item_position(wp as usize);
        ctx.cpu.write_mem(lp, &x.to_le_bytes())?;
        ctx.cpu.write_mem(lp + 4, &y.to_le_bytes())?;
        1
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_approximate_view_rect(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        let count = if wp == u32::MAX {
            c.list_items.len() as u64
        } else {
            u64::from(wp)
        }
        .min(65535);
        let width = if lp as u16 == u16::MAX {
            c.w.max(1)
        } else {
            i32::from(lp as u16).max(1)
        };
        let (w, h) = if c.list_icon_view() {
            let (cell_width, cell_height) = c.list_icon_cell();
            let columns = (width / cell_width.max(4)).max(1) as u64;
            (
                count.min(columns) * cell_width as u64,
                count.div_ceil(columns) * cell_height as u64,
            )
        } else {
            (width as u64, count * c.list_row_height() as u64)
        };
        (w.min(65535) as u32) | ((h.min(65535) as u32) << 16)
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_hit_test(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let x = ctx.cpu.read_u32_le(lp)? as i32;
        let y = ctx.cpu.read_u32_le(lp + 4)? as i32;
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        let index = c.list_item_at_point(x, y);
        ctx.cpu.write_mem(
            lp + 8,
            &(if index.is_some() { 0x0eu32 } else { 1 }).to_le_bytes(),
        )?;
        ctx.cpu
            .write_mem(lp + 12, &index.map_or(u32::MAX, |i| i as u32).to_le_bytes())?;
        index.map_or(u32::MAX, |i| i as u32)
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_set_image_list(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        if wp > 2 {
            return Ok(0);
        }
        let size = ctx
            .kernel
            .gdi
            .image_lists
            .get(&lp)
            .map(|l| (l.width, l.height));
        if lp != 0 && size.is_none() {
            return Ok(0);
        }
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        let slot = wp as usize;
        let old = c.list_image_lists[slot];
        c.list_image_lists[slot] = lp;
        c.list_image_sizes[slot] = size.unwrap_or((0, 0));
        repaint_controls(ctx);
        old
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_scroll(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        let max = c
            .list_content_height()
            .saturating_sub(c.h - c.list_header_height())
            .max(0);
        c.list_scroll_y =
            (i64::from(c.list_scroll_y) + i64::from(lp as i32)).clamp(0, i64::from(max)) as i32;
        repaint_controls(ctx);
        1
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_get_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        // MFC GetItemData uses LVIF_PARAM; returning zero without writing
        // LVITEM.lParam leaves Navigator's selected state/city unresolved.
        if !crate::guest_memory::access(ctx, lp, 36, Prot::READ)? {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(0);
        }
        let bytes = ctx.cpu.read_mem(lp, 36)?;
        let field = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        let text_only = message == 0x102d || message == 0x1073;
        let index = if text_only { wp } else { field(4) };
        let Some((_, param)) = ctx
            .kernel
            .controls
            .get(hwnd)
            .unwrap()
            .list_items
            .get(index as usize)
            .cloned()
        else {
            return Ok(0);
        };
        let text = ctx
            .kernel
            .controls
            .get(hwnd)
            .unwrap()
            .list_text(index as usize, field(8))
            .to_owned();
        let mask = if text_only { 1 } else { field(0) };
        let unicode = matches!(message, 0x104b | 0x1073);
        let count = field(24).min(0x10000);
        if (!text_only
            && mask & 0x0e != 0
            && !crate::guest_memory::access(ctx, lp, 36, Prot::WRITE)?)
            || (mask & 1 != 0
                && field(20) != 0
                && count != 0
                && !crate::guest_memory::access(
                    ctx,
                    field(20),
                    count * if unicode { 2 } else { 1 },
                    Prot::WRITE,
                )?)
        {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(0);
        }
        if !text_only && mask & 8 != 0 {
            let state = ctx
                .kernel
                .controls
                .get(hwnd)
                .unwrap()
                .list_item_state(index as usize)
                & field(16);
            ctx.cpu.write_mem(lp + 12, &state.to_le_bytes())?;
        }
        let mut written = 0;
        if mask & 1 != 0 && field(20) != 0 && field(24) > 0 {
            let capacity = field(24).min(0x10000) as usize;
            let (value, units) = control_items::item_text(&text, capacity, unicode);
            written = units;
            ctx.cpu.write_mem(field(20), &value)?;
        }
        if mask & 2 != 0 {
            let image = ctx
                .kernel
                .controls
                .get(hwnd)
                .unwrap()
                .list_images
                .get(index as usize)
                .copied()
                .unwrap_or(-1);
            ctx.cpu.write_mem(lp + 28, &image.to_le_bytes())?;
        }
        if mask & 4 != 0 {
            ctx.cpu.write_mem(lp + 32, &param.to_le_bytes())?;
        }

        if text_only {
            written
        } else {
            1
        }
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_set_item_text(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        // LVM_SETITEMTEXTA/W takes the row in wParam, independently
        // of LVITEM.iItem and LVITEM.mask.
        let index = wp as usize;
        if lp == 0 || index >= ctx.kernel.controls.get(hwnd).unwrap().list_items.len() {
            return Ok(0);
        }
        let subitem = ctx.cpu.read_u32_le(lp + 8)?;
        let ptr = ctx.cpu.read_u32_le(lp + 20)?;
        let text = if ptr == 0 {
            String::new()
        } else if ptr == u32::MAX {
            return Ok(0);
        } else if message == 0x1074 {
            String::from_utf16_lossy(&read_wstr(ctx, ptr, 1024)?)
        } else {
            read_cstr_string(ctx, ptr, 1024)?
        };
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        let changed = c.set_list_text(index, subitem, text);
        if changed {
            c.list_cached_text
                .resize_with(c.list_items.len(), Default::default);
            c.list_cached_text[index].insert(subitem);
        }
        u32::from(changed)
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_write_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        // insert/set LVITEMA/W
        let data = ctx.cpu.read_mem(lp, 36)?;
        let field = |offset| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        let mask = field(0);
        let index = field(4) as usize;
        let subitem = field(8);
        let insert = matches!(message, 0x1007 | 0x104d);
        if insert && subitem != 0 {
            return Ok(u32::MAX);
        }
        let text_callback = mask & 1 != 0 && field(20) == u32::MAX;
        let image_callback = mask & 2 != 0 && field(28) == u32::MAX;
        let text = if mask & 1 != 0 && field(20) != 0 && !text_callback {
            if message == 0x104d || message == 0x104c {
                String::from_utf16_lossy(&read_wstr(ctx, field(20), 1024)?)
            } else {
                read_cstr_string(ctx, field(20), 1024)?
            }
        } else {
            String::new()
        };
        let control = ctx.kernel.controls.get_mut(hwnd).unwrap();
        let item_count = control.list_items.len();
        if insert {
            let index = index.min(control.list_items.len());
            control
                .list_subitems
                .resize_with(control.list_items.len(), Default::default);
            control.list_subitems.insert(index, Default::default());
            control
                .list_cached_text
                .resize_with(control.list_items.len(), Default::default);
            control.list_cached_text.insert(index, Default::default());
            control
                .list_positions
                .resize(control.list_items.len(), None);
            control.list_positions.insert(index, None);
            control.list_images.resize(control.list_items.len(), -1);
            control.list_states.resize(control.list_items.len(), 0);
            control
                .list_text_callbacks
                .resize(control.list_items.len(), false);
            control
                .list_image_callbacks
                .resize(control.list_items.len(), false);
            control.list_states.insert(index, 0);
            control.list_text_callbacks.insert(index, text_callback);
            control.list_image_callbacks.insert(index, image_callback);
            control
                .list_images
                .insert(index, if mask & 2 != 0 { field(28) as i32 } else { -1 });
            control.list_inserted(index);
            control.list_items.insert(index, (text, field(32)));
            if mask & 8 != 0 {
                control.set_list_item_state(index, field(12), field(16));
            }
            index as u32
        } else if subitem != 0 {
            let changed = mask & 1 != 0 && control.set_list_text(index, subitem, text);
            if changed {
                control
                    .list_cached_text
                    .resize_with(item_count, Default::default);
                if text_callback {
                    control.list_cached_text[index].remove(&subitem);
                } else {
                    control.list_cached_text[index].insert(subitem);
                }
            }
            u32::from(changed)
        } else if let Some(item) = control.list_items.get_mut(index) {
            if mask & 1 != 0 {
                item.0 = text;
                control.list_text_callbacks.resize(item_count, false);
                control.list_text_callbacks[index] = text_callback;
                control
                    .list_cached_text
                    .resize_with(item_count, Default::default);
                control.list_cached_text[index].remove(&0);
            }
            if mask & 4 != 0 {
                item.1 = field(32);
            }
            if mask & 2 != 0 {
                control.list_images.resize(control.list_items.len(), -1);
                control.list_images[index] = field(28) as i32;
                control
                    .list_image_callbacks
                    .resize(control.list_items.len(), false);
                control.list_image_callbacks[index] = image_callback;
            }
            if mask & 8 != 0 {
                control.set_list_item_state(index, field(12), field(16));
            }
            1
        } else {
            0
        }
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_delete_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        if (wp as usize) < c.list_items.len() {
            c.list_deleted(wp as usize);
            c.list_items.remove(wp as usize);
            if (wp as usize) < c.list_subitems.len() {
                c.list_subitems.remove(wp as usize);
            }
            if (wp as usize) < c.list_positions.len() {
                c.list_positions.remove(wp as usize);
            }
            if (wp as usize) < c.list_images.len() {
                c.list_images.remove(wp as usize);
            }
            if (wp as usize) < c.list_states.len() {
                c.list_states.remove(wp as usize);
            }
            if (wp as usize) < c.list_text_callbacks.len() {
                c.list_text_callbacks.remove(wp as usize);
            }
            if (wp as usize) < c.list_cached_text.len() {
                c.list_cached_text.remove(wp as usize);
            }
            if (wp as usize) < c.list_image_callbacks.len() {
                c.list_image_callbacks.remove(wp as usize);
            }
            c.clamp_list_scroll();
            1
        } else {
            0
        }
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_clear_items(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        c.clear_list_selection();
        c.list_items.clear();
        c.list_subitems.clear();
        c.list_images.clear();
        c.list_states.clear();
        c.list_text_callbacks.clear();
        c.list_cached_text.clear();
        c.list_image_callbacks.clear();
        c.list_positions.clear();
        c.list_scroll_y = 0;
        c.list_selected = None;
        1
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_next_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        // LVM_GETNEXTITEM excludes the starting item. In particular,
        // repeatedly returning the selected item prevents enumeration
        // loops from ever reaching their -1 terminator.
        let start = if wp == u32::MAX {
            0
        } else {
            wp.saturating_add(1) as usize
        };
        let state = lp & 0xf;
        (start..c.list_items.len())
            .find(|i| {
                let actual = c.list_item_state(*i);
                actual & state == state
            })
            .map_or(u32::MAX, |i| i as u32)
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_set_item_state(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let state = ctx.cpu.read_u32_le(lp + 12)?;
        let mask = ctx.cpu.read_u32_le(lp + 16)?;
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        if wp == u32::MAX {
            c.set_all_list_item_states(state, mask);
            1
        } else {
            u32::from(c.set_list_item_state(wp as usize, state, mask))
        }
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_write_column(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        // LVCOLUMN has the same first six fields for ANSI and Unicode.
        let insert = matches!(message, 0x101b | 0x1061);
        if lp == 0 || ctx.cpu.check_guest_access(lp, 24, Prot::READ).is_err() {
            return Ok(if insert { u32::MAX } else { 0 });
        }
        let fields = ctx.cpu.read_mem(lp, 24)?;
        let field = |i| u32::from_le_bytes(fields[i..i + 4].try_into().unwrap());
        let mask = field(0);
        let title = if mask & 4 != 0 && field(12) != 0 {
            if matches!(message, 0x1060 | 0x1061) {
                String::from_utf16_lossy(&read_wstr(ctx, field(12), 1024)?)
            } else {
                read_cstr_string(ctx, field(12), 1024)?
            }
        } else {
            String::new()
        };
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        let index = (wp as usize).min(c.list_report_columns.len());
        if insert {
            c.list_report_columns.insert(
                index,
                pocket_kernel::controls::ListColumn {
                    title: String::new(),
                    width: 80,
                    format: 0,
                    subitem: index as u32,
                },
            );
        }
        let Some(column) = c.list_report_columns.get_mut(index) else {
            return Ok(0);
        };
        if mask & 1 != 0 {
            column.format = field(4);
        }
        if mask & 2 != 0 {
            column.width = (field(8) as i32).max(0);
        }
        if mask & 4 != 0 {
            column.title = title;
        }
        if mask & 8 != 0 {
            column.subitem = field(20);
        }
        repaint_controls(ctx);
        if insert {
            index as u32
        } else {
            1
        }
    };
    finish_list(ctx, hwnd, message, wp, result)
}

fn list_column_width_or_delete(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wp: u32,
    lp: u32,
) -> Result<u32, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        let index = wp as usize;
        let Some(column) = c.list_report_columns.get_mut(index) else {
            return Ok(0);
        };
        if message == 0x101d {
            return Ok(column.width as u32);
        }
        if message == 0x101c {
            c.list_report_columns.remove(index);
        } else {
            let width = lp as i16 as i32;
            if width < 0 {
                return Ok(0);
            }
            column.width = width;
        }
        repaint_controls(ctx);
        1
    };
    finish_list(ctx, hwnd, message, wp, result)
}

/// SS_BITMAP uses the intrinsic image size both at creation and STM_SETIMAGE.
/// SS_REALSIZECONTROL keeps the caller's rectangle; SS_CENTERIMAGE preserves
/// its midpoint when the automatic size is applied.
pub(super) fn size_static_bitmap(kernel: &mut KernelState, hwnd: u32) {
    let Some(c) = kernel.controls.get(hwnd) else {
        return;
    };
    if c.class != ControlClass::Static || c.style & 0x1f != 0x0e || c.style & 0x40 != 0 {
        return;
    }
    let Some((w, h)) = kernel
        .gdi
        .bitmap(c.image)
        .map(|b| (b.width as i32, b.height as i32))
    else {
        return;
    };
    let c = kernel.controls.get_mut(hwnd).unwrap();
    if c.style & 0x200 != 0 {
        c.x += (c.w - w) / 2;
        c.y += (c.h - h) / 2;
    }
    c.w = w;
    c.h = h;
}

pub(super) fn control_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wparam: u32,
    lparam: u32,
) -> Result<u32, KernelError> {
    // Dispatch in registration order. Some(0) is a handled message.
    type Handler = fn(&mut CallCtx<'_>, u32, u32, u32, u32) -> Result<Option<u32>, KernelError>;
    const HANDLERS: &[Handler] = &[
        doc_list::message,
        status_control::message,
        command_bar::message,
        common_controls::message,
        tab_control::message,
        toolbar::message,
        edit_messages::message,
        crate::scroll::control_message,
        progress::message,
    ];
    for handler in HANDLERS {
        if let Some(result) = handler(ctx, hwnd, message, wparam, lparam)? {
            return Ok(result);
        }
    }
    if trackbar::pointer(ctx, hwnd, message, lparam) {
        return Ok(0);
    }
    if let Some(result) = trackbar::message(ctx, hwnd, message, wparam, lparam) {
        return Ok(result);
    }
    if let Some(result) = choice_controls::message(ctx, hwnd, message, wparam, lparam)? {
        return Ok(result);
    }

    if ctx
        .kernel
        .controls
        .get(hwnd)
        .is_some_and(|c| c.class == ControlClass::ListView)
        && message >= 0x1000
    {
        return list_view_message(ctx, hwnd, message, wparam, lparam);
    }
    if matches!(message, 0xF7 | 0x172 | 0x170) {
        let handle = if message == 0x170 { wparam } else { lparam };
        if handle != 0
            && !ctx.kernel.gdi.icons.contains_key(&handle)
            && ctx.kernel.gdi.bitmap(handle).is_none()
        {
            return Ok(0);
        }
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        let old = c.image;
        c.image = handle;
        if message == 0x172 && wparam == 0 {
            size_static_bitmap(ctx.kernel, hwnd);
        }
        repaint_controls(ctx);
        return Ok(old);
    }
    if matches!(message, 0xF6 | 0x173 | 0x171) {
        return Ok(ctx.kernel.controls.get(hwnd).unwrap().image);
    }
    if message == 0x87 {
        return dialog_code(ctx, hwnd, wparam);
    }
    if message == 0x204
        && ctx
            .kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::ListView)
    {
        let (x, y) = (
            lparam as u16 as i16 as i32,
            (lparam >> 16) as u16 as i16 as i32,
        );
        let previous = ctx.kernel.controls.focus;
        if let Some((ox, oy)) = ctx.kernel.window_client_origin(hwnd) {
            ctx.kernel.controls.list_view_right_down(
                ox.saturating_add(x),
                oy.saturating_add(y),
                &ctx.kernel.gdi,
            );
        }
        notify_control_focus_change(ctx.kernel, previous);
        queue_list_selection_changes(ctx.kernel);
        repaint_controls(ctx);
        return Ok(0);
    }
    if matches!(message, 0x201 | 0x202)
        || message == 0x200
            && ctx.kernel.controls.get(hwnd).is_some_and(|c| {
                c.class == ControlClass::Edit
                    || c.has_combo_edit()
                    || c.class == ControlClass::ListView
            })
    {
        if let Some(action) = control_pointer_message(ctx, hwnd, message, wparam, lparam) {
            if let Some(Some(msg)) = control_action_message(ctx, action) {
                if ctx.kernel.posted_messages.len() < 256 {
                    ctx.kernel.posted_messages.push_back(msg);
                }
            }
        }
        return Ok(0);
    }
    if message == WM_KEYDOWN {
        return control_key_down(ctx, hwnd, wparam);
    }
    if message == 0x102
        && ctx
            .kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::Edit || c.has_combo_edit())
    {
        return control_character(ctx, hwnd, wparam);
    }
    control_property(ctx, hwnd, message, wparam, lparam)
}

fn dialog_code(ctx: &mut CallCtx<'_>, hwnd: u32, wparam: u32) -> Result<u32, KernelError> {
    let c = ctx.kernel.controls.get(hwnd).unwrap();
    Ok(match c.class {
        ControlClass::Edit => 0x81 | if c.style & 0x1004 == 0x1004 { 4 } else { 0 },
        ControlClass::Button => match c.style & 0xf {
            0 => 0x2000 | 0x20,     // BS_PUSHBUTTON: DLGC_UNDEFPUSHBUTTON
            1 => 0x2000 | 0x10,     // BS_DEFPUSHBUTTON
            4 | 9 => 0x2000 | 0x40, // BS_(AUTO)RADIOBUTTON
            7 => 0x100,             // BS_GROUPBOX: static decoration
            _ => 0x2000,            // check boxes and other button types
        },
        ControlClass::Static
        | ControlClass::Toolbar
        | ControlClass::ScrollBar
        | ControlClass::Progress
        | ControlClass::Header
        | ControlClass::StatusBar
        | ControlClass::Rebar => 0x100,
        ControlClass::ComboBox => {
            0x81 | if (!c.has_combo_edit() && wparam == 0x0d)
                || (c.choice_open && matches!(wparam, 0x0d | 0x1b))
            {
                4
            } else {
                0
            }
        }
        ControlClass::ListView
        | ControlClass::ListBox
        | ControlClass::TrackBar
        | ControlClass::Tab
        | ControlClass::UpDown
        | ControlClass::TreeView => 0x81,
    })
}

fn control_key_down(ctx: &mut CallCtx<'_>, hwnd: u32, wparam: u32) -> Result<u32, KernelError> {
    let class = ctx.kernel.controls.get(hwnd).map(|c| c.class);
    if class == Some(ControlClass::Edit) {
        let face = pocket_kernel::text::selected(
            &ctx.kernel.gdi,
            ctx.kernel.controls.get(hwnd).unwrap().font,
        );
        let (shift, control) = edit_messages::modifiers(ctx.kernel);
        let child = ctx.kernel.controls.get_mut(hwnd).unwrap();
        if child.enabled {
            let changed = if wparam == 0x2e {
                child.edit_delete(false, face.as_ref())
            } else {
                child.edit_navigate(wparam as u16, shift, control, face.as_ref())
            };
            if changed {
                repaint_controls(ctx);
            }
        }
        return Ok(0);
    }

    if matches!(
        class,
        Some(
            ControlClass::ListView
                | ControlClass::TrackBar
                | ControlClass::Tab
                | ControlClass::ListBox
                | ControlClass::ComboBox
                | ControlClass::Button
        )
    ) {
        let previous = ctx.kernel.controls.focus;
        ctx.kernel.controls.focus = hwnd;
        let (shift, control) = edit_messages::modifiers(ctx.kernel);
        let action = ctx.kernel.controls.key_down_with_modifiers(
            wparam as u16,
            shift,
            control,
            &ctx.kernel.gdi,
        );
        ctx.kernel.controls.focus = previous;
        if let Some(action) = action {
            if let Some(Some(msg)) = control_action_message(ctx, action) {
                if ctx.kernel.posted_messages.len() < 256 {
                    ctx.kernel.posted_messages.push_back(msg);
                }
            }
            repaint_controls(ctx);
        }
    }
    return Ok(0);
}

fn control_character(ctx: &mut CallCtx<'_>, hwnd: u32, wparam: u32) -> Result<u32, KernelError> {
    if let Some(command) = match wparam {
        3 => Some(0x301),
        22 => Some(0x302),
        24 => Some(0x300),
        26 => Some(0x304),
        _ => None,
    } {
        return control_message(ctx, hwnd, command, 0, 0);
    }
    let face =
        pocket_kernel::text::selected(&ctx.kernel.gdi, ctx.kernel.controls.get(hwnd).unwrap().font);
    let child = ctx.kernel.controls.get_mut(hwnd).unwrap();
    if wparam == 1 {
        child.edit.select(&child.text, 0, u32::MAX);
        child.edit_scroll_caret(face.as_ref());
        repaint_controls(ctx);
        return Ok(0);
    }
    let mut changed = false;
    if child.enabled && child.is_text_editable() {
        if wparam == 8 {
            changed = child.edit_delete(true, face.as_ref());
        } else if matches!(wparam, 9 | 13) && child.style & 4 != 0 {
            changed = child.edit.replace(
                &mut child.text,
                if wparam == 9 { "\t" } else { "\r\n" },
                false,
            );
        } else if wparam >= 32 {
            if let Some(ch) = char::from_u32(wparam) {
                changed = child.edit.replace(&mut child.text, &ch.to_string(), false);
            }
        }
    }
    if changed {
        if child.has_combo_edit() {
            child.list_selected = None;
        }
        child.edit_scroll_caret(face.as_ref());
        repaint_controls(ctx);
    }
    return Ok(0);
}

fn control_property(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
    wparam: u32,
    lparam: u32,
) -> Result<u32, KernelError> {
    const WM_SETTEXT: u32 = 0x000C;
    const WM_GETTEXT: u32 = 0x000D;
    const WM_GETTEXTLENGTH: u32 = 0x000E;
    const WM_SETFONT: u32 = 0x0030;
    const BM_GETCHECK: u32 = 0x00F0;
    const BM_SETCHECK: u32 = 0x00F1;
    const EM_SETSEL: u32 = 0x00B1;
    const EM_LINELENGTH: u32 = 0x00C1;
    const EM_REPLACESEL: u32 = 0x00C2;
    const EM_GETLINE: u32 = 0x00C4;

    if matches!(
        message,
        0xb0 | EM_SETSEL | EM_LINELENGTH | EM_REPLACESEL | EM_GETLINE | 0xc5 | 0xd5
    ) && !ctx
        .kernel
        .controls
        .get(hwnd)
        .is_some_and(|c| c.class == ControlClass::Edit || c.has_combo_edit())
    {
        return Ok(0);
    }

    match message {
        0x300 | 0x301 | 0x302 | 0x303 => control_clipboard(ctx, hwnd, message),
        EM_REPLACESEL => control_replace_selection(ctx, hwnd, wparam, lparam),
        WM_SETTEXT => control_set_text(ctx, hwnd, lparam),
        WM_GETTEXT => control_get_text(ctx, hwnd, wparam, lparam),
        WM_GETTEXTLENGTH => Ok(ctx
            .kernel
            .controls
            .get(hwnd)
            .map(|c| c.window_text().encode_utf16().count() as u32)
            .unwrap_or(0)),
        BM_GETCHECK => Ok(ctx
            .kernel
            .controls
            .get(hwnd)
            .map(|c| c.check_state())
            .unwrap_or(0)),
        BM_SETCHECK => control_set_check(ctx, hwnd, wparam),
        // MFC wraps WM_GETFONT in a CFont before reading LOGFONT. A NULL
        // result on CoPilot's list causes a fault at 0x4d7b4.
        WM_SETFONT => control_set_font(ctx, hwnd, wparam),
        0x0031 => Ok(ctx.kernel.controls.get(hwnd).map(|c| c.font).unwrap_or(0)),
        EM_SETSEL => control_set_selection(ctx, hwnd, wparam, lparam),
        0xb0 => control_get_selection(ctx, hwnd, wparam, lparam),
        0xc5 => control_limit_text(ctx, hwnd, wparam),
        0xb8 => Ok(ctx
            .kernel
            .controls
            .get(hwnd)
            .map(|c| u32::from(c.edit.modified))
            .unwrap_or(0)),
        0xb9 => {
            if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
                child.edit.modified = wparam != 0;
            }
            Ok(0)
        }
        0xc6 => Ok(ctx
            .kernel
            .controls
            .get(hwnd)
            .map(|c| u32::from(c.edit.undo.is_some()))
            .unwrap_or(0)),
        0xc7 | 0x304 => control_undo(ctx, hwnd),
        0xcd => {
            if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
                child.edit.undo = None;
            }
            Ok(0)
        }
        0xcb => control_set_tab_stops(ctx, hwnd, wparam, lparam),
        0xd5 => Ok(ctx
            .kernel
            .controls
            .get(hwnd)
            .map(|c| c.edit.limit)
            .unwrap_or(0)),
        _ => {
            log::debug!("control 0x{hwnd:08x} ignoring message 0x{message:04x}");
            Ok(0)
        }
    }
}

fn control_clipboard(ctx: &mut CallCtx<'_>, hwnd: u32, message: u32) -> Result<u32, KernelError> {
    let Some(child) = ctx
        .kernel
        .controls
        .get(hwnd)
        .filter(|c| c.class == ControlClass::Edit || c.has_combo_edit())
    else {
        return Ok(0);
    };
    let editable = child.enabled && child.style & 0x800 == 0;
    let (start, end) = child.edit.range(&child.text);
    if message == 0x300 && !editable {
        return Ok(0);
    }
    let selected: Vec<_> = child
        .text
        .encode_utf16()
        .skip(start as usize)
        .take((end - start) as usize)
        .collect();
    if matches!(message, 0x300 | 0x301)
        && !clipboard::copy_text(ctx, hwnd, &String::from_utf16_lossy(&selected))?
    {
        return Ok(0);
    }
    if message != 0x301 && editable {
        let insertion = if message == 0x302 {
            if clipboard::busy(ctx)? {
                return Ok(0);
            }
            let Some(text) = clipboard::text(ctx)? else {
                return Ok(0);
            };
            text
        } else {
            String::new()
        };
        if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
            if child.edit.replace(&mut child.text, &insertion, false) {
                repaint_controls(ctx);
            }
        }
    }
    Ok(0)
}

fn control_replace_selection(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wparam: u32,
    lparam: u32,
) -> Result<u32, KernelError> {
    let text = if lparam != 0 {
        String::from_utf16_lossy(&read_wstr(ctx, lparam, 0x100000)?)
    } else {
        String::new()
    };
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        let changed = child.edit.replace(&mut child.text, &text, false);
        if wparam == 0 {
            child.edit.undo = None;
        }
        if changed {
            repaint_controls(ctx);
        }
    }
    Ok(1)
}

fn control_set_text(ctx: &mut CallCtx<'_>, hwnd: u32, lparam: u32) -> Result<u32, KernelError> {
    let text = if lparam != 0 {
        String::from_utf16_lossy(&read_wstr(ctx, lparam, 0x100000)?)
            .trim_end_matches('\0')
            .to_string()
    } else {
        String::new()
    };
    set_control_text(ctx, hwnd, &text);
    if let Some(child) = ctx
        .kernel
        .controls
        .get_mut(hwnd)
        .filter(|c| c.class == ControlClass::Edit || c.has_combo_edit())
    {
        child.edit.select(&child.text, 0, 0);
    }
    Ok(1)
}

fn control_get_text(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wparam: u32,
    lparam: u32,
) -> Result<u32, KernelError> {
    let text = ctx
        .kernel
        .controls
        .get(hwnd)
        .map(|c| c.window_text().to_owned())
        .unwrap_or_default();
    if lparam == 0 || wparam == 0 {
        return Ok(0);
    }
    let room = (wparam as usize).saturating_sub(1);
    let units: Vec<u16> = text.encode_utf16().take(room).collect();
    let mut bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    bytes.extend_from_slice(&[0u8, 0u8]);
    let _ = ctx.cpu.write_mem(lparam, &bytes);
    Ok(units.len() as u32)
}

fn control_set_check(ctx: &mut CallCtx<'_>, hwnd: u32, wparam: u32) -> Result<u32, KernelError> {
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        let id = child.id;
        child.set_check_state(wparam);
        log::debug!("BM_SETCHECK(id={id}) -> checked={}", wparam != 0);
        repaint_controls(ctx);
    }
    Ok(0)
}

fn control_set_font(ctx: &mut CallCtx<'_>, hwnd: u32, wparam: u32) -> Result<u32, KernelError> {
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        child.font = wparam;
    }
    ctx.kernel.controls.update_choice_fonts(&ctx.kernel.gdi);
    Ok(0)
}

fn control_set_selection(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wparam: u32,
    lparam: u32,
) -> Result<u32, KernelError> {
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        child.edit.select(&child.text, wparam, lparam);
        repaint_controls(ctx);
    }
    Ok(0)
}

fn control_get_selection(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wparam: u32,
    lparam: u32,
) -> Result<u32, KernelError> {
    let (start, end) = ctx
        .kernel
        .controls
        .get(hwnd)
        .map(|c| c.edit.range(&c.text))
        .unwrap_or_default();
    if wparam != 0 {
        ctx.cpu.write_mem(wparam, &start.to_le_bytes())?;
    }
    if lparam != 0 {
        ctx.cpu.write_mem(lparam, &end.to_le_bytes())?;
    }
    Ok(if start > 0xffff || end > 0xffff {
        u32::MAX
    } else {
        start | (end << 16)
    })
}

fn control_limit_text(ctx: &mut CallCtx<'_>, hwnd: u32, wparam: u32) -> Result<u32, KernelError> {
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        // CE limits differ from desktop Windows, including wParam=0.
        let multiline = child.style & 0x0004 != 0; // ES_MULTILINE
        let maximum = if multiline { 0x7ffffffe } else { 0x7ffe };
        child.edit.limit = if wparam == 0 {
            if multiline {
                0xffff
            } else {
                0x7ffe
            }
        } else {
            wparam.min(maximum)
        };
    }
    Ok(0)
}

fn control_undo(ctx: &mut CallCtx<'_>, hwnd: u32) -> Result<u32, KernelError> {
    let changed = ctx
        .kernel
        .controls
        .get_mut(hwnd)
        .filter(|c| c.class == ControlClass::Edit || c.has_combo_edit())
        .is_some_and(|c| c.edit.undo(&mut c.text));
    if changed {
        repaint_controls(ctx);
    }
    Ok(u32::from(changed))
}

fn control_set_tab_stops(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wparam: u32,
    lparam: u32,
) -> Result<u32, KernelError> {
    if wparam > 1024 {
        return Ok(0);
    }
    if !ctx
        .kernel
        .controls
        .get(hwnd)
        .is_some_and(|c| c.class == ControlClass::Edit && c.style & 4 != 0)
    {
        return Ok(0);
    }
    let bytes = if wparam == 0 {
        Vec::new()
    } else {
        ctx.cpu.check_guest_access(lparam, wparam * 4, Prot::READ)?;
        ctx.cpu.read_mem(lparam, wparam * 4)?
    };
    let stops: Vec<_> = bytes
        .chunks_exact(4)
        .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    if stops.iter().any(|n| *n <= 0) || stops.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Ok(0);
    }
    if let Some(child) = ctx
        .kernel
        .controls
        .get_mut(hwnd)
        .filter(|c| c.class == ControlClass::Edit || c.has_combo_edit())
    {
        child.edit.tab_stops = stops;
        return Ok(1);
    }
    Ok(0)
}

/// A list view's click notifications borrow NMITEMACTIVATE only for the
/// duration of the synchronous parent call. Posting the scratch pointer
/// lets a second click overwrite the first before either is dispatched.
pub(super) fn list_view_button_up(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
) -> Result<DispatchOutcome, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};
    let (buttons, point) = (ctx.arg_u32(2)?, ctx.arg_u32(3)?);
    let Some(action) = control_pointer_message(ctx, hwnd, WM_LBUTTONUP, buttons, point) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let Some(Some((parent, 0x4e, id, scratch))) = control_action_message(ctx, action) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let bytes = ctx.cpu.read_mem(scratch, 48)?;
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    frame.set(ctx, 1, LIST_ACTIVATION_FRAME)?;
    let notification = frame.address + 128;
    ctx.cpu.write_mem(notification, &bytes)?;
    frame.call_service(ctx, 1, "SendMessageW", &[parent, 0x4e, id, notification])
}

pub(super) fn mouse_screen_lparam(kernel: &KernelState, hwnd: u32, point: u32) -> u32 {
    let (ox, oy) = kernel.window_client_origin(hwnd).unwrap_or((0, 0));
    let x = ox.saturating_add(point as u16 as i16 as i32);
    let y = oy.saturating_add((point >> 16) as u16 as i16 as i32);
    ((y as u32 & 0xffff) << 16) | (x as u32 & 0xffff)
}

/// NM_RCLICK is synchronous: its result decides whether default processing
/// sends WM_CONTEXTMENU. The shared callback frame owns the borrowed structure
/// across nested calls and releases it on completion, including sender teardown.
pub(super) fn list_view_context_menu(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let f = Frame::enter(ctx, WINCE, owner)?;
    let hwnd = f.arg(ctx, 0)?;
    if !f.fresh {
        if f.phase(ctx)? == 1
            && ctx.cpu.read_reg(ArmReg::R0)? == 0
            && ctx.kernel.supports_context_menus()
            && window_exists(ctx.kernel, hwnd)
            && ctx.kernel.window_tree_visible(hwnd, |_| false)
        {
            let point = f.get(ctx, 0)?;
            return f.call_service(ctx, 2, "SendMessageW", &[hwnd, 0x7b, hwnd, point]);
        }
        return f.finish(ctx, 0);
    }
    f.set(ctx, 1, LIST_CONTEXT_FRAME)?;
    let point = f.arg(ctx, 3)?;
    let buttons = f.arg(ctx, 2)?;
    let (x, y) = (
        point as u16 as i16 as i32,
        (point >> 16) as u16 as i16 as i32,
    );
    let Some(c) = ctx.kernel.controls.get(hwnd) else {
        return f.finish(ctx, 0);
    };
    let index = c.list_item_at_point(x, y);
    let (parent, id) = (c.parent, c.id);
    let parameter = index
        .and_then(|i| c.list_items.get(i))
        .map_or(0, |item| item.1);
    let flags = u32::from(ctx.kernel.pressed_keys[0x12])
        | (u32::from(buttons & 8 != 0) << 1)
        | (buttons & 4);
    let words = [
        hwnd,
        id,
        (-5i32) as u32,
        index.map_or(u32::MAX, |i| i as u32),
        0,
        0,
        0,
        0,
        x as u32,
        y as u32,
        parameter,
        flags,
    ];
    ctx.cpu.write_mem(
        f.address + 128,
        &words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    let screen = mouse_screen_lparam(ctx.kernel, hwnd, point);
    f.set(ctx, 0, screen)?;
    f.call_service(ctx, 1, "SendMessageW", &[parent, 0x4e, id, f.address + 128])
}

pub(super) fn advance_control_notify(
    ctx: &mut CallCtx<'_>,
    mut state: pocket_kernel::ControlNotifyFrame,
) -> Result<DispatchOutcome, KernelError> {
    if state.stage < 2 {
        if let Some(proc) = ctx
            .kernel
            .window_procs
            .get(&state.parent)
            .copied()
            .filter(|p| *p != 0)
        {
            let combo = ctx
                .kernel
                .controls
                .get(state.hwnd)
                .is_some_and(|c| c.has_combo_edit());
            let code = if combo {
                if state.stage == 0 {
                    6
                } else {
                    5
                }
            } else if state.stage == 0 {
                0x400
            } else {
                0x300
            };
            state.stage += 1;
            ctx.cpu.write_reg(ArmReg::R0, state.parent)?;
            ctx.cpu.write_reg(ArmReg::R1, WM_COMMAND)?;
            ctx.cpu
                .write_reg(ArmReg::R2, (state.id & 0xffff) | (code << 16))?;
            ctx.cpu.write_reg(ArmReg::R3, state.hwnd)?;
            ctx.cpu.write_reg(ArmReg::Lr, state.thunk)?;
            ctx.kernel.control_notify_frames.push(state);
            return Ok(DispatchOutcome::JumpTo(proc));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(state.result))
}
/// Each UI thread has its own nested callback stack. Explorer can yield in a
/// list-view notification while its desktop starts another paint; the global
/// allocation order must not hide the first thread's return continuation.
pub(super) fn callback_frame_index<T>(
    frames: &[T],
    thread: usize,
    thunk: u32,
    sp: u32,
    identity: impl Fn(&T) -> (usize, u32, u32),
) -> Option<usize> {
    let index = frames
        .iter()
        .rposition(|frame| identity(frame).0 == thread)?;
    let (_, saved_thunk, saved_sp) = identity(&frames[index]);
    (saved_thunk == thunk && saved_sp == sp).then_some(index)
}

pub(super) fn finish_control_notify(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let Some(index) = callback_frame_index(
        &ctx.kernel.control_notify_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |f| (f.thread, f.thunk, f.frame.sp),
    ) else {
        return Ok(None);
    };
    let state = ctx.kernel.control_notify_frames.remove(index);
    for (r, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(state.frame.args)
    {
        ctx.cpu.write_reg(r, v)?;
    }
    ctx.cpu.write_reg(ArmReg::Lr, state.frame.lr)?;
    ctx.cpu.write_reg(ArmReg::Sp, state.frame.sp)?;
    Ok(Some(advance_control_notify(ctx, state)?))
}

pub(super) fn finish_owner_draw(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let Some(index) = callback_frame_index(
        &ctx.kernel.gdi.owner_draw_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |f| (f.thread, f.thunk, f.frame.sp),
    ) else {
        return Ok(None);
    };
    let f = ctx.kernel.gdi.owner_draw_frames.remove(index);
    do_free(ctx, f.scratch);
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(f.frame.args)
    {
        ctx.cpu.write_reg(reg, value)?;
    }
    ctx.cpu.write_reg(ArmReg::Sp, f.frame.sp)?;
    ctx.cpu.write_reg(ArmReg::Lr, f.frame.lr)?;
    ctx.kernel.framebuffer.mark_dirty();
    Ok(Some(DispatchOutcome::ReturnedR0(0)))
}

pub(super) fn paint_owner_draw(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
) -> Result<DispatchOutcome, KernelError> {
    let c = ctx.kernel.controls.get(hwnd).unwrap().clone();
    let proc = ctx.kernel.window_procs.get(&c.parent).copied().unwrap_or(0);
    if proc == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let frame = GuestCallFrame {
        args: [
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        ],
        sp: ctx.cpu.read_reg(ArmReg::Sp)?,
        lr: ctx.cpu.read_reg(ArmReg::Lr)?,
    };
    let DispatchOutcome::ReturnedR0(scratch) = do_alloc(ctx, 48)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if scratch == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let dc = window_dc(ctx, hwnd);
    let state = u32::from(c.pressed)
        | (u32::from(!c.enabled) << 2)
        | (u32::from(ctx.kernel.controls.focus == hwnd) << 4);
    let fields = [
        4,
        c.id,
        0,
        1,
        state,
        hwnd,
        dc,
        0,
        0,
        c.w.max(0) as u32,
        c.h.max(0) as u32,
        0,
    ];
    ctx.cpu.write_mem(
        scratch,
        &fields
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    ctx.kernel
        .gdi
        .owner_draw_frames
        .push(pocket_kernel::gdi::OwnerDrawFrame {
            thread: ctx.kernel.current_thread,
            thunk: ctx.thunk.thunk_va,
            frame,
            scratch,
        });
    ctx.cpu.write_reg(ArmReg::R0, c.parent)?;
    ctx.cpu.write_reg(ArmReg::R1, 0x2b)?;
    ctx.cpu.write_reg(ArmReg::R2, c.id)?;
    ctx.cpu.write_reg(ArmReg::R3, scratch)?;
    ctx.cpu.write_reg(ArmReg::Lr, ctx.thunk.thunk_va)?;
    Ok(DispatchOutcome::JumpTo(proc & !1))
}

/// Resume only continuations owned by a built-in procedure called through
/// SendNotifyMessage. Do not reinterpret the callback's return registers as
/// a fresh HWND/message after the built-in procedure has completed.
pub(crate) fn resume_notify_builtin(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(Some(outcome));
    }
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    if callback_frame_index(
        &ctx.kernel.window_destroy_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |f| (f.thread, f.thunk, f.frame.sp),
    )
    .is_some()
    {
        return Ok(Some(destroy_window(ctx)?));
    }
    if let Some(outcome) = control_color::resume(ctx)? {
        return Ok(Some(outcome));
    }
    if let Some(outcome) = list_paint::resume(ctx)? {
        return Ok(Some(outcome));
    }
    if let Some(outcome) = finish_owner_draw(ctx)? {
        return Ok(Some(outcome));
    }
    finish_control_notify(ctx)
}

pub(super) fn send_dlg_item_message_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = finish_control_notify(ctx)? {
        return Ok(outcome);
    }
    let message = ctx.arg_u32(2)?;
    let wparam = ctx.arg_u32(3)?;
    let lparam = ctx.arg_u32(4)?;
    let DispatchOutcome::ReturnedR0(child) = get_dlg_item(ctx)? else {
        unreachable!()
    };
    if child == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    for (reg, value) in [
        (ArmReg::R0, child),
        (ArmReg::R1, message),
        (ArmReg::R2, wparam),
        (ArmReg::R3, lparam),
    ] {
        ctx.cpu.write_reg(reg, value)?;
    }
    send_message_w(ctx)
}
