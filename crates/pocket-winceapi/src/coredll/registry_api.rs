//! WinCE registry entry points backed by the shared device registry.

use super::{read_wstr, registry_enumeration, vfs_probe_output};
use crate::{CallCtx, WinCeDispatcher};
use pocket_kernel::{DispatchOutcome, KernelError};

pub(super) fn register(d: &mut WinCeDispatcher, dll: &str) {
    // Backed by a real (in-memory) key/value store — see
    // `pocket_kernel::registry`. Pocket PC installers write the paths a
    // game later reads back, so stubbing these out made titles bail:
    // Astraware Bejeweled calls `ExitProcess(0x42)` when
    // `HKLM\SOFTWARE\Apps\Astraware Bejeweled\SaveDir` is missing.
    d.register_handler(dll, "RegOpenKeyExW", reg_open_key_ex_w);
    d.register_handler(dll, "RegCreateKeyExW", reg_create_key_ex_w);
    d.register_handler(dll, "RegQueryValueExW", reg_query_value_ex_w);
    d.register_handler(dll, "RegQueryInfoKeyW", registry_enumeration::query_info);
    d.register_handler(dll, "RegEnumValueW", registry_enumeration::enum_value);
    d.register_handler(dll, "RegEnumKeyExW", reg_enum_key_ex_w);
    d.register_handler(dll, "RegSetValueExW", reg_set_value_ex_w);
    d.register_handler(dll, "RegDeleteValueW", reg_delete_value_w);
    d.register_handler(dll, "RegDeleteKeyW", reg_delete_key_w);
    d.register_handler(dll, "RegCloseKey", reg_close_key);
    d.register_handler(dll, "RegFlushKey", reg_flush_key);
}

/// `ERROR_FILE_NOT_FOUND` — what a real device returns for a key or
/// value that was never written.
const ERROR_NOT_FOUND: u32 = 2;
/// `ERROR_MORE_DATA`.
const ERROR_MORE_DATA: u32 = 234;

fn read_key_path(ctx: &mut CallCtx<'_>, root: u32, subkey_ptr: u32) -> (String, String) {
    let subkey = if subkey_ptr == 0 {
        String::new()
    } else {
        read_wstr(ctx, subkey_ptr, 260)
            .map(|value| String::from_utf16_lossy(&value))
            .unwrap_or_default()
    };
    let path = ctx
        .kernel
        .registry
        .resolve(root, &subkey)
        .unwrap_or_else(|| pocket_kernel::registry::canonical_key(&subkey));
    (subkey, path)
}

fn reg_open_key_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let root = ctx.arg_u32(0)?;
    let subkey_ptr = ctx.arg_u32(1)?;
    let out_key = ctx.arg_u32(4)?;
    let (subkey, path) = read_key_path(ctx, root, subkey_ptr);
    let Some(handle) = ctx.kernel.registry.open(&path) else {
        log::debug!("RegOpenKeyExW(root=0x{root:08x}, {subkey:?}) -> ERROR_FILE_NOT_FOUND");
        crate::startup_trace::note(format_args!(
            "RegOpenKeyExW(root=0x{root:08x}, {subkey:?}) error=2"
        ));
        return Ok(DispatchOutcome::ReturnedR0(ERROR_NOT_FOUND));
    };
    log::debug!("RegOpenKeyExW(root=0x{root:08x}, {subkey:?}) -> 0x{handle:08x}");
    if out_key != 0 {
        ctx.cpu.write_mem(out_key, &handle.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn reg_create_key_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let root = ctx.arg_u32(0)?;
    let subkey_ptr = ctx.arg_u32(1)?;
    let out_key = ctx.arg_u32(7)?;
    let disposition = ctx.arg_u32(8)?;
    let (subkey, path) = read_key_path(ctx, root, subkey_ptr);
    let existed = ctx.kernel.registry.contains_key(&path);
    let handle = ctx.kernel.registry.create_and_open(&path);
    if handle == 0 {
        return Ok(DispatchOutcome::ReturnedR0(8));
    }
    log::debug!("RegCreateKeyExW(root=0x{root:08x}, {subkey:?}) -> 0x{handle:08x}");
    if out_key != 0 {
        ctx.cpu.write_mem(out_key, &handle.to_le_bytes())?;
    }
    if disposition != 0 {
        // REG_OPENED_EXISTING_KEY (2) or REG_CREATED_NEW_KEY (1).
        let value: u32 = if existed { 2 } else { 1 };
        ctx.cpu.write_mem(disposition, &value.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn reg_query_value_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    let value_ptr = ctx.arg_u32(1)?;
    let type_ptr = ctx.arg_u32(3)?;
    let data = ctx.arg_u32(4)?;
    let size_ptr = ctx.arg_u32(5)?;
    let name = if value_ptr == 0 {
        String::new()
    } else {
        read_wstr(ctx, value_ptr, 260)
            .map(|chars| String::from_utf16_lossy(&chars))
            .unwrap_or_default()
    };
    let Some(path) = ctx.kernel.registry.path_for(key) else {
        log::debug!("RegQueryValueExW(0x{key:08x}, {name:?}) -> bad key handle");
        return Ok(DispatchOutcome::ReturnedR0(ERROR_NOT_FOUND));
    };
    // CE6 system components can pass a subkey in the otherwise reserved
    // third argument when querying a predefined root.
    let subkey = ctx.arg_u32(2)?;
    let path = if subkey != 0
        && matches!(ctx.kernel.ce_version, Some((6, _, _)))
        && matches!(key, 0x80000000..=0x80000003)
    {
        read_wstr(ctx, subkey, 260)
            .ok()
            .and_then(|s| String::from_utf16(&s).ok())
            .filter(|s| s.contains('\\'))
            .map_or_else(|| path.clone(), |s| format!(r"{path}\{s}"))
    } else {
        path
    };
    let Some(value) = ctx.kernel.registry.value(&path, &name) else {
        log::debug!("RegQueryValueExW({path}, {name:?}) -> ERROR_FILE_NOT_FOUND");
        crate::startup_trace::note(format_args!("RegQueryValueExW({path}, {name:?}) error=2"));
        return Ok(DispatchOutcome::ReturnedR0(ERROR_NOT_FOUND));
    };
    if ["SaveDir", "InstallDir", "InstlDir"]
        .iter()
        .any(|k| name.eq_ignore_ascii_case(k))
    {
        crate::startup_trace::note(format_args!("RegQueryValueExW {name} found"));
    }
    let (bytes, kind) = match value {
        pocket_kernel::registry::RegistryValue::Raw { kind: 21, bytes } => {
            match crate::ce_indirect::registry_string(ctx, &bytes) {
                Ok(bytes) => (bytes, 1u32),
                Err(error) => return Ok(DispatchOutcome::ReturnedR0(error)),
            }
        }
        value => (value.to_bytes(), value.type_code()),
    };
    log::debug!(
        "RegQueryValueExW({path}, {name:?}) -> type={kind}, {} bytes",
        bytes.len()
    );
    if type_ptr != 0 {
        ctx.cpu.write_mem(type_ptr, &kind.to_le_bytes())?;
    }
    let capacity = if size_ptr != 0 {
        u32::from_le_bytes(ctx.cpu.read_mem(size_ptr, 4)?.try_into().unwrap())
    } else {
        0
    };
    if size_ptr != 0 {
        ctx.cpu
            .write_mem(size_ptr, &(bytes.len() as u32).to_le_bytes())?;
    }
    if data == 0 {
        // Size query — the caller only wanted `*lpcbData`.
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if (capacity as usize) < bytes.len() {
        return Ok(DispatchOutcome::ReturnedR0(ERROR_MORE_DATA));
    }
    ctx.cpu.write_mem(data, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn reg_set_value_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::registry::RegistryValue;
    let key = ctx.arg_u32(0)?;
    let value_ptr = ctx.arg_u32(1)?;
    let kind = ctx.arg_u32(3)?;
    let data = ctx.arg_u32(4)?;
    let size = ctx.arg_u32(5)?;
    let name = if value_ptr == 0 {
        String::new()
    } else {
        let Some(name) = crate::guest_memory::text(ctx, value_ptr, 32768)? else {
            return Ok(DispatchOutcome::ReturnedR0(87));
        };
        name
    };
    let Some(path) = ctx.kernel.registry.path_for(key) else {
        return Ok(DispatchOutcome::ReturnedR0(ERROR_NOT_FOUND));
    };
    // Never publish a silently truncated value or erase its registry type.
    if size > 1024 * 1024 {
        return Ok(DispatchOutcome::ReturnedR0(8));
    }
    if size != 0 && !crate::guest_memory::access(ctx, data, size, pocket_cpu::Prot::READ)? {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    let raw = if size != 0 {
        ctx.cpu.read_mem(data, size)?
    } else {
        Vec::new()
    };
    let value = match kind {
        // Keep the existing string representation for REG_SZ only.
        1 => {
            let units: Vec<u16> = raw
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|unit| *unit != 0)
                .collect();
            RegistryValue::Sz(String::from_utf16_lossy(&units))
        }
        // REG_DWORD
        4 if raw.len() == 4 => {
            RegistryValue::Dword(u32::from_le_bytes(raw[..4].try_into().unwrap()))
        }
        3 => RegistryValue::Binary(raw),
        _ => RegistryValue::Raw { kind, bytes: raw },
    };
    log::debug!("RegSetValueExW({path}, {name:?}) <- type={kind}");
    if !ctx.kernel.registry.set_value(&path, &name, value) {
        return Ok(DispatchOutcome::ReturnedR0(8));
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn reg_delete_key_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let root = ctx.arg_u32(0)?;
    let pointer = ctx.arg_u32(1)?;
    if pointer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    let name = match read_wstr(ctx, pointer, 32768) {
        Ok(units) => String::from_utf16_lossy(&units),
        Err(_) => return Ok(DispatchOutcome::ReturnedR0(87)),
    };
    let status = ctx
        .kernel
        .registry
        .delete_key(root, &name)
        .err()
        .unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(status))
}

fn reg_delete_value_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    let value_ptr = ctx.arg_u32(1)?;
    let name = if value_ptr == 0 {
        String::new()
    } else {
        read_wstr(ctx, value_ptr, 260)
            .map(|chars| String::from_utf16_lossy(&chars))
            .unwrap_or_default()
    };
    let Some(path) = ctx.kernel.registry.path_for(key) else {
        return Ok(DispatchOutcome::ReturnedR0(ERROR_NOT_FOUND));
    };
    let removed = ctx.kernel.registry.delete_value(&path, &name);
    log::debug!("RegDeleteValueW({path}, {name:?}) -> removed={removed}");
    Ok(DispatchOutcome::ReturnedR0(if removed {
        0
    } else {
        ERROR_NOT_FOUND
    }))
}

fn reg_close_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    ctx.kernel.registry.close(key);
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `RegFlushKey(hKey)`
///
/// Flush the shared device registry; return an LSTATUS, not LastError.
fn reg_flush_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    if ctx.kernel.registry.path_for(key).is_none() {
        return Ok(DispatchOutcome::ReturnedR0(6));
    }
    let status = match ctx.kernel.registry.flush() {
        Ok(()) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => 5,
        Err(_) => 29,
    };
    Ok(DispatchOutcome::ReturnedR0(status))
}

fn reg_enum_key_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let key = ctx.arg_u32(0)?;
    let index = ctx.arg_u32(1)?;
    let name = ctx.arg_u32(2)?;
    let length = ctx.arg_u32(3)?;
    let reserved = ctx.arg_u32(4)?;
    let class = ctx.arg_u32(5)?;
    let class_length = ctx.arg_u32(6)?;
    let time = ctx.arg_u32(7)?;
    let Some(path) = ctx.kernel.registry.path_for(key) else {
        return Ok(DispatchOutcome::ReturnedR0(6));
    };
    if reserved != 0
        || !vfs_probe_output(ctx, length, 4)
        || ctx
            .cpu
            .check_guest_access(length, 4, pocket_cpu::Prot::READ)
            .is_err()
        || (class != 0 && class_length == 0)
    {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    let children = ctx.kernel.registry.subkeys(&path);
    let Some(child) = children.get(index as usize) else {
        return Ok(DispatchOutcome::ReturnedR0(259));
    };
    let chars: Vec<_> = child.encode_utf16().collect();
    let capacity = ctx.cpu.read_u32_le(length)?;
    if capacity <= chars.len() as u32 {
        ctx.cpu
            .write_mem(length, &((chars.len() + 1) as u32).to_le_bytes())?;
        return Ok(DispatchOutcome::ReturnedR0(234));
    }
    if !vfs_probe_output(ctx, name, ((chars.len() + 1) * 2) as u32)
        || (class_length != 0 && !vfs_probe_output(ctx, class_length, 4))
        || (class != 0 && !vfs_probe_output(ctx, class, 2))
        || (time != 0 && !vfs_probe_output(ctx, time, 8))
    {
        return Ok(DispatchOutcome::ReturnedR0(87));
    }
    let bytes: Vec<_> = chars
        .iter()
        .copied()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    ctx.cpu.write_mem(name, &bytes)?;
    ctx.cpu
        .write_mem(length, &(chars.len() as u32).to_le_bytes())?;
    if class != 0 {
        ctx.cpu.write_mem(class, &[0, 0])?;
    }
    if class_length != 0 {
        ctx.cpu.write_mem(class_length, &0u32.to_le_bytes())?;
    }
    if time != 0 {
        ctx.cpu.write_mem(time, &[0; 8])?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}
