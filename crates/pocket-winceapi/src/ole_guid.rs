//! Shared Windows GUID codec and task-allocated OLE strings.
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::registry::RegistryValue;
use pocket_kernel::{DispatchOutcome, KernelError};
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for name in ["StringFromCLSID", "StringFromIID"] {
        d.register_handler("ole32.dll", name, string_from_clsid);
    }
    for name in ["CLSIDFromString", "IIDFromString"] {
        d.register_handler("ole32.dll", name, clsid_from_string);
    }
    d.register_handler("ole32.dll", "CLSIDFromProgID", clsid_from_prog_id);
    d.register_handler("ole32.dll", "ProgIDFromCLSID", prog_id_from_clsid);
    d.register_handler("ole32.dll", "StringFromGUID2", string_from_guid2);
}
pub(crate) fn guid_string(bytes: &[u8]) -> String {
    pocket_pe::typelib::guid_string(bytes.try_into().expect("validated GUID extent"))
}

fn read_guid(ctx: &mut CallCtx<'_>, guid: u32) -> Result<Option<[u8; 16]>, KernelError> {
    if !crate::native_com::access(ctx, guid, 16, Prot::READ)? {
        return Ok(None);
    }
    let mut bytes = [0; 16];
    ctx.cpu.read_mem_into(guid, &mut bytes)?;
    Ok(Some(bytes))
}

fn wide_string_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn read_guid_string(ctx: &mut CallCtx<'_>, guid: u32) -> Result<Option<Vec<u8>>, KernelError> {
    Ok(read_guid(ctx, guid)?.map(|bytes| wide_string_bytes(&guid_string(&bytes))))
}

// Portable Explorer builds shell namespace paths from CLSIDs. Its native
// idlist code copies this allocated string and releases it with CoTaskMemFree.
fn string_from_clsid(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const INVALID: u32 = 0x8007_0057;
    let guid = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    if !crate::native_com::access(ctx, output, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    ctx.cpu.write_mem(output, &0u32.to_le_bytes())?;
    let Some(bytes) = read_guid_string(ctx, guid)? else {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    };
    publish_task_string(ctx, output, &bytes)
}

fn publish_task_string(
    ctx: &mut CallCtx<'_>,
    output: u32,
    bytes: &[u8],
) -> Result<DispatchOutcome, KernelError> {
    const OUT_OF_MEMORY: u32 = 0x8007_000e;
    let DispatchOutcome::ReturnedR0(pointer) = crate::coredll::do_alloc(ctx, bytes.len() as u32)?
    else {
        return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
    };
    if pointer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
    }
    let write = ctx
        .cpu
        .write_mem(pointer, bytes)
        .and_then(|()| ctx.cpu.write_mem(output, &pointer.to_le_bytes()));
    if let Err(error) = write {
        crate::coredll::do_free(ctx, pointer);
        return Err(error.into());
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn string_from_guid2(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let guid = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let capacity = ctx.arg_u32(2)?;
    if output == 0
        || (capacity as i32) < 39
        || !crate::native_com::access(ctx, output, 78, Prot::WRITE)?
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(bytes) = read_guid_string(ctx, guid)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    ctx.cpu.write_mem(output, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(39))
}

pub(crate) fn parse_guid(text: &[u16]) -> Option<[u8; 16]> {
    if text.len() != 38
        || text[0] != b'{' as u16
        || text[37] != b'}' as u16
        || [9, 14, 19, 24].iter().any(|&i| text[i] != b'-' as u16)
    {
        return None;
    }
    let mut digits = Vec::with_capacity(32);
    for (i, &unit) in text.iter().enumerate().take(37).skip(1) {
        if [9, 14, 19, 24].contains(&i) {
            continue;
        }
        digits.push(char::from_u32(u32::from(unit))?.to_digit(16)? as u8);
    }
    let mut bytes = [0; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        *byte = pair[0] * 16 + pair[1];
    }
    bytes[..4].reverse();
    bytes[4..6].reverse();
    bytes[6..8].reverse();
    Some(bytes)
}

fn clsid_from_prog_id(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let input = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    if !crate::guest_memory::access(ctx, output, 16, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    }
    let guid = if let Some(name) = crate::guest_memory::text(ctx, input, 256)?
        .filter(|name| !name.is_empty() && !name.contains(['\\', '/']))
    {
        let key = format!(r"HKCR\{name}\CLSID");
        match default_registry_value(ctx, &key) {
            Some(RegistryValue::Sz(text)) => parse_guid(&text.encode_utf16().collect::<Vec<_>>()),
            _ => None,
        }
    } else {
        None
    };
    ctx.cpu.write_mem(output, &guid.unwrap_or([0; 16]))?;
    Ok(DispatchOutcome::ReturnedR0(if guid.is_some() {
        0
    } else {
        0x8004_01f3
    }))
}

fn default_registry_value(ctx: &CallCtx<'_>, key: &str) -> Option<RegistryValue> {
    let registry = &ctx.kernel.registry;
    registry
        .value(key, "default")
        .or_else(|| registry.value(key, ""))
}

fn prog_id_from_clsid(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const INVALID: u32 = 0x8007_0057;
    const CLASS_NOT_REGISTERED: u32 = 0x8004_0154;
    const READ_REGISTRY_FAILED: u32 = 0x8004_0150;
    let guid = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    if !crate::native_com::access(ctx, output, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let guid = read_guid(ctx, guid)?;
    ctx.cpu.write_mem(output, &0u32.to_le_bytes())?;
    let Some(guid) = guid else {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    };
    let key = format!(r"HKCR\CLSID\{}\ProgID", guid_string(&guid));
    match default_registry_value(ctx, &key) {
        Some(RegistryValue::Sz(name)) if !name.is_empty() && !name.contains('\0') => {
            publish_task_string(ctx, output, &wide_string_bytes(&name))
        }
        Some(_) => Ok(DispatchOutcome::ReturnedR0(READ_REGISTRY_FAILED)),
        None => Ok(DispatchOutcome::ReturnedR0(CLASS_NOT_REGISTERED)),
    }
}

fn clsid_from_string(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let input = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    if !crate::native_com::access(ctx, output, 16, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    }
    let guid = if input == 0 {
        Some([0; 16])
    } else {
        let mut text = Vec::new();
        let mut terminated = false;
        for i in 0..39 {
            let Some(address) = input.checked_add(i * 2) else {
                break;
            };
            if !crate::native_com::access(ctx, address, 2, Prot::READ)? {
                break;
            }
            let bytes = ctx.cpu.read_mem(address, 2)?;
            let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
            if unit == 0 {
                terminated = true;
                break;
            }
            text.push(unit);
        }
        terminated.then(|| parse_guid(&text)).flatten()
    };
    let Some(guid) = guid else {
        return Ok(DispatchOutcome::ReturnedR0(0x8004_01f3));
    };
    ctx.cpu.write_mem(output, &guid)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn prog_id_from_clsid_publishes_task_memory_only_on_success() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        kernel.heap = pocket_kernel::Heap::new(0x50000000, 0x10000);
        let clsid = [0x12; 16];
        let key = format!(r"HKCR\CLSID\{}\ProgID", guid_string(&clsid));
        cpu.write_mem(0x1100, &clsid).unwrap();
        let free = kernel.heap.free_bytes();

        for (value, expected) in [
            (None, 0x8004_0154),
            (Some(RegistryValue::Dword(1)), 0x8004_0150),
        ] {
            if let Some(value) = value {
                assert!(kernel.registry.set_value(&key, "", value));
            }
            cpu.write_mem(0x1200, &[0xff; 4]).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "ole32.dll",
                    "ProgIDFromCLSID",
                    &[0x1100, 0x1200],
                ),
                DispatchOutcome::ReturnedR0(expected)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0);
            assert_eq!(kernel.heap.free_bytes(), free);
        }

        let name = "Test.Document.1";
        assert!(kernel
            .registry
            .set_value(&key, "", RegistryValue::Sz(name.into())));
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "ProgIDFromCLSID",
                &[0x1100, 0x1200],
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let pointer = cpu.read_u32_le(0x1200).unwrap();
        let expected = wide_string_bytes(name);
        assert_eq!(
            cpu.read_mem(pointer, expected.len() as u32).unwrap(),
            expected
        );
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "ole32.dll",
            "CoTaskMemFree",
            &[pointer],
        );
        assert_eq!(kernel.heap.free_bytes(), free);
    }

    #[test]
    fn guid_conversion_uses_com_byte_order_and_task_memory_ownership() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        k.heap = pocket_kernel::Heap::new(0x50000000, 0x10000);
        let bytes = [
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
            0xff, 0,
        ];
        assert_eq!(
            parse_guid(&guid_string(&bytes).encode_utf16().collect::<Vec<_>>()),
            Some(bytes)
        );
        cpu.write_mem(0x1100, &bytes).unwrap();
        let free = k.heap.free_bytes();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "StringFromCLSID",
                &[0x1100, 0x1200]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let p = cpu.read_u32_le(0x1200).unwrap();
        assert_eq!(k.heap.msize(p), Some(78));
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "CLSIDFromString",
                &[p, 0x1300]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1300, 16).unwrap(), bytes);
        call(&mut cpu, &mut k, &mut d, "ole32.dll", "CoTaskMemFree", &[p]);
        assert_eq!(k.heap.free_bytes(), free);
        cpu.write_mem(0x1400, &[0x41, 0, 0, 0]).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "IIDFromString",
                &[0x1400, 0x1300]
            ),
            DispatchOutcome::ReturnedR0(0x800401f3)
        );
        assert_eq!(cpu.read_mem(0x1300, 16).unwrap(), bytes);
    }
}
