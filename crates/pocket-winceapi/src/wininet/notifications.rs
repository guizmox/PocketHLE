//! WinINet completion callbacks reuse the checkpointed WinCE callback frames.
//! Host workers only publish transport state; guest code runs on its owner.
use super::*;
use crate::guest_callbacks::{Frame, WINCE};
pub(super) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", "__PocketHLE_InternetCallback", resume);
    for name in [
        "InternetSetStatusCallbackA",
        "InternetSetStatusCallbackW",
        "InternetSetStatusCallback",
    ] {
        d.register_handler("wininet.dll", name, set);
    }
}
pub(super) fn inherit(ctx: &mut CallCtx<'_>, parent: u32, child: u32, context: u32) {
    let mut value = ctx
        .kernel
        .internet
        .notifications
        .get(&parent)
        .copied()
        .unwrap_or_default();
    value.context = context;
    value.thread = ctx.kernel.current_thread;
    value.pending = PendingNotification::None;
    ctx.kernel.internet.notifications.insert(child, value);
}
fn set(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let callback = ctx.arg_u32(1)?;
    if !ctx.kernel.internet.handles.contains_key(&handle) {
        crate::coredll::set_thread_error(ctx, 6);
        return done(ctx, u32::MAX);
    }
    if callback != 0 && !probe(ctx, callback & !1, 2, Prot::EXEC) {
        crate::coredll::set_thread_error(ctx, 87);
        return done(ctx, u32::MAX);
    }
    let n = ctx.kernel.internet.notifications.entry(handle).or_default();
    let previous = n.callback;
    n.callback = callback;
    done(ctx, previous)
}
pub(crate) fn service(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    if ctx.kernel.internet.notifications.is_empty() {
        return Ok(None);
    }
    let ids: Vec<_> = ctx
        .kernel
        .internet
        .notifications
        .iter()
        .filter(|(_, n)| {
            n.pending != PendingNotification::None && n.thread == ctx.kernel.current_thread
        })
        .map(|(&id, _)| id)
        .collect();
    for id in ids {
        let value = ctx.kernel.internet.notifications[&id];
        let transfer = match ctx.kernel.internet.request(id) {
            Ok(request) => request.transfer.as_mut().ok_or_else(|| {
                KernelError::Dispatch("Pending Internet callback has no transfer".into())
            })?,
            Err(_) => continue,
        };
        let ready = match value.pending {
            PendingNotification::None => continue,
            PendingNotification::Send => transfer.head().map(|head| head.is_some()),
            PendingNotification::ReadReady => {
                transfer.available().map(|(bytes, end)| bytes != 0 || end)
            }
        };
        let ready = match ready {
            Ok(true) => Some(Ok(())),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        };
        let Some(result) = ready else {
            continue;
        };
        if value.callback == 0 || value.context == 0 {
            ctx.kernel
                .internet
                .notifications
                .get_mut(&id)
                .unwrap()
                .pending = PendingNotification::None;
            continue;
        }
        let owner = crate::guest_callbacks::owner(ctx, WINCE.continue_name)?;
        let target = crate::guest_callbacks::service(ctx, "__PocketHLE_InternetCallback")?;
        let f = Frame::enter_at(ctx, WINCE, owner, target)?;
        f.set(ctx, 3, ctx.thunk.thunk_va)?;
        let info = f.address + 48;
        f.set(ctx, 0, u32::from(result.is_ok()))?;
        f.set(ctx, 1, result.err().unwrap_or(0))?;
        f.set(
            ctx,
            2,
            ctx.kernel
                .thread_last_errors
                .get(&ctx.kernel.current_thread)
                .copied()
                .unwrap_or(0),
        )?;
        ctx.kernel
            .internet
            .notifications
            .get_mut(&id)
            .unwrap()
            .pending = PendingNotification::None;
        return f
            .call_args(ctx, 1, value.callback, &[id, value.context, 100, info, 8])
            .map(Some);
    }
    Ok(None)
}

fn resume(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let owner = crate::guest_callbacks::owner(ctx, WINCE.continue_name)?;
    if !Frame::pending(ctx, WINCE)? {
        return Err(KernelError::Dispatch(
            "WinINet callback continuation missing".into(),
        ));
    }
    let f = Frame::enter(ctx, WINCE, owner)?;
    let original = f.arg(ctx, 0)?;
    let last_error = f.get(ctx, 2)?;
    let thunk = f.get(ctx, 3)?;
    f.finish(ctx, original)?;
    ctx.cpu.write_reg(ArmReg::R0, original)?;
    crate::coredll::set_thread_error(ctx, last_error);
    Ok(DispatchOutcome::JumpTo(thunk))
}
