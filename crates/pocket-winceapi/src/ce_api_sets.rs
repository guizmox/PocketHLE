//! The untouched CE6 Explorer publishes a 74-method shell provider at startup.
//! Preserve its owned method/signature tables rather than returning a fake handle.
use crate::{CallCtx, Handler, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};

pub fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("CreateAPISet", create as Handler),
        ("RegisterAPISet", publish),
        ("QueryAPISetID", query),
        ("IsAPIReady", ready),
    ] {
        d.register_handler("coredll.dll", name, handler);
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
    let Some(raw) = bytes(ctx, methods_ptr, count * 4)? else {
        return fail(ctx, 87, 0);
    };
    let methods: Vec<_> = raw
        .chunks_exact(4)
        .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    for &m in &methods {
        if m != 0 && !crate::guest_memory::access(ctx, m & !1, 2, Prot::EXEC)? {
            return fail(ctx, 87, 0);
        }
    }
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

fn ready(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    match ctx.kernel.object_handles.api_set_provider(id) {
        Ok(p) => Ok(DispatchOutcome::ReturnedR0(u32::from(p.is_some()))),
        Err(e) => fail(ctx, e, 0),
    }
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
