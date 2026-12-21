//! List-view label editing. The parent owns validation (and any filesystem
//! operation). Text pointers remain live until its WM_NOTIFY returns.
use super::*;
use crate::guest_callbacks::{self, Frame, WINCE};

pub(super) const FRAME: u32 = u32::from_be_bytes(*b"LVED");
const CREATE: u32 = 1;
const BEGIN: u32 = 2;
const END: u32 = 3;
const DESTROY: u32 = 4;
const LVN_BEGINLABELEDITW: u32 = (-175i32) as u32;
const LVN_ENDLABELEDITW: u32 = (-176i32) as u32;

fn editor(kernel: &KernelState, list: u32) -> Option<u32> {
    kernel.controls.children_of(list).into_iter().find(|&h| {
        kernel
            .controls
            .get(h)
            .is_some_and(|c| c.edit.list_item.is_some())
    })
}

fn frame(ctx: &mut CallCtx<'_>, list: u32, row: u32, data: u32) -> Result<Frame, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let f = Frame::enter(ctx, WINCE, owner)?;
    for (i, v) in [list, FRAME, row, data].into_iter().enumerate() {
        f.set(ctx, i as u32, v)?;
    }
    Ok(f)
}

pub(super) fn dispatch(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    msg: u32,
    wp: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let Some(c) = ctx.kernel.controls.get(hwnd) else {
        return Ok(None);
    };
    let returned = |v| Ok(Some(DispatchOutcome::ReturnedR0(v)));
    if c.class == ControlClass::ListView {
        match msg {
            0x1018 => return returned(editor(ctx.kernel, hwnd).unwrap_or(0)),
            0x10b3 => {
                let Some(edit) = editor(ctx.kernel, hwnd) else {
                    return returned(0);
                };
                return end(ctx, edit, true).map(Some);
            }
            0x1076 => {
                if c.style & 0x200 == 0 {
                    return returned(0);
                }
                let Some(&(_, data)) = c.list_items.get(wp as usize) else {
                    return returned(0);
                };
                if let Some(edit) = editor(ctx.kernel, hwnd) {
                    return returned(edit);
                }
                let (mut x, mut y) = c.list_item_position(wp as usize);
                y = y.saturating_sub(c.list_scroll_y);
                let (_, iw, ih) = c.list_image_list();
                if c.list_icon_view() {
                    y = y.saturating_add(ih.min(4096) as i32 + 3);
                } else if iw != 0 {
                    x = x.saturating_add(iw.min(4096) as i32 + 4);
                }
                let width = c
                    .list_item_size()
                    .0
                    .max(72)
                    .min(c.w.saturating_sub(x).max(1));
                let height = c.list_font_height.clamp(12, 4096) + 6;
                let f = frame(ctx, hwnd, wp, data)?;
                let class = f.address + 128;
                ctx.cpu.write_mem(class, b"E\0D\0I\0T\0\0\0")?;
                return f
                    .call_service(
                        ctx,
                        CREATE,
                        "CreateWindowExW",
                        &[
                            0,
                            class,
                            0,
                            0x50800080,
                            x as u32,
                            y as u32,
                            width as u32,
                            height as u32,
                            hwnd,
                            0,
                            0,
                            0,
                        ],
                    )
                    .map(Some);
            }
            _ => {}
        }
    }
    if c.edit.list_item.is_some()
        && (msg == 8 || (matches!(msg, 0x100 | 0x102) && matches!(wp, 13 | 27)))
    {
        return end(ctx, hwnd, msg != 8 && wp == 27).map(Some);
    }
    Ok(None)
}

fn end(ctx: &mut CallCtx<'_>, edit: u32, cancel: bool) -> Result<DispatchOutcome, KernelError> {
    let c = ctx.kernel.controls.get(edit).unwrap();
    let (row, data) = c.edit.list_item.unwrap();
    let list = c.parent;
    let text = (!cancel).then(|| c.text.clone());
    let f = frame(ctx, list, row, data)?;
    f.set(ctx, 4, edit)?;
    f.set(ctx, 5, u32::from(cancel))?;
    ctx.kernel.controls.get_mut(edit).unwrap().edit.list_item = None;
    notify(ctx, f, END, text.as_deref())
}

fn notify(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    stage: u32,
    text: Option<&str>,
) -> Result<DispatchOutcome, KernelError> {
    let list = f.get(ctx, 0)?;
    let row = f.get(ctx, 2)?;
    let data = f.get(ctx, 3)?;
    let Some(c) = ctx.kernel.controls.get(list) else {
        return f.finish(ctx, 0);
    };
    let (parent, id) = (c.parent, c.id);
    let code = if stage == BEGIN {
        LVN_BEGINLABELEDITW
    } else {
        LVN_ENDLABELEDITW
    };
    let (pointer, len) = if let Some(text) = text {
        let bytes: Vec<_> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let DispatchOutcome::ReturnedR0(p) = do_alloc(ctx, bytes.len() as u32)? else {
            unreachable!()
        };
        if p == 0 {
            set_thread_error(ctx, 8);
            return destroy(ctx, f);
        }
        f.own(ctx, p)?;
        ctx.cpu.write_mem(p, &bytes)?;
        (p, bytes.len() as u32 / 2)
    } else {
        (0, 0)
    };
    let note = f.address + 128;
    let values = [
        list,
        id,
        code,
        4 | u32::from(pointer != 0),
        row,
        0,
        0,
        0,
        pointer,
        len,
        0,
        data,
    ];
    ctx.cpu.write_mem(
        note,
        &values
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    f.call_service(ctx, stage, "SendMessageW", &[parent, 0x4e, id, note])
}

fn destroy(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let edit = f.get(ctx, 4)?;
    let list = f.get(ctx, 0)?;
    if !ctx
        .kernel
        .controls
        .get(edit)
        .is_some_and(|e| e.parent == list && e.class == ControlClass::Edit)
    {
        return f.finish(ctx, 0);
    }
    ctx.kernel.controls.get_mut(edit).unwrap().edit.list_item = None;
    if ctx.kernel.controls.focus == edit {
        ctx.kernel.controls.focus = list;
    }
    f.call_service(ctx, DESTROY, "DestroyWindow", &[edit])
}

pub(super) fn resume(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let result = ctx.arg_u32(0)?;
    let list = f.get(ctx, 0)?;
    let row = f.get(ctx, 2)?;
    let data = f.get(ctx, 3)?;
    let phase = f.phase(ctx)?;
    if phase == DESTROY {
        repaint_controls(ctx);
        return f.finish(ctx, 0);
    }
    if phase == CREATE {
        f.set(ctx, 4, result)?;
    }
    let edit = f.get(ctx, 4)?;
    let Some(e) = ctx
        .kernel
        .controls
        .get(edit)
        .filter(|e| e.parent == list && e.class == ControlClass::Edit)
    else {
        return f.finish(ctx, 0);
    };
    let text = e.text.clone();
    let Some(c) = ctx
        .kernel
        .controls
        .get_mut(list)
        .filter(|c| c.list_items.get(row as usize).is_some_and(|i| i.1 == data))
    else {
        return destroy(ctx, f);
    };
    match phase {
        CREATE => {
            let title = c.list_items[row as usize].0.clone();
            let font = c.font;
            let e = ctx.kernel.controls.get_mut(edit).unwrap();
            e.font = font;
            e.edit.list_item = Some((row, data));
            e.text = title.clone();
            e.edit.select(&title, 0, u32::MAX);
            notify(ctx, f, BEGIN, Some(&title))
        }
        BEGIN if result == 0 => {
            set_focus_value(ctx, edit)?;
            f.finish(ctx, edit)
        }
        END => {
            if result != 0
                && !c
                    .list_text_callbacks
                    .get(row as usize)
                    .copied()
                    .unwrap_or(false)
            {
                if f.get(ctx, 5)? == 0 {
                    ctx.kernel
                        .controls
                        .get_mut(list)
                        .unwrap()
                        .set_list_text(row as usize, 0, text);
                }
            }
            destroy(ctx, f)
        }
        _ => destroy(ctx, f),
    }
}
