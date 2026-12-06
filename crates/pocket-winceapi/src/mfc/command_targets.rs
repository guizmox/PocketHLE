//! Shared CCmdTarget base teardown for windows and framework threads.
use super::callbacks::Frame;
use super::*;
pub(super) const DESTRUCT: &str = "__PocketHLE_MFC_DestructTarget";
pub(super) const EXPORTS: &[(u16, &str, crate::Handler)] = &[
    (226, "??1CCmdTarget@@UAA@XZ", destruct),
    (815, "?BeginWaitCursor@CCmdTarget@@QAAXXZ", begin_wait),
    (1138, "?EndWaitCursor@CCmdTarget@@QAAXXZ", end_wait),
];
pub(super) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", DESTRUCT, destruct);
}
fn destruct(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = Frame::enter(ctx)?;
    let o = f.arg(ctx, 0)?;
    if f.fresh {
        ctx.cpu
            .check_guest_access(o, 32, pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE)?;
        let table = super::classes::vtable(ctx, "CCmdTarget")?;
        put(ctx, o, table)?;
        let interface = word(ctx, o + 0x10)?;
        if interface != 0 {
            let target = word(ctx, interface + 0x1c)?;
            return f.call_args(ctx, 1, target, &[o + 0x10]);
        }
    }
    put(ctx, o + 0x1c, 0)?;
    let table = super::classes::vtable(ctx, "CObject")?;
    put(ctx, o, table)?;
    f.finish(ctx, o)
}
fn begin_wait(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    change_wait(ctx, 1)
}
fn end_wait(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    change_wait(ctx, u32::MAX)
}
fn change_wait(ctx: &mut CallCtx<'_>, code: u32) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    if !frame.fresh {
        return frame.finish(ctx, 0);
    }
    let module = super::application::state(ctx)?;
    let app = word(ctx, module + 4)?;
    if app == 0 {
        return frame.finish(ctx, 0);
    }
    frame.call_virtual(ctx, 1, app, 36, &[code])
}
