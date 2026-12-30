//! Own the CE3 CFileDialog buffers while using the shared WinCE file picker.
use super::callbacks::Frame;
use super::*;
use pocket_cpu::regs::ArmReg;

pub(super) const OBJECT_SIZE: u32 = 0x35c;
const OFN: u32 = 0x7c;
const FILTER: u32 = 0xcc;
const TITLE: u32 = 0xd0;
const PATH: u32 = 0x150;
const OPEN: u32 = 0xc8;

pub(super) const EXPORTS: &[super::Export] = &[
    (98, "??0CFileDialog@@QAA@HPBG0K0PAVCWnd@@@Z", construct),
    (1080, "?DoModal@CFileDialog@@UAAHXZ", modal),
    (1415, "?GetPathName@CFileDialog@@QBA?AVCString@@XZ", path),
    (
        1470,
        "?GetRuntimeClass@CFileDialog@@UBAPAUCRuntimeClass@@XZ",
        runtime,
    ),
];

fn construct(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (object, open, extension, initial) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    let (flags, filter, parent) = (ctx.arg_u32(4)?, ctx.arg_u32(5)?, ctx.arg_u32(6)?);
    let mut filter_units = super::strings::wide(ctx, filter)?;
    for ch in &mut filter_units {
        if *ch == u16::from(b'|') {
            *ch = 0;
        }
    }
    // CString supplies the final terminator. Keep an additional one inside the
    // counted buffer for OPENFILENAME's list of description/pattern pairs.
    if filter != 0 && filter_units.last() != Some(&0) {
        filter_units.push(0);
    }
    let initial = super::strings::wide(ctx, initial)?
        .into_iter()
        .take(259)
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    super::windows::initialize_target(ctx, object, "CFileDialog", OBJECT_SIZE)?;
    new_string(ctx, object + FILTER, &filter_units)?;
    let filter = if filter == 0 {
        0
    } else {
        word(ctx, object + FILTER)?
    };
    for (offset, value) in [
        (0x48, 1),
        (0x50, 12),
        (0x70, parent),
        (OPEN, open),
        (OFN, 76),
        (OFN + 12, filter),
        (OFN + 24, 1),
        (OFN + 28, object + PATH),
        (OFN + 32, 260),
        (OFN + 36, object + TITLE),
        (OFN + 40, 64),
        (OFN + 52, flags | 0x20),
        (OFN + 60, extension),
    ] {
        put(ctx, object + offset, value)?;
    }
    ctx.cpu.write_mem(object + PATH, &initial)?;
    Ok(DispatchOutcome::ReturnedR0(object))
}

fn modal(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    let object = frame.arg(ctx, 0)?;
    if !frame.fresh {
        let result = ctx.cpu.read_reg(ArmReg::R0)?;
        return frame.finish(ctx, if result != 0 { 1 } else { 2 });
    }
    let parent = word(ctx, object + 0x70)?;
    let owner = if parent != 0 {
        word(ctx, parent + 0x20)?
    } else {
        ctx.kernel.active_window()
    };
    put(ctx, object + OFN + 4, owner)?;
    let service = if word(ctx, object + OPEN)? != 0 {
        "GetOpenFileNameW"
    } else {
        "GetSaveFileNameW"
    };
    frame.call_service(ctx, 1, service, &[object + OFN])
}

fn path(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (object, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let pointer = word(ctx, object + OFN + 28)?;
    let capacity = word(ctx, object + OFN + 32)?;
    let text = super::strings::wide_bounded(ctx, pointer, capacity)?;
    new_string(ctx, out, &text)?;
    Ok(DispatchOutcome::ReturnedR0(out))
}

fn runtime(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(super::classes::runtime(
        ctx,
        "CFileDialog",
    )?))
}

pub(super) fn deleting(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    let object = frame.arg(ctx, 0)?;
    let flags = frame.arg(ctx, 1)?;
    if frame.fresh {
        if flags & 2 != 0 {
            return Err(KernelError::Dispatch(
                "MFC CFileDialog vector deletion is not implemented".into(),
            ));
        }
        release_string(ctx, object + FILTER)?;
        return frame.call_service(ctx, 1, super::window_lifetime::DESTRUCT, &[object]);
    }
    if flags & 1 != 0 {
        ctx.kernel.heap.free(object);
    }
    frame.finish(ctx, object)
}
