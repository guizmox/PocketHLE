//! WinCE file version resource queries.

use super::read_wstr;
use crate::{CallCtx, WinCeDispatcher};
use pocket_kernel::{DispatchOutcome, KernelError};
use pocket_pe::ResourceKey;

pub(super) fn register(d: &mut WinCeDispatcher, dll: &str) {
    d.register_handler(dll, "GetFileVersionInfoSizeW", get_file_version_info_size_w);
    d.register_handler(dll, "GetFileVersionInfoW", get_file_version_info_w);
    d.register_handler(dll, "VerQueryValueW", ver_query_value_w);
}

fn read_file_version_resource(ctx: &mut CallCtx<'_>, file_ptr: u32) -> Option<Vec<u8>> {
    use std::io::Read;

    if file_ptr == 0 || file_ptr > u32::MAX - 520 {
        return None;
    }
    let file = String::from_utf16(&read_wstr(ctx, file_ptr, 260).ok()?).ok()?;
    if file.is_empty() {
        return None;
    }
    let path = file.replace('/', "\\");
    let bare = !path.contains('\\');
    let resolve_file = |name: &str| ctx.kernel.vfs.resolve(name).filter(|path| path.is_file());
    let host = resolve_file(&path).or_else(|| {
        if bare {
            resolve_file(&format!("\\Windows\\{path}"))
        } else {
            None
        }
    });
    if let Some(host) = host {
        const MAX_PE_BYTES: u64 = 32 * 1024 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(host)
            .ok()?
            .take(MAX_PE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_PE_BYTES {
            return None;
        }
        return Some(pocket_pe::file_version_resource(&bytes)?.to_vec());
    }

    // A directly loaded executable may have no VFS entry. Use its mapped
    // resource only when the caller specifically asks for that executable.
    let module = &ctx.kernel.module_path;
    if !path.eq_ignore_ascii_case(module)
        && !(bare && module.rsplit('\\').next()?.eq_ignore_ascii_case(&path))
    {
        return None;
    }
    let entry = ctx
        .kernel
        .resources
        .iter()
        .find(|entry| entry.ty == ResourceKey::Id(16) && entry.name == ResourceKey::Id(1))?;
    ctx.cpu
        .read_mem(
            ctx.kernel.image_base.checked_add(entry.data_rva)?,
            entry.size,
        )
        .ok()
}

fn get_file_version_info_size_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let file_ptr = ctx.arg_u32(0)?;
    let handle_ptr = ctx.arg_u32(1)?;
    let Some(bytes) = read_file_version_resource(ctx, file_ptr) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if handle_ptr != 0 {
        ctx.cpu.write_mem(handle_ptr, &0u32.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(bytes.len() as u32))
}

fn get_file_version_info_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let file_ptr = ctx.arg_u32(0)?;
    let length = ctx.arg_u32(2)?;
    let data = ctx.arg_u32(3)?;
    let Some(bytes) = read_file_version_resource(ctx, file_ptr) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if data == 0 || (length as usize) < bytes.len() {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.write_mem(data, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

#[derive(Clone, Copy)]
struct VersionNode {
    end: usize,
    value: usize,
    value_bytes: usize,
    value_units: u32,
}

fn version_word(bytes: &[u8], at: usize) -> Option<u16> {
    let end = at.checked_add(2)?;
    Some(u16::from_le_bytes(bytes.get(at..end)?.try_into().ok()?))
}

fn version_node(bytes: &[u8], start: usize) -> Option<(String, VersionNode)> {
    let length = version_word(bytes, start)? as usize;
    let value_units = version_word(bytes, start + 2)? as u32;
    let kind = version_word(bytes, start + 4)?;
    let end = start.checked_add(length)?.min(bytes.len());
    let mut key_at = start.checked_add(6)?;
    let mut key = Vec::new();
    loop {
        let ch = version_word(bytes, key_at)?;
        key_at = key_at.checked_add(2)?;
        if ch == 0 {
            break;
        }
        key.push(ch);
    }
    let value = (key_at + 3) & !3;
    let value_bytes = if kind == 1 {
        value_units.checked_mul(2)? as usize
    } else {
        value_units as usize
    };
    if value.checked_add(value_bytes)? > end {
        return None;
    }
    Some((
        String::from_utf16_lossy(&key),
        VersionNode {
            end,
            value,
            value_bytes,
            value_units,
        },
    ))
}

fn version_child(bytes: &[u8], parent: VersionNode, wanted: &str) -> Option<(String, VersionNode)> {
    let mut at = (parent.value + parent.value_bytes + 3) & !3;
    while at + 6 <= parent.end {
        let (key, node) = version_node(bytes, at)?;
        if key.eq_ignore_ascii_case(wanted) {
            return Some((key, node));
        }
        if node.end <= at {
            break;
        }
        at = (node.end + 3) & !3;
    }
    None
}

fn ver_query_value_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let block = ctx.arg_u32(0)?;
    let subblock = ctx.arg_u32(1)?;
    let value_out = ctx.arg_u32(2)?;
    let length_out = ctx.arg_u32(3)?;
    if block == 0 || subblock == 0 || value_out == 0 || length_out == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let query = String::from_utf16_lossy(&read_wstr(ctx, subblock, 260)?);
    let Ok(header) = ctx.cpu.read_mem(block, 2) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let size = u16::from_le_bytes([header[0], header[1]]) as u32;
    let Ok(bytes) = ctx.cpu.read_mem(block, size) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let Some((_, mut node)) = version_node(&bytes, 0) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let mut value_offset = node.value;
    for part in query.split('\\').filter(|part| !part.is_empty()) {
        let Some((_, child)) = version_child(&bytes, node, part) else {
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        value_offset = child.value;
        node = child;
    }
    let units = if query == "\\" {
        node.value_bytes as u32
    } else {
        node.value_units
    };
    ctx.cpu.write_mem(
        value_out,
        &block.wrapping_add(value_offset as u32).to_le_bytes(),
    )?;
    ctx.cpu.write_mem(length_out, &units.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

#[cfg(test)]
mod tests {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::DispatchOutcome;
    use pocket_pe::{ResourceEntry, ResourceKey};

    #[test]
    fn mapped_version_resource_preserves_size_copy_and_query_contract() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let mut resource = vec![0; 6];
        resource.extend(
            "VS_VERSION_INFO\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        resource.resize(resource.len().next_multiple_of(4), 0);
        let fixed_offset = resource.len() as u32;
        const FIXED_SIZE: u16 = 52;
        resource.extend(0xfeef04bdu32.to_le_bytes());
        resource.resize(fixed_offset as usize + usize::from(FIXED_SIZE), 0);
        let length = resource.len() as u16;
        resource[..2].copy_from_slice(&length.to_le_bytes());
        resource[2..4].copy_from_slice(&FIXED_SIZE.to_le_bytes());
        let length = u32::from(length);
        kernel.image_base = 0x1000;
        kernel.module_path = "\\Program Files\\Fixture.exe".into();
        kernel.resources.push(ResourceEntry {
            ty: ResourceKey::Id(16),
            name: ResourceKey::Id(1),
            data_rva: 0xc00,
            native_leaves: Vec::new(),
            size: length,
            codepage: 0,
        });
        cpu.write_mem(0x1c00, &resource).unwrap();
        let file: Vec<_> = "fixture.exe\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1600, &file).unwrap();
        cpu.write_mem(0x1700, &[0xff; 4]).unwrap();
        cpu.write_mem(0x2000, &[0xff; 4]).unwrap();
        cpu.write_mem(0x1800, &[b'\\', 0, 0, 0]).unwrap();
        let mut run = |cpu: &mut _, name, args: &[u32]| {
            call(cpu, &mut kernel, &mut dispatcher, "coredll.dll", name, args)
        };
        assert_eq!(
            run(&mut cpu, "GetFileVersionInfoSizeW", &[0x1600, 0x1700]),
            DispatchOutcome::ReturnedR0(length)
        );
        assert_eq!(cpu.read_u32_le(0x1700).unwrap(), 0);
        assert_eq!(
            run(
                &mut cpu,
                "GetFileVersionInfoW",
                &[0x1600, 0, length - 1, 0x2000]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x2000, 4).unwrap(), [0xff; 4]);
        assert_eq!(
            run(
                &mut cpu,
                "GetFileVersionInfoW",
                &[0x1600, 0, length, 0x2000]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(0x2000, length).unwrap(), resource);
        assert_eq!(
            run(
                &mut cpu,
                "VerQueryValueW",
                &[0x2000, 0x1800, 0x1804, 0x1808]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_u32_le(0x1804).unwrap(), 0x2000 + fixed_offset);
        assert_eq!(cpu.read_u32_le(0x1808).unwrap(), u32::from(FIXED_SIZE));
    }
}
