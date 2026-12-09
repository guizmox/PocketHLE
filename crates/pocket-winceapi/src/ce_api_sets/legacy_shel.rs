//! CE 2.11/3 clients call the native shell server through an implicit API set.
use crate::{
    coredll::{do_alloc, do_free, monotonic_ms, park_worker_for_retry, resume_worker_reenter},
    guest_callbacks::{self, Frame, WINCE},
    guest_memory, CallCtx,
};
use pocket_cpu::{regs::ArmReg, Prot};
use pocket_kernel::ce_services::{
    ApiSet, ShellCallKey, ShellCallStatus, LEGACY_SHEL_API_SET, SHELL_PATH_UNITS,
    SHEL_CREATE_EXPLORER_INSTANCE,
};
use pocket_kernel::{DispatchOutcome, KernelError};
use std::time::Duration;

const SHELL_CALLBACK: u32 = u32::from_be_bytes(*b"SHEL");
const TIMEOUT_MS: u64 = 10_000;
const RETRY_MS: u64 = 4;

fn provider(ctx: &CallCtx<'_>) -> Result<Option<(ApiSet, u32)>, u32> {
    let Some(set) = ctx
        .kernel
        .object_handles
        .api_set_provider(LEGACY_SHEL_API_SET)?
    else {
        return Ok(None);
    };
    if set.name != *b"SHEL"
        || set.signature_bits != 32
        || set.signatures.get(SHEL_CREATE_EXPLORER_INSTANCE) != Some(&1)
    {
        return Ok(None);
    }
    let Some(&entry) = set
        .methods
        .get(SHEL_CREATE_EXPLORER_INSTANCE)
        .filter(|&&e| e != 0)
    else {
        return Ok(None);
    };
    Ok(Some((set, entry)))
}

pub(super) fn open(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let services = ctx.kernel.object_handles.services.clone();
    let key = ShellCallKey {
        process: ctx.kernel.object_handles.process_id(),
        thread: ctx.kernel.current_thread,
        stack: ctx.cpu.read_reg(ArmReg::Sp)?,
    };
    let now = monotonic_ms();
    match services.poll_shell_call(key, now) {
        Ok(ShellCallStatus::Complete(Ok(value))) => return Ok(DispatchOutcome::ReturnedR0(value)),
        Ok(ShellCallStatus::Complete(Err(error))) | Err(error) => {
            return super::fail(ctx, error, 0)
        }
        Ok(ShellCallStatus::Waiting) => (),
        Ok(ShellCallStatus::Missing) => {
            let (set, entry) = match provider(ctx) {
                Ok(Some(provider)) => provider,
                Ok(None) => return super::fail(ctx, 120, 0),
                Err(error) => return super::fail(ctx, error, 0),
            };
            let pointer = ctx.arg_u32(0)?;
            let flags = ctx.arg_u32(1)?;
            let Some(path) = guest_memory::text(ctx, pointer, SHELL_PATH_UNITS as u32)? else {
                return super::fail(ctx, 87, 0);
            };
            if set.owner == key.process {
                return if guest_memory::access(ctx, entry & !1, 2, Prot::EXEC)? {
                    Ok(DispatchOutcome::JumpTo(entry))
                } else {
                    super::fail(ctx, 120, 0)
                };
            }
            if let Err(error) =
                services.queue_shell_call(key, set.owner, path, flags, now + TIMEOUT_MS)
            {
                return super::fail(ctx, error, 0);
            }
        }
    }
    if let Some(outcome) = park_worker_for_retry(ctx, now + RETRY_MS)? {
        return Ok(outcome);
    }
    if let Some(outcome) = resume_worker_reenter(ctx)? {
        return Ok(outcome);
    }
    // Let the owning CPU acquire the shared API gate before polling again.
    ctx.kernel.wait_retry_delay = Some(Duration::from_millis(RETRY_MS));
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

pub(crate) fn service(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    if !matches!(ctx.kernel.ce_version, Some((2, 11, _) | (3, _, _))) {
        return Ok(None);
    }
    let pid = ctx.kernel.object_handles.process_id();
    let services = ctx.kernel.object_handles.services.clone();
    let state_error = |_| KernelError::SharedState("WinCE shell service call");
    if Frame::pending(ctx, WINCE)? {
        let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
        let frame = Frame::enter(ctx, WINCE, owner)?;
        if frame.phase(ctx)? != SHELL_CALLBACK {
            return Ok(None);
        }
        let id = u64::from(frame.get(ctx, 0)?) | (u64::from(frame.get(ctx, 1)?) << 32);
        let result = ctx.arg_u32(0)?;
        let first = frame.arg(ctx, 0)?;
        let _ = frame.finish(ctx, first)?;
        ctx.cpu.write_arg(0, first)?;
        services
            .finish_shell_call(pid, id, Ok(result))
            .map_err(state_error)?;
        log::debug!("Legacy SHEL call {id} completed with {result}");
        return Ok(None);
    }
    let Some(call) = services
        .take_shell_call(pid, monotonic_ms())
        .map_err(state_error)?
    else {
        return Ok(None);
    };
    let Some((set, entry)) = provider(ctx).map_err(state_error)? else {
        services
            .finish_shell_call(pid, call.id, Err(120))
            .map_err(state_error)?;
        return Ok(None);
    };
    if set.owner != pid || !guest_memory::access(ctx, entry & !1, 2, Prot::EXEC)? {
        services
            .finish_shell_call(pid, call.id, Err(120))
            .map_err(state_error)?;
        return Ok(None);
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    log::debug!("Legacy SHEL call {} entered provider {pid}", call.id);
    let first = frame.arg(ctx, 0)?;
    let bytes: Vec<_> = call
        .path
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let result = (|| {
        let DispatchOutcome::ReturnedR0(pointer) = do_alloc(ctx, bytes.len() as u32)? else {
            return Ok(None);
        };
        if pointer == 0 {
            return Ok(None);
        }
        if let Err(error) = frame.own(ctx, pointer) {
            do_free(ctx, pointer);
            return Err(error);
        }
        ctx.cpu.write_mem(pointer, &bytes)?;
        frame.set(ctx, 0, call.id as u32)?;
        frame.set(ctx, 1, (call.id >> 32) as u32)?;
        frame
            .call(ctx, SHELL_CALLBACK, entry, [pointer, call.flags, 0, 0])
            .map(Some)
    })();
    if !matches!(&result, Ok(Some(_))) {
        let _ = frame.finish(ctx, first)?;
        services
            .finish_shell_call(pid, call.id, Err(8))
            .map_err(state_error)?;
    }
    result
}
