//! Tree and header ABIs; storage/rendering is shared by every frontend.
use super::*;
use pocket_kernel::controls::common::{
    Change, HeaderItem, NotifyFrame, TreeItem, MAX_FRAMES, MAX_TEXT_BYTES, SCRATCH_BYTES,
};
pub(super) const CHANGE: u32 = 0x7fff_ff03;
pub(super) fn accessible(
    ctx: &mut CallCtx<'_>,
    p: u32,
    n: u32,
    prot: Prot,
) -> Result<bool, KernelError> {
    if p == 0 || p.checked_add(n).is_none() {
        set_thread_error(ctx, 87);
        return Ok(false);
    }
    match ctx.cpu.check_guest_access(p, n, prot) {
        Ok(()) => Ok(true),
        Err(e @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => Err(e.into()),
        Err(_) => {
            set_thread_error(ctx, 87);
            Ok(false)
        }
    }
}
pub(super) fn text(
    ctx: &mut CallCtx<'_>,
    p: u32,
    wide: bool,
) -> Result<Option<String>, KernelError> {
    if p == 0 {
        return Ok(Some(String::new()));
    }
    if p == u32::MAX {
        set_thread_error(ctx, 50);
        return Ok(None);
    }
    let stride = if wide { 2 } else { 1 };
    let mut bytes = Vec::new();
    for i in 0u32..32768 {
        let Some(p) = p.checked_add(i * stride) else {
            set_thread_error(ctx, 87);
            return Ok(None);
        };
        if !accessible(ctx, p, stride, Prot::READ)? {
            return Ok(None);
        }
        let b = ctx.cpu.read_mem(p, stride)?;
        if b.iter().all(|n| *n == 0) {
            return Ok(Some(if wide {
                String::from_utf16_lossy(
                    &bytes
                        .chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect::<Vec<_>>(),
                )
            } else {
                crate::crt_ansi::decode(&bytes)
            }));
        }
        bytes.extend(b);
    }
    set_thread_error(ctx, 87);
    Ok(None)
}
pub(super) fn text_output(
    ctx: &mut CallCtx<'_>,
    p: u32,
    capacity: u32,
    text: &str,
    wide: bool,
) -> Result<bool, KernelError> {
    if capacity == 0 {
        return Ok(true);
    }
    if capacity > 32768 {
        set_thread_error(ctx, 87);
        return Ok(false);
    }
    let bytes = if wide {
        control_items::item_text(text, capacity as usize, true).0
    } else {
        crate::crt_ansi::encode(text)
            .into_iter()
            .take(capacity as usize - 1)
            .chain(Some(0))
            .collect()
    };
    if !accessible(ctx, p, bytes.len() as u32, Prot::WRITE)? {
        return Ok(false);
    }
    ctx.cpu.write_mem(p, &bytes)?;
    Ok(true)
}
fn rect(ctx: &mut CallCtx<'_>, p: u32, r: [i32; 4]) -> Result<bool, KernelError> {
    if !accessible(ctx, p, 16, Prot::WRITE)? {
        return Ok(false);
    }
    ctx.cpu.write_mem(
        p,
        &r.into_iter().flat_map(i32::to_le_bytes).collect::<Vec<_>>(),
    )?;
    Ok(true)
}
fn read_tree_item(
    ctx: &mut CallCtx<'_>,
    ptr: u32,
    wide: bool,
    mut item: TreeItem,
) -> Result<Option<TreeItem>, KernelError> {
    if !accessible(ctx, ptr, 40, Prot::READ)? {
        return Ok(None);
    }
    let mask = ctx.cpu.read_u32_le(ptr)?;
    if mask & !0x7f != 0 {
        set_thread_error(ctx, 50);
        return Ok(None);
    }
    if mask & 1 != 0 {
        let p = ctx.cpu.read_u32_le(ptr + 16)?;
        let Some(value) = text(ctx, p, wide)? else {
            return Ok(None);
        };
        item.text = value;
    }
    if mask & 2 != 0 {
        item.image = ctx.cpu.read_u32_le(ptr + 24)? as i32;
        if item.image == -1 {
            set_thread_error(ctx, 50);
            return Ok(None);
        }
    }
    if mask & 0x20 != 0 {
        item.selected_image = ctx.cpu.read_u32_le(ptr + 28)? as i32;
        if item.selected_image == -1 {
            set_thread_error(ctx, 50);
            return Ok(None);
        }
    }
    if mask & 0x40 != 0 {
        item.children_hint = ctx.cpu.read_u32_le(ptr + 32)? as i32;
        // I_CHILDRENCALLBACK marks a branch the owner may populate when expanded.
        if item.children_hint < -1 {
            set_thread_error(ctx, 50);
            return Ok(None);
        }
    }
    if mask & 4 != 0 {
        item.data = ctx.cpu.read_u32_le(ptr + 36)?;
    }
    if mask & 8 != 0 {
        let state_mask = ctx.cpu.read_u32_le(ptr + 12)?;
        if state_mask & ctx.cpu.read_u32_le(ptr + 8)? & 0x0f00 != 0 {
            set_thread_error(ctx, 50);
            return Ok(None);
        }
        item.state = (item.state & !state_mask) | (ctx.cpu.read_u32_le(ptr + 8)? & state_mask);
    }
    Ok(Some(item))
}

pub(super) fn message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    msg: u32,
    wp: u32,
    lp: u32,
) -> Result<Option<u32>, KernelError> {
    match ctx.kernel.controls.get(hwnd).map(|c| c.class) {
        Some(ControlClass::TreeView) => tree_message(ctx, hwnd, msg, wp, lp),
        Some(ControlClass::Header) => header_message(ctx, hwnd, msg, wp, lp),
        _ => Ok(None),
    }
}
fn tree_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    msg: u32,
    wp: u32,
    lp: u32,
) -> Result<Option<u32>, KernelError> {
    let result = match msg {
        0x1100 | 0x1132 => return tree_insert_item(ctx, hwnd, lp, msg),
        0x1101 => u32::from(ctx.kernel.controls.get_mut(hwnd).unwrap().tree.remove(lp)),
        0x1104 => return tree_item_rect(ctx, hwnd, wp, lp, msg),
        0x1105 => ctx.kernel.controls.get(hwnd).unwrap().tree.items.len() as u32,
        0x1106 => ctx.kernel.controls.get(hwnd).unwrap().tree.indent as u32,
        0x1107 => {
            ctx.kernel.controls.get_mut(hwnd).unwrap().tree.indent = (wp as i32).clamp(8, 4096);
            0
        }
        0x1108 | 0x1109 => return tree_image_list(ctx, hwnd, wp, lp, msg),
        0x110a => ctx.kernel.controls.get(hwnd).unwrap().tree.next(lp, wp),
        0x110b if wp != 9 => return tree_select_item(ctx, hwnd, wp, lp, msg),
        0x110c | 0x113e => return tree_get_item(ctx, hwnd, lp, msg),
        0x110d | 0x113f => return tree_set_item(ctx, hwnd, lp, msg),
        0x110f => 0, // No label editor until TVM_EDITLABEL is requested.
        0x1110 => {
            let c = ctx.kernel.controls.get(hwnd).unwrap();
            (c.h.max(0) / c.tree.row_height.max(1)) as u32
        }
        0x1111 => return tree_hit_test(ctx, hwnd, lp, msg),
        0x1113 => u32::from(
            ctx.kernel
                .controls
                .get_mut(hwnd)
                .unwrap()
                .tree
                .sort(lp, wp != 0),
        ),
        0x1114 => {
            let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
            u32::from(c.tree.ensure_visible(lp, c.h))
        }
        0x111b => {
            let t = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().tree;
            let old = t.row_height;
            t.row_height = if wp == u32::MAX {
                20
            } else {
                (wp as i32).clamp(2, 4096)
            };
            old as u32
        }
        0x111c => ctx.kernel.controls.get(hwnd).unwrap().tree.row_height as u32,
        0x111d | 0x111e => return tree_color(ctx, hwnd, lp, msg),
        0x111f => ctx.kernel.controls.get(hwnd).unwrap().tree.background,
        0x1120 => ctx.kernel.controls.get(hwnd).unwrap().tree.text_color,
        _ => {
            if (0x1100..=0x1165).contains(&msg) {
                set_thread_error(ctx, 50);
                return Ok(Some(0));
            }
            return Ok(None);
        }
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn finish_tree(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    msg: u32,
    result: u32,
) -> Result<Option<u32>, KernelError> {
    if matches!(
        msg,
        0x1100
            | 0x1132
            | 0x1101
            | 0x1107
            | 0x1109
            | 0x110b
            | 0x110d
            | 0x113f
            | 0x1113
            | 0x1114
            | 0x111b
            | 0x111d
            | 0x111e
    ) {
        if let Some(c) = ctx.kernel.controls.get_mut(hwnd) {
            c.tree.normalize();
        }
        repaint_controls(ctx);
    }
    Ok(Some(result))
}

fn tree_insert_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !accessible(ctx, lp, 48, Prot::READ)? {
            return Ok(Some(0));
        }
        let parent = ctx.cpu.read_u32_le(lp)?;
        let after = ctx.cpu.read_u32_le(lp + 4)?;
        let Some(item) = read_tree_item(
            ctx,
            lp + 8,
            msg == 0x1132,
            TreeItem {
                image: -1,
                selected_image: -1,
                ..Default::default()
            },
        )?
        else {
            return Ok(Some(0));
        };
        let selected = item.state & 2 != 0;
        let handle = ctx
            .kernel
            .controls
            .get_mut(hwnd)
            .unwrap()
            .tree
            .insert(parent, after, item);
        if selected && handle != 0 {
            ctx.kernel.controls.get_mut(hwnd).unwrap().tree.selected = handle;
        }
        handle
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn tree_item_rect(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wp: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !accessible(ctx, lp, 16, Prot::READ | Prot::WRITE)? {
            return Ok(Some(0));
        }
        let handle = ctx.cpu.read_u32_le(lp)?;
        let r = ctx
            .kernel
            .controls
            .get(hwnd)
            .unwrap()
            .tree_rect(handle, wp != 0);
        if let Some(r) = r {
            u32::from(rect(ctx, lp, r)?)
        } else {
            0
        }
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn tree_image_list(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wp: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !matches!(wp, 0 | 2) {
            return Ok(Some(0));
        }
        if msg == 0x1109 && lp != 0 && !ctx.kernel.gdi.image_lists.contains_key(&lp) {
            set_thread_error(ctx, 6);
            return Ok(Some(0));
        }
        let t = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().tree;
        if msg == 0x1109 {
            std::mem::replace(&mut t.image_lists[wp as usize], lp)
        } else {
            t.image_lists[wp as usize]
        }
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn tree_select_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wp: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        if lp != 0 && !c.tree.items.contains_key(&lp) {
            return Ok(Some(0));
        }
        if wp == 8 {
            c.tree.drop_target = lp;
        } else if wp == 5 {
            c.tree.ensure_visible(lp, c.h);
            c.tree.first_visible = c
                .tree
                .visible()
                .iter()
                .position(|(h, _)| *h == lp)
                .unwrap_or(0);
        } else {
            return Ok(Some(0));
        }
        1
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn tree_get_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !accessible(ctx, lp, 40, Prot::READ | Prot::WRITE)? {
            return Ok(Some(0));
        }
        let handle = ctx.cpu.read_u32_le(lp + 4)?;
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        let Some(item) = c.tree.items.get(&handle).cloned() else {
            return Ok(Some(0));
        };
        let state = c.tree.item_state(&item);
        let mask = ctx.cpu.read_u32_le(lp)?;
        if mask & 1 != 0 {
            let ptr = ctx.cpu.read_u32_le(lp + 16)?;
            let cap = ctx.cpu.read_u32_le(lp + 20)?;
            if !text_output(ctx, ptr, cap, &item.text, msg == 0x113e)? {
                return Ok(Some(0));
            }
        }
        for (bit, offset, value) in [
            (2, 24, item.image as u32),
            (0x20, 28, item.selected_image as u32),
            (0x40, 32, item.child_hint() as u32),
            (4, 36, item.data),
        ] {
            if mask & bit != 0 {
                ctx.cpu.write_mem(lp + offset, &value.to_le_bytes())?;
            }
        }
        if mask & 8 != 0 {
            let m = ctx.cpu.read_u32_le(lp + 12)?;
            ctx.cpu.write_mem(lp + 8, &(state & m).to_le_bytes())?;
        }
        1
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn tree_set_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !accessible(ctx, lp, 40, Prot::READ)? {
            return Ok(Some(0));
        }
        let handle = ctx.cpu.read_u32_le(lp + 4)?;
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        let Some(mut item) = c.tree.items.get(&handle).cloned() else {
            return Ok(Some(0));
        };
        item.state = c.tree.item_state(&item);
        let Some(item) = read_tree_item(ctx, lp, msg == 0x113f, item)? else {
            return Ok(Some(0));
        };
        let mask = ctx.cpu.read_u32_le(lp)?;
        let sm = ctx.cpu.read_u32_le(lp + 12)?;
        let t = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().tree;
        if t.items
            .values()
            .map(|i| i.text.len())
            .sum::<usize>()
            .saturating_sub(t.items[&handle].text.len())
            .saturating_add(item.text.len())
            > MAX_TEXT_BYTES
        {
            set_thread_error(ctx, 8);
            return Ok(Some(0));
        }
        if mask & 8 != 0 && sm & 2 != 0 {
            if item.state & 2 != 0 {
                t.selected = handle;
            } else if t.selected == handle {
                t.selected = 0;
            }
        }
        if mask & 8 != 0 && sm & 8 != 0 {
            if item.state & 8 != 0 {
                t.drop_target = handle;
            } else if t.drop_target == handle {
                t.drop_target = 0;
            }
        }
        t.items.insert(handle, item);
        1
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn tree_hit_test(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !accessible(ctx, lp, 16, Prot::READ | Prot::WRITE)? {
            return Ok(Some(0));
        }
        let x = ctx.cpu.read_u32_le(lp)? as i32;
        let y = ctx.cpu.read_u32_le(lp + 4)? as i32;
        let hit = ctx.kernel.controls.get(hwnd).unwrap().tree_hit(x, y);
        let (item, flags) = hit.map_or((0, 1u32), |(h, button)| (h, if button { 0x10 } else { 4 }));
        ctx.cpu.write_mem(lp + 8, &flags.to_le_bytes())?;
        ctx.cpu.write_mem(lp + 12, &item.to_le_bytes())?;
        item
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn tree_color(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        let t = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().tree;
        let value = if lp == u32::MAX {
            if msg == 0x111d {
                0x00ff_ffff
            } else {
                0
            }
        } else {
            lp
        };
        if msg == 0x111d {
            std::mem::replace(&mut t.background, value)
        } else {
            std::mem::replace(&mut t.text_color, value)
        }
    };
    finish_tree(ctx, hwnd, msg, result)
}

fn header_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    msg: u32,
    wp: u32,
    lp: u32,
) -> Result<Option<u32>, KernelError> {
    let result = match msg {
        0x1200 => ctx.kernel.controls.get(hwnd).unwrap().header.items.len() as u32,
        0x1201 | 0x120a | 0x1204 | 0x120c => return header_write_item(ctx, hwnd, wp, lp, msg),
        0x1202 => return header_delete_item(ctx, hwnd, wp, msg),
        0x1203 | 0x120b => return header_get_item(ctx, hwnd, wp, lp, msg),
        0x1205 => return header_layout(ctx, hwnd, lp, msg),
        0x1206 => return header_hit_test(ctx, hwnd, lp, msg),
        0x1207 => {
            let c = ctx.kernel.controls.get(hwnd).unwrap();
            if let Some((x, y, w, h)) = c.header.rect(wp as usize, c.h) {
                u32::from(rect(
                    ctx,
                    lp,
                    [x, y, x.saturating_add(w), y.saturating_add(h)],
                )?)
            } else {
                0
            }
        }
        0x1208 => {
            if lp != 0 && !ctx.kernel.gdi.image_lists.contains_key(&lp) {
                set_thread_error(ctx, 6);
                return Ok(Some(0));
            }
            std::mem::replace(
                &mut ctx.kernel.controls.get_mut(hwnd).unwrap().header.image_list,
                lp,
            )
        }
        0x1209 => ctx.kernel.controls.get(hwnd).unwrap().header.image_list,
        0x120f => ctx
            .kernel
            .controls
            .get(hwnd)
            .unwrap()
            .header
            .order
            .get(wp as usize)
            .map_or(u32::MAX, |i| *i as u32),
        0x1211 | 0x1212 => return header_column_order(ctx, hwnd, wp, lp, msg),
        _ => {
            if (0x1200..=0x1230).contains(&msg) {
                set_thread_error(ctx, 50);
                return Ok(Some(0));
            }
            return Ok(None);
        }
    };
    finish_header(ctx, msg, result)
}

fn finish_header(ctx: &mut CallCtx<'_>, msg: u32, result: u32) -> Result<Option<u32>, KernelError> {
    if matches!(
        msg,
        0x1201 | 0x120a | 0x1204 | 0x120c | 0x1202 | 0x1208 | 0x1212
    ) {
        repaint_controls(ctx);
    }
    Ok(Some(result))
}

fn header_write_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wp: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        let insert = matches!(msg, 0x1201 | 0x120a);
        let count = ctx.kernel.controls.get(hwnd).unwrap().header.items.len();
        if !control_items::valid_item_index(wp, count, insert)
            || !accessible(ctx, lp, 28, Prot::READ)?
        {
            return Ok(Some(if insert { u32::MAX } else { 0 }));
        }
        let mask = ctx.cpu.read_u32_le(lp)?;
        if mask & !0xbf != 0
            || !accessible(
                ctx,
                lp,
                if mask & 0x80 != 0 {
                    36
                } else if mask & 0x20 != 0 {
                    32
                } else {
                    28
                },
                Prot::READ,
            )?
        {
            set_thread_error(ctx, 87);
            return Ok(Some(if insert { u32::MAX } else { 0 }));
        }
        let mut item = if insert {
            HeaderItem {
                image: -1,
                ..Default::default()
            }
        } else {
            ctx.kernel.controls.get(hwnd).unwrap().header.items[wp as usize].clone()
        };
        if mask & 1 != 0 {
            item.width = (ctx.cpu.read_u32_le(lp + 4)? as i32).clamp(0, 32768);
        }
        if mask & 2 != 0 {
            let ptr = ctx.cpu.read_u32_le(lp + 8)?;
            let Some(value) = text(ctx, ptr, matches!(msg, 0x120a | 0x120c))? else {
                return Ok(Some(if insert { u32::MAX } else { 0 }));
            };
            item.text = value;
        }
        if mask & 0x10 != 0 && ctx.cpu.read_u32_le(lp + 12)? != 0 {
            set_thread_error(ctx, 50);
            return Ok(Some(if insert { u32::MAX } else { 0 }));
        }
        if mask & 4 != 0 {
            item.format = ctx.cpu.read_u32_le(lp + 20)?;
            if item.format & !0x4803 != 0 {
                set_thread_error(ctx, 50);
                return Ok(Some(if insert { u32::MAX } else { 0 }));
            }
        }
        if mask & 8 != 0 {
            item.data = ctx.cpu.read_u32_le(lp + 24)?;
        }
        if mask & 0x20 != 0 {
            if !accessible(ctx, lp + 28, 4, Prot::READ)? {
                return Ok(Some(if insert { u32::MAX } else { 0 }));
            }
            item.image = ctx.cpu.read_u32_le(lp + 28)? as i32;
            if item.image == -1 {
                set_thread_error(ctx, 50);
                return Ok(Some(if insert { u32::MAX } else { 0 }));
            }
        }
        let requested_order = if mask & 0x80 != 0 {
            if !accessible(ctx, lp + 32, 4, Prot::READ)? {
                return Ok(Some(if insert { u32::MAX } else { 0 }));
            }
            Some(ctx.cpu.read_u32_le(lp + 32)? as usize)
        } else {
            None
        };
        let h = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().header;
        let index = (wp as usize).min(count);
        let old = if insert { 0 } else { h.items[index].text.len() };
        if h.items
            .iter()
            .map(|i| i.text.len())
            .sum::<usize>()
            .saturating_sub(old)
            .saturating_add(item.text.len())
            > MAX_TEXT_BYTES
        {
            set_thread_error(ctx, 8);
            return Ok(Some(if insert { u32::MAX } else { 0 }));
        }
        if insert {
            h.pressed = None;
            h.items.insert(index, item);
            for i in &mut h.order {
                if *i >= index {
                    *i += 1;
                }
            }
            h.order
                .insert(requested_order.unwrap_or(index).min(h.order.len()), index);
            index as u32
        } else {
            h.items[index] = item;
            if let Some(order) = requested_order {
                h.order.retain(|i| *i != index);
                h.order.insert(order.min(h.order.len()), index);
            }
            1
        }
    };
    finish_header(ctx, msg, result)
}

fn header_delete_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        let h = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().header;
        let index = wp as usize;
        if index >= h.items.len() {
            return Ok(Some(0));
        }
        h.pressed = None;
        h.items.remove(index);
        h.order.retain(|i| *i != index);
        for i in &mut h.order {
            if *i > index {
                *i -= 1;
            }
        }
        1
    };
    finish_header(ctx, msg, result)
}

fn header_get_item(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wp: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !accessible(ctx, lp, 28, Prot::READ | Prot::WRITE)? {
            return Ok(Some(0));
        }
        let h = &ctx.kernel.controls.get(hwnd).unwrap().header;
        let Some(item) = h.items.get(wp as usize).cloned() else {
            return Ok(Some(0));
        };
        let order = h.order.iter().position(|i| *i == wp as usize).unwrap_or(0) as u32;
        let mask = ctx.cpu.read_u32_le(lp)?;
        if !accessible(
            ctx,
            lp,
            if mask & 0x80 != 0 {
                36
            } else if mask & 0x20 != 0 {
                32
            } else {
                28
            },
            Prot::READ | Prot::WRITE,
        )? {
            return Ok(Some(0));
        }
        for (bit, offset) in [(0x20, 28), (0x80, 32)] {
            if mask & bit != 0 && !accessible(ctx, lp + offset, 4, Prot::WRITE)? {
                return Ok(Some(0));
            }
        }
        if mask & 2 != 0 {
            let p = ctx.cpu.read_u32_le(lp + 8)?;
            let cap = ctx.cpu.read_u32_le(lp + 16)?;
            if !text_output(ctx, p, cap, &item.text, msg == 0x120b)? {
                return Ok(Some(0));
            }
        }
        for (bit, offset, value) in [
            (1, 4, item.width as u32),
            (0x10, 12, 0),
            (4, 20, item.format),
            (8, 24, item.data),
            (0x20, 28, item.image as u32),
            (0x80, 32, order),
        ] {
            if mask & bit != 0 {
                ctx.cpu.write_mem(lp + offset, &value.to_le_bytes())?;
            }
        }
        1
    };
    finish_header(ctx, msg, result)
}

fn header_layout(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !accessible(ctx, lp, 8, Prot::READ)? {
            return Ok(Some(0));
        }
        let rp = ctx.cpu.read_u32_le(lp)?;
        let pos = ctx.cpu.read_u32_le(lp + 4)?;
        if !accessible(ctx, rp, 16, Prot::READ | Prot::WRITE)?
            || !accessible(ctx, pos, 28, Prot::WRITE)?
        {
            return Ok(Some(0));
        }
        let left = ctx.cpu.read_u32_le(rp)? as i32;
        let top = ctx.cpu.read_u32_le(rp + 4)? as i32;
        let right = ctx.cpu.read_u32_le(rp + 8)? as i32;
        let bottom = ctx.cpu.read_u32_le(rp + 12)? as i32;
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        let height = if c.style & 8 != 0 {
            0
        } else {
            c.h.max(20).min(bottom.saturating_sub(top).max(0))
        };
        let words = [
            hwnd,
            0,
            left as u32,
            top as u32,
            right.saturating_sub(left) as u32,
            height as u32,
            0x14,
        ];
        ctx.cpu.write_mem(
            pos,
            &words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        ctx.cpu
            .write_mem(rp + 4, &top.saturating_add(height).to_le_bytes())?;
        1
    };
    finish_header(ctx, msg, result)
}

fn header_hit_test(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        if !accessible(ctx, lp, 16, Prot::READ | Prot::WRITE)? {
            return Ok(Some(u32::MAX));
        }
        let x = ctx.cpu.read_u32_le(lp)? as i32;
        let y = ctx.cpu.read_u32_le(lp + 4)? as i32;
        let c = ctx.kernel.controls.get(hwnd).unwrap();
        let index = c.header.hit(x, y, c.h).map_or(u32::MAX, |i| i as u32);
        ctx.cpu.write_mem(
            lp + 8,
            &if index == u32::MAX { 1u32 } else { 2 }.to_le_bytes(),
        )?;
        ctx.cpu.write_mem(lp + 12, &index.to_le_bytes())?;
        index
    };
    finish_header(ctx, msg, result)
}

fn header_column_order(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wp: u32,
    lp: u32,
    msg: u32,
) -> Result<Option<u32>, KernelError> {
    let result = {
        let h = &ctx.kernel.controls.get(hwnd).unwrap().header;
        if wp as usize != h.items.len()
            || wp > 4096
            || (wp != 0
                && !accessible(
                    ctx,
                    lp,
                    wp * 4,
                    if msg == 0x1211 {
                        Prot::WRITE
                    } else {
                        Prot::READ
                    },
                )?)
        {
            return Ok(Some(0));
        }
        if msg == 0x1211 {
            let bytes = ctx
                .kernel
                .controls
                .get(hwnd)
                .unwrap()
                .header
                .order
                .iter()
                .flat_map(|i| (*i as u32).to_le_bytes())
                .collect::<Vec<_>>();
            if !bytes.is_empty() {
                ctx.cpu.write_mem(lp, &bytes)?;
            }
        } else {
            let mut order = Vec::new();
            for i in 0..wp {
                order.push(ctx.cpu.read_u32_le(lp + i * 4)? as usize);
            }
            let mut sorted = order.clone();
            sorted.sort_unstable();
            if sorted != (0..wp as usize).collect::<Vec<_>>() {
                return Ok(Some(0));
            }
            let h = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().header;
            h.pressed = None;
            h.order = order;
        }
        1
    };
    finish_header(ctx, msg, result)
}

fn tree_words(item: Option<pocket_kernel::controls::common::ItemNotification>) -> [u32; 10] {
    item.map_or([0; 10], |i| {
        [0x1c, i.handle, i.state, u32::MAX, 0, 0, 0, 0, 0, i.data]
    })
}
fn finish(ctx: &mut CallCtx<'_>, f: NotifyFrame) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.heap.free(f.scratch);
    for (r, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(f.frame.args)
    {
        ctx.cpu.write_reg(r, v)?;
    }
    ctx.cpu.write_reg(ArmReg::Sp, f.frame.sp)?;
    ctx.cpu.write_reg(ArmReg::Lr, f.frame.lr)?;
    Ok(if f.modal {
        DispatchOutcome::JumpTo(f.thunk)
    } else {
        DispatchOutcome::ReturnedR0(f.result)
    })
}
fn callback(
    ctx: &mut CallCtx<'_>,
    f: NotifyFrame,
    proc: u32,
    parent: u32,
    id: u32,
) -> Result<DispatchOutcome, KernelError> {
    let prepared = (|| {
        let c = ctx
            .kernel
            .controls
            .get(f.hwnd)
            .ok_or(KernelError::SharedState(
                "common control disappeared before notification",
            ))?;
        let mut words = vec![f.hwnd, id, 0];
        match f.change {
            Change::RebarHeight => {
                words[2] = (-831i32) as u32;
            }
            Change::Header { item } => {
                words[2] = (-322i32) as u32;
                words.extend([item as u32, 0, 0]);
            }
            change => {
                let (code, action, item) = match change {
                    Change::Select { item, reason } => {
                        (if f.stage == 0 { -450i32 } else { -451 }, reason, item)
                    }
                    Change::Expand { item, action } => {
                        (if f.stage == 0 { -454 } else { -455 }, action & 3, item)
                    }
                    Change::Delete { .. } => (-458, 0, 0),
                    Change::Header { .. } | Change::RebarHeight => unreachable!(),
                };
                words[2] = code as u32;
                words.push(action);
                words.extend(tree_words(f.old_item));
                words.extend(tree_words(c.tree.notification(item)));
                words.extend([0, 0]);
            }
        }
        ctx.cpu.write_mem(
            f.scratch,
            &words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        if ctx.kernel.controls.panel(parent).is_some() {
            ctx.kernel.window_extra.insert((parent, 0), 0);
        }
        for (r, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
            .into_iter()
            .zip([parent, 0x4e, id, f.scratch])
        {
            ctx.cpu.write_reg(r, v)?;
        }
        ctx.cpu.write_reg(ArmReg::Lr, f.thunk)?;
        Ok(())
    })();
    if let Err(e) = prepared {
        ctx.kernel.heap.free(f.scratch);
        return Err(e);
    }
    ctx.kernel.controls.common_frames.push(f);
    Ok(DispatchOutcome::JumpTo(proc))
}
fn apply(ctx: &mut CallCtx<'_>, hwnd: u32, change: Change) -> bool {
    let Some(c) = ctx.kernel.controls.get_mut(hwnd) else {
        return false;
    };
    match change {
        Change::Select { item, .. } => {
            if item != 0 && !c.tree.items.contains_key(&item) {
                return false;
            }
            c.tree.selected = item;
            c.tree.ensure_visible(item, c.h);
        }
        Change::Expand { item, action } => {
            let Some(n) = c.tree.items.get_mut(&item) else {
                return false;
            };
            if action & 3 == 2 {
                n.state |= 0x60;
            } else {
                n.state &= !0x20;
            }
        }
        Change::Delete { item } => {
            if !c.tree.remove(item) {
                return false;
            }
        }
        Change::Header { .. } | Change::RebarHeight => (),
    }
    if let Some(c) = ctx.kernel.controls.get_mut(hwnd) {
        c.tree.normalize();
    }
    repaint_controls(ctx);
    true
}
pub(super) fn dispatch(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    msg: u32,
    wp: u32,
    lp: u32,
    modal: bool,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let Some(c) = ctx.kernel.controls.get(hwnd) else {
        return Ok(None);
    };
    let mut change = match (c.class, msg) {
        (ControlClass::TreeView, 0x110b) if wp == 9 => Change::Select {
            item: lp,
            reason: 0,
        },
        (ControlClass::TreeView, 0x1102) => Change::Expand {
            item: lp,
            action: wp,
        },
        (ControlClass::TreeView, 0x1101) => Change::Delete {
            item: if lp == 0 {
                pocket_kernel::controls::common::TREE_ROOT
            } else {
                lp
            },
        },
        (ControlClass::TreeView, CHANGE) if matches!(wp as i32, -450 | -451) => Change::Select {
            item: lp,
            reason: if wp as i32 == -451 { 2 } else { 1 },
        },
        (ControlClass::TreeView, CHANGE) if wp as i32 == -454 => Change::Expand {
            item: lp,
            action: 3,
        },
        (ControlClass::Header, CHANGE) if wp as i32 == -322 => Change::Header { item: lp as usize },
        (ControlClass::Rebar, CHANGE) if wp as i32 == -831 => Change::RebarHeight,
        _ => return Ok(None),
    };
    let result = u32::from(msg != CHANGE);
    let thunk = ctx.thunk.thunk_va;
    let done = |value| {
        Some(if modal {
            DispatchOutcome::JumpTo(thunk)
        } else {
            DispatchOutcome::ReturnedR0(value)
        })
    };
    match &mut change {
        Change::Select { item, .. } => {
            if *item != 0 && !c.tree.items.contains_key(item) {
                return Ok(done(0));
            }
            if c.tree.selected == *item {
                return Ok(done(result));
            }
        }
        Change::Expand { item, action } => {
            let Some(n) = c.tree.items.get(item) else {
                return Ok(done(0));
            };
            // Collapse/reset requires delete callbacks too; do not silently discard item lParams.
            if *action & !3 != 0 {
                set_thread_error(ctx, 50);
                return Ok(done(0));
            }
            if *action == 3 {
                *action = if n.state & 0x20 != 0 { 1 } else { 2 };
            }
            if !matches!(*action, 1 | 2) || *action == 2 && !n.may_have_children() {
                return Ok(done(0));
            }
            if (*action == 2) == (n.state & 0x20 != 0) {
                return Ok(done(result));
            }
        }
        Change::Delete { item } => {
            if c.tree.items.is_empty() {
                return Ok(done(result));
            }
            if *item != pocket_kernel::controls::common::TREE_ROOT
                && !c.tree.items.contains_key(item)
            {
                return Ok(done(0));
            }
        }
        Change::RebarHeight => (),
        Change::Header { item } => {
            if !c.enabled || c.style & 8 != 0 || *item >= c.header.items.len() {
                return Ok(done(0));
            }
        }
    }
    let parent = c.parent;
    let id = c.id;
    let proc = ctx.kernel.window_procs.get(&parent).copied().unwrap_or(0);
    if proc == 0 {
        return Ok(done(u32::from(apply(ctx, hwnd, change)) * result));
    }
    if ctx.kernel.window_threads.get(&parent).copied().unwrap_or(0) != ctx.kernel.current_thread {
        set_thread_error(ctx, 5);
        return Ok(done(0));
    }
    let mut pending = std::collections::VecDeque::new();
    let old_item = match change {
        Change::Select { .. } => c.tree.notification(c.tree.selected),
        Change::Expand { item, .. } => c.tree.notification(item),
        Change::Delete { item } => {
            let mut work = if item == pocket_kernel::controls::common::TREE_ROOT {
                c.tree.roots.clone()
            } else {
                vec![item]
            };
            while let Some(h) = work.pop() {
                let i = &c.tree.items[&h];
                work.extend(i.children.iter().copied());
                pending.push_front(c.tree.notification(h).unwrap());
            }
            pending.pop_front()
        }
        _ => None,
    };
    if ctx.kernel.controls.common_frames.len() >= MAX_FRAMES
        || ctx.kernel.controls.common_frames.try_reserve(1).is_err()
    {
        set_thread_error(ctx, 8);
        return Ok(done(0));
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
    let DispatchOutcome::ReturnedR0(scratch) = do_alloc(ctx, SCRATCH_BYTES)? else {
        unreachable!()
    };
    if scratch == 0 {
        set_thread_error(ctx, 8);
        return Ok(done(0));
    }
    if matches!(change, Change::Delete { .. }) {
        apply(ctx, hwnd, change);
    }
    let f = NotifyFrame {
        thread: ctx.kernel.current_thread,
        thunk,
        frame,
        hwnd,
        scratch,
        change,
        old_item,
        pending,
        stage: 0,
        modal,
        result,
    };
    callback(ctx, f, proc, parent, id).map(Some)
}
pub(super) fn resume(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    if ctx.kernel.controls.common_frames.is_empty() {
        return Ok(None);
    }
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let Some(index) = ctx.kernel.controls.common_frames.iter().rposition(|f| {
        f.thread == ctx.kernel.current_thread && f.thunk == ctx.thunk.thunk_va && f.frame.sp == sp
    }) else {
        return Ok(None);
    };
    let mut f = ctx.kernel.controls.common_frames.remove(index);
    let prepared = (|| {
        let Some(c) = ctx.kernel.controls.get(f.hwnd) else {
            f.result = 0;
            return Ok(None);
        };
        let (parent, id) = (c.parent, c.id);
        let proc = ctx.kernel.window_procs.get(&parent).copied().unwrap_or(0);
        if proc != 0
            && ctx.kernel.window_threads.get(&parent).copied().unwrap_or(0)
                != ctx.kernel.current_thread
        {
            set_thread_error(ctx, 5);
            f.result = 0;
            return Ok(None);
        }
        match f.change {
            Change::Header { .. } | Change::RebarHeight => (),
            Change::Delete { .. } => {
                if let Some(item) = f.pending.pop_front() {
                    f.old_item = Some(item);
                    if proc != 0 {
                        return Ok(Some((proc, parent, id)));
                    }
                }
            }
            _ if f.stage == 0 => {
                let veto = if ctx.kernel.controls.panel(parent).is_some() {
                    ctx.kernel
                        .window_extra
                        .get(&(parent, 0))
                        .copied()
                        .unwrap_or(0)
                        != 0
                } else {
                    ctx.cpu.read_reg(ArmReg::R0)? != 0
                };
                if !veto && apply(ctx, f.hwnd, f.change) {
                    f.stage = 1;
                    if proc != 0 {
                        return Ok(Some((proc, parent, id)));
                    }
                } else {
                    f.result = 0;
                }
            }
            _ => (),
        }
        Ok(None)
    })();
    match prepared {
        Ok(Some((proc, parent, id))) => callback(ctx, f, proc, parent, id).map(Some),
        Ok(None) => finish(ctx, f).map(Some),
        Err(e) => {
            ctx.kernel.heap.free(f.scratch);
            Err(e)
        }
    }
}
