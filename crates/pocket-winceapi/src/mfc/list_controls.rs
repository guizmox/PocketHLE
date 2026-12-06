//! Translate CE3 CListCtrl calls to the shared list-view messages.
use super::callbacks::Frame;
use super::*;
use pocket_cpu::{regs::ArmReg, Prot};

const STRUCTURE: u32 = 64;
const LVM_GETITEMRECT: u32 = 0x100e;
const LVM_SETICONSPACING: u32 = 0x1035;
const LVM_INSERTITEMW: u32 = 0x104d;
const LVM_INSERTCOLUMNW: u32 = 0x1061;
const LVM_GETITEMTEXTW: u32 = 0x1073;
pub(super) const EXPORTS: &[super::Export] = &[
    (
        1107,
        "?DrawItem@CListCtrl@@UAAXPAUtagDRAWITEMSTRUCT@@@Z",
        super::control_notifications::owner_draw_default,
    ),
    (
        1329,
        "?GetItemRect@CListCtrl@@QBAHHPAUtagRECT@@I@Z",
        item_rect,
    ),
    (
        1335,
        "?GetItemText@CListCtrl@@QBA?AVCString@@HH@Z",
        item_text,
    ),
    (
        1486,
        "?GetRuntimeClass@CListCtrl@@UBAPAUCRuntimeClass@@XZ",
        runtime,
    ),
    (
        1667,
        "?InsertColumn@CListCtrl@@QAAHHPBGHHH@Z",
        insert_column,
    ),
    (1672, "?InsertItem@CListCtrl@@QAAHIHPBGIIHJ@Z", insert_item),
    (
        1818,
        "?OnChildNotify@CListCtrl@@MAAHIIJPAJ@Z",
        super::control_notifications::owner_draw_notify,
    ),
    (1958, "?OnNcDestroy@CListCtrl@@IAAXXZ", nc_destroy),
    (
        2354,
        "?SetIconSpacing@CListCtrl@@QAA?AVCSize@@HH@Z",
        set_icon_spacing,
    ),
];

fn runtime(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(super::classes::runtime(
        ctx,
        "CListCtrl",
    )?))
}

fn send(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
    message: u32,
    w: u32,
    l: u32,
) -> Result<DispatchOutcome, KernelError> {
    let object = frame.arg(ctx, 0)?;
    let hwnd = word(ctx, object + 0x20)?;
    frame.call_service(ctx, 1, "SendMessageW", &[hwnd, message, w, l])
}

fn finish_message(ctx: &mut CallCtx<'_>, frame: Frame) -> Result<DispatchOutcome, KernelError> {
    let result = ctx.cpu.read_reg(ArmReg::R0)?;
    frame.finish(ctx, result)
}

fn write_words(ctx: &mut CallCtx<'_>, address: u32, words: &[u32]) -> Result<(), KernelError> {
    let bytes = words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect::<Vec<_>>();
    ctx.cpu.write_mem(address, &bytes)?;
    Ok(())
}

fn insert_column(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    if !frame.fresh {
        return finish_message(ctx, frame);
    }
    let (index, text, format) = (frame.arg(ctx, 1)?, frame.arg(ctx, 2)?, frame.arg(ctx, 3)?);
    let (width, subitem) = (ctx.arg_u32(4)?, ctx.arg_u32(5)?);
    let mask = 5 | (u32::from(width != u32::MAX) << 1) | (u32::from(subitem != u32::MAX) << 3);
    let column = frame.address + STRUCTURE;
    write_words(ctx, column, &[mask, format, width, text, 0, subitem, 0, 0])?;
    send(ctx, &frame, LVM_INSERTCOLUMNW, index, column)
}

fn insert_item(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    if !frame.fresh {
        return finish_message(ctx, frame);
    }
    let item = frame.address + STRUCTURE;
    let fields = [
        frame.arg(ctx, 1)?,
        frame.arg(ctx, 2)?,
        0,
        ctx.arg_u32(4)?,
        ctx.arg_u32(5)?,
        frame.arg(ctx, 3)?,
        0,
        ctx.arg_u32(6)?,
        ctx.arg_u32(7)?,
        0,
    ];
    write_words(ctx, item, &fields)?;
    send(ctx, &frame, LVM_INSERTITEMW, 0, item)
}

fn item_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    if !frame.fresh {
        return finish_message(ctx, frame);
    }
    let (index, rect, part) = (frame.arg(ctx, 1)?, frame.arg(ctx, 2)?, frame.arg(ctx, 3)?);
    ctx.cpu
        .check_guest_access(rect, 16, Prot::READ | Prot::WRITE)?;
    put(ctx, rect, part)?;
    send(ctx, &frame, LVM_GETITEMRECT, index, rect)
}

fn set_icon_spacing(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    let out = frame.arg(ctx, 1)?;
    if !frame.fresh {
        let result = ctx.cpu.read_reg(ArmReg::R0)?;
        write_words(
            ctx,
            out,
            &[
                result as i16 as i32 as u32,
                (result >> 16) as i16 as i32 as u32,
            ],
        )?;
        return frame.finish(ctx, out);
    }
    ctx.cpu.check_guest_access(out, 8, Prot::WRITE)?;
    let (width, height) = (frame.arg(ctx, 2)?, frame.arg(ctx, 3)?);
    send(
        ctx,
        &frame,
        LVM_SETICONSPACING,
        0,
        (width & 0xffff) | (height << 16),
    )
}

fn item_text(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const LIMIT: u32 = 0x10000;
    let frame = Frame::enter(ctx)?;
    let (out, index, subitem) = (frame.arg(ctx, 1)?, frame.arg(ctx, 2)?, frame.arg(ctx, 3)?);
    let mut capacity = 256;
    if !frame.fresh {
        capacity = frame.get(ctx, 0)?;
        let pointer = frame.get(ctx, 1)?;
        let written = ctx.cpu.read_reg(ArmReg::R0)?.min(capacity - 1);
        if written < capacity - 1 || capacity == LIMIT {
            let raw = ctx.cpu.read_mem(pointer, written * 2)?;
            let text = raw
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>();
            new_string(ctx, out, &text)?;
            return frame.finish(ctx, out);
        }
        frame.disown(ctx)?;
        ctx.kernel.heap.free(pointer);
        capacity *= 2;
    } else {
        ctx.cpu.check_guest_access(out, 4, Prot::WRITE)?;
    }
    let pointer = alloc_cpp(ctx, capacity * 2)?;
    frame.own(ctx, pointer)?;
    frame.set(ctx, 0, capacity)?;
    frame.set(ctx, 1, pointer)?;
    let item = frame.address + STRUCTURE;
    write_words(
        ctx,
        item,
        &[0, 0, subitem, 0, 0, pointer, capacity, 0, 0, 0],
    )?;
    send(ctx, &frame, LVM_GETITEMTEXTW, index, item)
}

fn nc_destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const LVM_GETIMAGELIST: u32 = 0x1002;
    const LVM_SETIMAGELIST: u32 = 0x1003;
    let frame = Frame::enter(ctx)?;
    let object = frame.arg(ctx, 0)?;
    let hwnd = word(ctx, object + 0x20)?;
    let phase = frame.phase(ctx)?;
    let mut slot = 0;
    if !frame.fresh {
        slot = frame.get(ctx, 0)?;
        match phase {
            1 => {
                let handle = ctx.cpu.read_reg(ArmReg::R0)?;
                // The permanent wrapper owns this list. Clear the borrowed
                // control reference before the underlying HWND teardown.
                if super::image_lists::permanent(ctx, handle)? {
                    return frame.call_service(
                        ctx,
                        2,
                        "SendMessageW",
                        &[hwnd, LVM_SETIMAGELIST, slot, 0],
                    );
                }
                slot += 1;
            }
            2 => slot += 1,
            3 => return frame.finish(ctx, 0),
            _ => {
                return Err(KernelError::Dispatch(
                    "Invalid CListCtrl destruction continuation".into(),
                ))
            }
        }
    }
    if slot == 3 || hwnd == 0 {
        return frame.call_service(ctx, 3, super::window_lifetime::ON_NC_DESTROY, &[object]);
    }
    frame.set(ctx, 0, slot)?;
    frame.call_service(ctx, 1, "SendMessageW", &[hwnd, LVM_GETIMAGELIST, slot, 0])
}
