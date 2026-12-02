//! STGMEDIUM transfers one storage owner, or an explicit IUnknown release owner.
//! Native callbacks reuse COM leases; files are deleted through the private VFS.
use crate::{guest_memory::access, native_com as com, CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};
pub(crate) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("ole32.dll", "ReleaseStgMedium", release);
}
fn release(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if com::active(ctx)? {
        let f = com::enter(ctx)?;
        return com::finish(ctx, f, 0);
    }
    let p = ctx.arg_u32(0)?;
    if !access(ctx, p, 12, Prot::READ | Prot::WRITE)? {
        return Err(KernelError::Dispatch("Invalid STGMEDIUM pointer".into()));
    }
    let words = ctx.cpu.read_mem(p, 12)?;
    let v: [u32; 3] =
        std::array::from_fn(|i| u32::from_le_bytes(words[i * 4..i * 4 + 4].try_into().unwrap()));
    let [kind, value, owner] = v;
    let object = if owner != 0 {
        owner
    } else if matches!(kind, 4 | 8) {
        value
    } else {
        0
    };
    if object != 0 {
        if com::method(ctx, object, 2)?.is_none() {
            return Err(KernelError::Dispatch(
                "Invalid storage release owner".into(),
            ));
        }
        let Some((f, _)) = com::begin(ctx, 32)? else {
            return Err(KernelError::Dispatch(
                "Storage release allocation failed".into(),
            ));
        };
        com::own(ctx, &f, object)?;
        ctx.cpu.write_mem(p, &[0; 12])?;
        return com::release_one(ctx, &f, 0, 1);
    }
    if !matches!(kind, 0 | 1 | 2 | 4 | 8 | 16) {
        return Err(KernelError::Dispatch(format!(
            "Unsupported STGMEDIUM type {kind}"
        )));
    }
    if value == 0 || kind == 0 {
        ctx.cpu.write_mem(p, &[0; 12])?;
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if kind == 1 {
        if ctx.kernel.owns_system_block(value) || ctx.kernel.heap.msize(value).is_none() {
            return Err(KernelError::Dispatch("Invalid storage allocation".into()));
        }
        ctx.cpu.write_mem(p, &[0; 12])?;
        crate::coredll::do_free(ctx, value);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if kind == 2 && (ctx.kernel.owns_system_block(value) || ctx.kernel.heap.msize(value).is_none())
    {
        return Err(KernelError::Dispatch(
            "Invalid storage filename allocation".into(),
        ));
    }
    ctx.cpu.write_mem(p, &[0; 12])?;
    if kind == 2 {
        let path = crate::guest_memory::text(ctx, value, 32768);
        crate::coredll::do_free(ctx, value);
        if let Some(path) = path? {
            if let Err(error) = ctx.kernel.vfs.delete(&path) {
                crate::coredll::set_thread_error(ctx, error);
            }
        } else {
            return Err(KernelError::Dispatch("Invalid storage filename".into()));
        }
    } else {
        crate::coredll::delete_gdi_object(ctx, value)?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}
