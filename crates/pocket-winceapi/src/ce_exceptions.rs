//! A native C++ throw must never resume as a successful coredll return.
//! MFC HLE exceptions retain their separate, implemented runtime unwinder.
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::{Cpu, CpuError, Prot};
use pocket_kernel::{DispatchOutcome, KernelError};
const CPP_EXCEPTION: u32 = 0xe06d7363;
pub fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", "__CxxThrowException", throw);
}
fn read(cpu: &mut dyn Cpu, p: u32, n: u32) -> Result<Option<Vec<u8>>, KernelError> {
    if p == 0 || p.checked_add(n).is_none() {
        return Ok(None);
    }
    match cpu.check_guest_access(p, n, Prot::READ) {
        Ok(()) => Ok(Some(cpu.read_mem(p, n)?)),
        Err(e @ CpuError::ImageOutOfMemory { .. }) => Err(e.into()),
        Err(_) => Ok(None),
    }
}
fn exception_type(cpu: &mut dyn Cpu, p: u32) -> Result<Option<String>, KernelError> {
    let Some(info) = read(cpu, p, 16)? else {
        return Ok(None);
    };
    let catches = u32::from_le_bytes(info[12..].try_into().unwrap());
    let Some(catches) = read(cpu, catches, 8)? else {
        return Ok(None);
    };
    let count = u32::from_le_bytes(catches[..4].try_into().unwrap());
    if !(1..=64).contains(&count) {
        return Ok(None);
    }
    let ty = u32::from_le_bytes(catches[4..].try_into().unwrap());
    let Some(ty) = read(cpu, ty, 8)? else {
        return Ok(None);
    };
    let p = u32::from_le_bytes(ty[4..].try_into().unwrap());
    let Some(p) = p.checked_add(8) else {
        return Ok(None);
    };
    let mut name = Vec::new();
    for i in 0..512 {
        let Some(p) = p.checked_add(i) else {
            return Ok(None);
        };
        let Some(byte) = read(cpu, p, 1)? else {
            return Ok(None);
        };
        let byte = byte[0];
        if byte == 0 {
            return Ok(String::from_utf8(name).ok().filter(|s| !s.is_empty()));
        }
        if !byte.is_ascii_graphic() {
            return Ok(None);
        }
        name.push(byte);
    }
    Ok(None)
}
fn throw(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let info = ctx.arg_u32(1)?;
    let name = exception_type(ctx.cpu, info)?.unwrap_or_else(|| "unknown type".into());
    log::error!("Unhandled native C++ exception 0x{CPP_EXCEPTION:08x}: {name} (object=0x{object:08x}, ThrowInfo=0x{info:08x}); native C++ unwinding is unavailable");
    ctx.kernel.record_process_exit(CPP_EXCEPTION);
    Ok(DispatchOutcome::Halt)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    #[test]
    fn native_throw_halts_even_with_bad_metadata() {
        let (mut cpu, mut k, mut d) = setup();
        for p in [0, 0xfffffff8, 0x6000] {
            assert_eq!(exception_type(&mut cpu, p).unwrap(), None);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "__CxxThrowException",
                    &[0, p]
                ),
                DispatchOutcome::Halt
            );
            assert_eq!(k.process_exit_code, Some(CPP_EXCEPTION));
        }
    }
}
