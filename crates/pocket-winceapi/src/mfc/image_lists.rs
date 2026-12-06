//! MFC wrappers over the common-control image-list service.
use super::handle_maps::Kind;
use super::*;
use pocket_cpu::Prot;

pub(super) const CLEAR_TEMP: &str = "__PocketHLE_MFC_ImageList_ClearTemporary";
pub(super) const EXPORTS: &[super::Export] = &[
    (112, "??0CImageList@@QAA@XZ", construct),
    (249, "??1CImageList@@UAA@XZ", destruct),
    (801, "?Attach@CImageList@@QAAHPAU_IMAGELIST@@@Z", attach),
    (913, "?Create@CImageList@@QAAHHHIHH@Z", create),
    (1062, "?Detach@CImageList@@QAAPAU_IMAGELIST@@XZ", detach),
    (
        1205,
        "?FromHandle@CImageList@@SAPAV1@PAU_IMAGELIST@@@Z",
        from_handle,
    ),
    (1046, "?DeleteTempMap@CImageList@@SAXXZ", clear_temporary),
    (
        1480,
        "?GetRuntimeClass@CImageList@@UBAPAUCRuntimeClass@@XZ",
        runtime,
    ),
];

pub(super) fn permanent(ctx: &CallCtx<'_>, handle: u32) -> Result<bool, KernelError> {
    let owner = super::application::owner(ctx)?;
    Ok(handle != 0
        && ctx.kernel.dynamic_exports[&owner].contains_key(&Kind::ImageList.root(ctx, handle)))
}

fn runtime(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(super::classes::runtime(
        ctx,
        "CImageList",
    )?))
}

pub(super) fn register(dispatcher: &mut WinCeDispatcher) {
    dispatcher.register_handler("coredll.dll", CLEAR_TEMP, clear_temporary);
}

fn construct(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    ctx.cpu.check_guest_access(object, 8, Prot::WRITE)?;
    let table = super::classes::vtable(ctx, "CImageList")?;
    put(ctx, object, table)?;
    put(ctx, object + 4, 0)?;
    Ok(DispatchOutcome::ReturnedR0(object))
}

fn bind(ctx: &mut CallCtx<'_>, object: u32, handle: u32) -> Result<bool, KernelError> {
    ctx.cpu
        .check_guest_access(object, 8, Prot::READ | Prot::WRITE)?;
    let owner = super::application::owner(ctx)?;
    let key = Kind::ImageList.root(ctx, handle);
    if handle == 0
        || !ctx.kernel.gdi.image_lists.contains_key(&handle)
        || word(ctx, object + 4)? != 0
        || ctx.kernel.dynamic_exports[&owner].contains_key(&key)
    {
        return Ok(false);
    }
    put(ctx, object + 4, handle)?;
    ctx.kernel
        .dynamic_exports
        .get_mut(&owner)
        .unwrap()
        .insert(key, object);
    Ok(true)
}

fn attach(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (object, handle) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    Ok(DispatchOutcome::ReturnedR0(u32::from(bind(
        ctx, object, handle,
    )?)))
}

fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    ctx.cpu
        .check_guest_access(object, 8, Prot::READ | Prot::WRITE)?;
    if word(ctx, object + 4)? != 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (width, height) = (ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let handle = ctx.kernel.gdi.create_image_list(width, height);
    let result = bind(ctx, object, handle);
    if !matches!(result, Ok(true)) && handle != 0 {
        crate::coredll::images::destroy_list(ctx.kernel, handle);
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(result?)))
}

fn detach_handle(ctx: &mut CallCtx<'_>, object: u32) -> Result<u32, KernelError> {
    ctx.cpu
        .check_guest_access(object, 8, Prot::READ | Prot::WRITE)?;
    let handle = word(ctx, object + 4)?;
    let owner = super::application::owner(ctx)?;
    let key = Kind::ImageList.root(ctx, handle);
    put(ctx, object + 4, 0)?;
    let exports = ctx.kernel.dynamic_exports.get_mut(&owner).unwrap();
    if exports.get(&key) == Some(&object) {
        exports.remove(&key);
    }
    Ok(handle)
}

fn detach(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(detach_handle(ctx, object)?))
}

fn destruct(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let table = super::classes::vtable(ctx, "CObject")?;
    let handle = detach_handle(ctx, object)?;
    if handle != 0 {
        crate::coredll::images::destroy_list(ctx.kernel, handle);
    }
    put(ctx, object, table)?;
    Ok(DispatchOutcome::ReturnedR0(object))
}

pub(super) fn deleting(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    if flags & 2 != 0 {
        return Err(KernelError::Dispatch(
            "MFC CImageList vector deletion is not implemented".into(),
        ));
    }
    let outcome = destruct(ctx)?;
    if flags & 1 != 0 {
        ctx.kernel.heap.free(object);
    }
    Ok(outcome)
}

fn from_handle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(
        super::handle_maps::from_handle(ctx, Kind::ImageList, handle)?,
    ))
}

fn clear_temporary(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    super::handle_maps::clear_temporary(ctx, Kind::ImageList)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{framework_setup, result};
    use crate::bluetooth::tests::call;

    #[test]
    fn image_list_detach_transfers_ownership_and_destructor_releases_it() {
        let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
        let objects = [0x2200, 0x2210];
        let handle;
        {
            let mut invoke = |name, args: &[u32]| {
                result(call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "mfcce300.dll",
                    name,
                    args,
                ))
            };
            for object in objects {
                assert_eq!(invoke("ord:112", &[object]), object);
            }
            assert_eq!(invoke("ord:913", &[objects[0], 16, 16, 0, 0, 0]), 1);
            handle = invoke("ord:1062", &[objects[0]]);
            assert_ne!(handle, 0);
            assert_eq!(invoke("ord:801", &[objects[1], handle]), 1);
            assert_eq!(invoke("ord:1205", &[handle]), objects[1]);
            assert_eq!(invoke("ord:801", &[objects[0], handle]), 0);
            invoke("ord:249", &[objects[0]]);
        }
        assert!(kernel.gdi.image_lists.contains_key(&handle));
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "mfcce300.dll",
            "ord:249",
            &[objects[1]],
        );
        assert!(!kernel.gdi.image_lists.contains_key(&handle));
    }
}
