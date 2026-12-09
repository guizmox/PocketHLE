//! The untouched CE6 Explorer publishes a 74-method shell provider at startup.
//! Preserve its owned method/signature tables rather than returning a fake handle.
use crate::{CallCtx, Handler, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};

pub fn register(d: &mut WinCeDispatcher) {
    d.register_handler(
        "coredll.dll",
        pocket_kernel::LEGACY_SHELL_OPEN_HANDLER,
        legacy_shel::open,
    );
    for (name, handler) in [
        ("CreateAPISet", create as Handler),
        ("RegisterAPISet", publish),
        ("QueryAPISetID", query),
        ("IsAPIReady", ready),
        ("WaitForAPIReady", wait_ready),
        ("__GetUserKData", user_kdata),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
    if pocket_kernel::ce_runtime::native_api_sets_requested() {
        d.register_handler(
            "coredll.dll",
            "RegisterDirectMethods",
            register_direct_methods,
        );
        d.register_handler("coredll.dll", "SetAPIErrorHandler", set_error_handler);
        d.register_handler("coredll.dll", "AFDSocket", afd_socket);
        d.register_handler("coredll.dll", "CreateAPIHandle", create_api_handle);
        d.register_handler("coredll.dll", "VerifyAPIHandle", verify_api_handle);
    }
}
pub(crate) mod legacy_shel;
fn verify_api_handle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let class = ctx.arg_u32(0)?;
    let object = ctx.arg_u32(1)?;
    match ctx.kernel.object_handles.verify_api_object(class, object) {
        Ok(data) => Ok(DispatchOutcome::ReturnedR0(data)),
        Err(error) => fail(ctx, error, 0),
    }
}
fn create_api_handle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let provider = ctx.arg_u32(0)?;
    let data = ctx.arg_u32(1)?;
    match ctx.kernel.object_handles.create_api_object(provider, data) {
        Ok(handle) => Ok(DispatchOutcome::ReturnedR0(handle)),
        Err(error) => fail(ctx, error, 0),
    }
}

pub(crate) fn close_api_handle(
    ctx: &mut CallCtx<'_>,
    handle: u32,
) -> Result<DispatchOutcome, KernelError> {
    let target = match ctx
        .kernel
        .object_handles
        .local_api_object_entry(handle, None, 0)
    {
        Ok(Some((Some(entry), _, data)))
            if crate::guest_memory::access(ctx, entry & !1, 2, Prot::EXEC)? =>
        {
            (entry, data)
        }
        Ok(_) => return fail(ctx, 6, 0),
        Err(error) => return fail(ctx, error, 0),
    };
    match ctx.kernel.object_handles.close_checked(handle) {
        Ok(Some((_, true))) => {
            ctx.cpu.write_reg(pocket_cpu::regs::ArmReg::R0, target.1)?;
            Ok(DispatchOutcome::JumpTo(target.0))
        }
        Ok(Some(_)) => Ok(DispatchOutcome::ReturnedR0(1)),
        Ok(None) => fail(ctx, 6, 0),
        Err(error) => fail(ctx, error, 0),
    }
}
fn afd_socket(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const AFD_API_SET: u8 = 0x53;
    const SOCKET_METHOD: u8 = 2;
    if matches!(ctx.kernel.ce_version, Some((6, _, _))) {
        return Ok(DispatchOutcome::JumpTo(pocket_kernel::ce6_method_address(
            AFD_API_SET,
            SOCKET_METHOD,
        )));
    }
    fail(ctx, 120, u32::MAX)
}
fn set_error_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let entry = ctx.arg_u32(1)?;
    if entry != 0 && !crate::guest_memory::access(ctx, entry & !1, 2, Prot::EXEC)? {
        return fail(ctx, 87, 0);
    }
    let handler = (entry != 0).then_some(entry);
    match ctx
        .kernel
        .object_handles
        .set_api_error_handler(handle, handler)
    {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(error) => fail(ctx, error, 0),
    }
}
fn fail(ctx: &mut CallCtx<'_>, error: u32, result: u32) -> Result<DispatchOutcome, KernelError> {
    crate::coredll::set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(result))
}
fn bytes(ctx: &mut CallCtx<'_>, p: u32, n: u32) -> Result<Option<Vec<u8>>, KernelError> {
    if !crate::guest_memory::access(ctx, p, n, Prot::READ)? {
        return Ok(None);
    }
    Ok(Some(ctx.cpu.read_mem(p, n)?))
}
fn read_methods(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    count: u32,
) -> Result<Option<Vec<u32>>, KernelError> {
    let Some(raw) = bytes(ctx, pointer, count * 4)? else {
        return Ok(None);
    };
    let methods: Vec<_> = raw
        .chunks_exact(4)
        .map(|entry| u32::from_le_bytes(entry.try_into().unwrap()))
        .collect();
    for &entry in &methods {
        if entry != 0 && !crate::guest_memory::access(ctx, entry & !1, 2, Prot::EXEC)? {
            return Ok(None);
        }
    }
    Ok(Some(methods))
}

fn register_direct_methods(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const CE6_KERNEL_MODULE_BASE: u32 = 0xc000_0000;
    let caller = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::Lr)? & !1;
    // The test loader identifies its resident kernel modules by their ROM
    // address range. The user-mode COREDLL export always fails.
    let kernel_provider = matches!(ctx.kernel.ce_version, Some((6, _, _)))
        && ctx.kernel.modules.iter().any(|module| {
            module.base >= CE6_KERNEL_MODULE_BASE
                && caller
                    .checked_sub(module.base)
                    .is_some_and(|offset| offset < module.image_size)
        });
    if !kernel_provider {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let handle = ctx.arg_u32(0)?;
    let pointer = ctx.arg_u32(1)?;
    let count = match ctx.kernel.object_handles.api_set_method_count(handle) {
        Ok(count) => count,
        Err(error) => return fail(ctx, error, 0),
    };
    let Some(methods) = read_methods(ctx, pointer, count as u32)? else {
        return fail(ctx, 87, 0);
    };
    match ctx
        .kernel
        .object_handles
        .register_direct_api_methods(handle, methods)
    {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(error) => fail(ctx, error, 0),
    }
}

fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name_ptr = ctx.arg_u32(0)?;
    let count = ctx.arg_u32(1)?;
    let methods_ptr = ctx.arg_u32(2)?;
    let signatures_ptr = ctx.arg_u32(3)?;
    if count == 0 || count > 256 {
        return fail(ctx, 87, 0);
    }
    let Some(name) = bytes(ctx, name_ptr, 4)? else {
        return fail(ctx, 87, 0);
    };
    let name: [u8; 4] = name.try_into().unwrap();
    let Some(methods) = read_methods(ctx, methods_ptr, count)? else {
        return fail(ctx, 87, 0);
    };
    let bits = match ctx.kernel.object_handles.services.api_set_signature_bits() {
        Ok(bits) => bits,
        Err(e) => return fail(ctx, e, 0),
    };
    let width = u32::from(bits / 8);
    let Some(raw) = bytes(ctx, signatures_ptr, count * width)? else {
        return fail(ctx, 87, 0);
    };
    let signatures = raw
        .chunks_exact(width as usize)
        .map(|p| {
            if width == 8 {
                u64::from_le_bytes(p.try_into().unwrap())
            } else {
                u64::from(u32::from_le_bytes(p.try_into().unwrap()))
            }
        })
        .collect();
    let handle =
        match ctx
            .kernel
            .object_handles
            .create_api_set(name, methods, signatures, (width * 8) as u8)
        {
            Ok(h) => h,
            Err(e) => return fail(ctx, e, 0),
        };
    Ok(DispatchOutcome::ReturnedR0(handle))
}
fn publish(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let id = ctx.arg_u32(1)?;
    match ctx.kernel.object_handles.register_api_set(handle, id) {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(error) => fail(ctx, error, 0),
    }
}
fn query(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let Some(data) = bytes(ctx, pointer, 4)? else {
        return fail(ctx, 87, u32::MAX);
    };
    match ctx
        .kernel
        .object_handles
        .query_api_set(data.try_into().unwrap())
    {
        Ok(id) => Ok(DispatchOutcome::ReturnedR0(id.unwrap_or(u32::MAX))),
        Err(e) => fail(ctx, e, u32::MAX),
    }
}

fn available(ctx: &CallCtx<'_>, id: u32) -> Result<bool, u32> {
    if ctx.kernel.object_handles.api_set_provider(id)?.is_some() {
        return Ok(true);
    }
    // These API sets have HLE providers; a DLL present in the image alone does
    // not advertise networking, telephony or services.exe as running.
    Ok(match ctx.kernel.ce_version {
        Some((6, _, _)) => matches!(id, 0 | 80 | 81 | 83 | 84 | 85 | 91),
        Some(_) => matches!(id, 0 | 2 | 3 | 6 | 7 | 8 | 14),
        None => false,
    })
}
fn ready(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    if id >= 128 {
        return fail(ctx, 87, 0);
    }
    match available(ctx, id) {
        Ok(ready) => Ok(DispatchOutcome::ReturnedR0(u32::from(ready))),
        Err(error) => fail(ctx, error, 0),
    }
}
fn wait_ready(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    let timeout = ctx.arg_u32(1)?;
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::Sp)?,
    );
    if id >= 128 {
        ctx.kernel.wait_deadlines.remove(&key);
        return fail(ctx, 87, u32::MAX);
    }
    match available(ctx, id) {
        Ok(true) => {
            ctx.kernel.wait_deadlines.remove(&key);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        Err(error) => {
            ctx.kernel.wait_deadlines.remove(&key);
            return fail(ctx, error, u32::MAX);
        }
        Ok(false) => {}
    }
    let now = crate::coredll::monotonic_ms();
    let deadline = *ctx.kernel.wait_deadlines.entry(key).or_insert_with(|| {
        if timeout == u32::MAX {
            u64::MAX
        } else {
            now.saturating_add(u64::from(timeout))
        }
    });
    if now >= deadline {
        ctx.kernel.wait_deadlines.remove(&key);
        return Ok(DispatchOutcome::ReturnedR0(258));
    }
    // Reuse the ordinary guest-clock deadline and scheduler continuation. No
    // host Instant or parallel API-wait registry needs snapshot serialization.
    if let Some(outcome) = crate::coredll::park_worker_for_retry(ctx, now.saturating_add(1))? {
        return Ok(outcome);
    }
    if let Some(outcome) = crate::coredll::resume_worker_reenter(ctx)? {
        return Ok(outcome);
    }
    std::thread::sleep(std::time::Duration::from_millis(1));
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}
fn user_kdata(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let offset = ctx.arg_u32(0)?;
    if offset % 4 != 0 || offset > 0x800 - 4 {
        return fail(ctx, 87, 0);
    }
    ctx.kernel.sync_thread_tls(ctx.cpu)?;
    let value = ctx
        .cpu
        .read_u32_le(pocket_kernel::USER_KDATA_STRUCT_VA + offset)?;
    Ok(DispatchOutcome::ReturnedR0(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    #[test]
    fn provider_signature_width_follows_device_abi_and_invalid_memory_never_creates_a_handle() {
        for bits in [32, 64] {
            let (mut cpu, mut k, mut d) = setup();
            k.object_handles
                .services
                .configure_api_set_abi(if bits == 64 {
                    pocket_kernel::ce_services::ApiSetAbi::Ce6
                } else {
                    pocket_kernel::ce_services::ApiSetAbi::Ce5
                })
                .unwrap();
            cpu.map_region(0x8000, 4096, Prot::READ | Prot::EXEC)
                .unwrap();
            cpu.write_mem(0x1000, b"TEST").unwrap();
            cpu.write_mem(0x1100, &0x8001u32.to_le_bytes()).unwrap();
            cpu.write_mem(0x1200, &0x1234567887654321u64.to_le_bytes())
                .unwrap();
            let DispatchOutcome::ReturnedR0(h) = call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "CreateAPISet",
                &[0x1000, 1, 0x1100, 0x1200],
            ) else {
                panic!()
            };
            assert_ne!(h, 0);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "RegisterAPISet",
                    &[h, 55]
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "WaitForSingleObject",
                    &[h, 0]
                ),
                DispatchOutcome::ReturnedR0(u32::MAX)
            );
            let set = k.object_handles.api_set_provider(55).unwrap().unwrap();
            assert_eq!(set.signature_bits, bits);
            assert_eq!(
                set.signatures[0],
                if bits == 64 {
                    0x1234567887654321
                } else {
                    0x87654321
                }
            );
            let n = k.object_handles.owned().len();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "CreateAPISet",
                    &[0x1000, 257, 0x1100, 0x1200]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(n, k.object_handles.owned().len());
        }
    }
}
