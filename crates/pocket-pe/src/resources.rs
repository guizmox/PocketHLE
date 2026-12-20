//! PE resource directory parser.
//!
//! Implements just enough of the `.rsrc` directory format to flatten
//! it into a list of `(type, id_or_name) → (data_rva, size)` entries.
//! That is all PocketHLE needs for `FindResourceW`/`LoadResource`/
//! `LockResource` to return real bytes from the loaded image.
//!
//! Reference: <https://learn.microsoft.com/en-us/windows/win32/debug/pe-format#the-rsrc-section>

use byteorder::{ByteOrder, LittleEndian};
use goblin::pe::PE;

use crate::LoadError;

/// Either a named or integer-keyed resource.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ResourceKey {
    Id(u32),
    Name(String),
}

/// One resource key, with the first valid language as its default.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResourceEntry {
    pub ty: ResourceKey,
    pub name: ResourceKey,
    /// Resource virtual address relative to the image base.
    pub data_rva: u32,
    /// All language leaves, which native resource walkers can address directly.
    pub native_leaves: Vec<ResourceLeaf>,
    pub size: u32,
    pub codepage: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResourceLeaf {
    pub directory_entry_rva: u32,
    pub data_rva: u32,
    pub size: u32,
}

/// Walk the resource directory and return one [`ResourceEntry`] per
/// type/name pair. Returns an empty vector if the image has no `.rsrc` section.
pub fn collect_resources(bytes: &[u8], pe: &PE) -> Result<Vec<ResourceEntry>, LoadError> {
    let out = Vec::new();
    let oh = match pe.header.optional_header {
        Some(h) => h,
        None => return Ok(out),
    };
    let dir = match oh.data_directories.get_resource_table() {
        Some(d) if d.size > 0 => d,
        _ => return Ok(out),
    };

    // Resolve the section that contains the resource directory so we
    // can convert sub-offsets to file offsets.
    let rsrc_section = pe.sections.iter().find(|s| {
        let start = s.virtual_address;
        let end = start.saturating_add(s.virtual_size.max(s.size_of_raw_data));
        dir.virtual_address >= start && dir.virtual_address < end
    });
    let rsrc_section = match rsrc_section {
        Some(s) => s,
        None => return Ok(out),
    };

    // Resource-directory offsets are relative to the directory root.
    let root_offset = (dir.virtual_address - rsrc_section.virtual_address) as usize;
    // Keep offsets relative to a bounded slice, even on 32-bit hosts.
    let Some(raw) = bytes.get(rsrc_section.pointer_to_raw_data as usize..) else {
        return Ok(out);
    };
    let section = &raw[..raw.len().min(rsrc_section.size_of_raw_data as usize)];
    Ok(parse_resources(
        section.get(root_offset..).unwrap_or_default(),
        dir.virtual_address,
    ))
}

fn entries(root: &[u8], offset: u32, directories: bool) -> impl Iterator<Item = (u32, u32)> + '_ {
    let dir = root.get(offset as usize..).unwrap_or_default();
    let (header, data) = dir.split_at_checked(16).unwrap_or_default();
    let count = if header.is_empty() {
        0
    } else {
        usize::from(LittleEndian::read_u16(&header[12..]))
            + usize::from(LittleEndian::read_u16(&header[14..]))
    };
    data.chunks_exact(8).take(count).filter_map(move |entry| {
        let target = LittleEndian::read_u32(&entry[4..]);
        ((target & 0x8000_0000 != 0) == directories)
            .then(|| (LittleEndian::read_u32(entry), target & 0x7fff_ffff))
    })
}

fn resource_key(root: &[u8], raw: u32) -> Option<ResourceKey> {
    if raw & 0x8000_0000 == 0 {
        return Some(ResourceKey::Id(raw));
    }
    let (length, text) = root
        .get((raw & 0x7fff_ffff) as usize..)?
        .split_at_checked(2)?;
    let len = usize::from(LittleEndian::read_u16(length));
    let units: Vec<_> = text
        .get(..len * 2)?
        .chunks_exact(2)
        .map(LittleEndian::read_u16)
        .collect();
    Some(ResourceKey::Name(String::from_utf16_lossy(&units)))
}

fn parse_resources(root: &[u8], base: u32) -> Vec<ResourceEntry> {
    let mut out = Vec::new();
    for (type_raw, type_dir_off) in entries(root, 0, true) {
        let Some(ty) = resource_key(root, type_raw) else {
            continue;
        };
        for (name_raw, name_dir_off) in entries(root, type_dir_off, true) {
            let Some(name) = resource_key(root, name_raw) else {
                continue;
            };
            let mut leaves = Vec::new();
            let mut codepage = 0;
            for (_, offset) in entries(root, name_dir_off, false) {
                let Some(data) = root.get(offset as usize..).and_then(|b| b.get(..16)) else {
                    continue;
                };
                let Some(directory_entry_rva) = base.checked_add(offset) else {
                    continue;
                };
                if leaves.is_empty() {
                    codepage = LittleEndian::read_u32(&data[8..12]);
                }
                leaves.push(ResourceLeaf {
                    directory_entry_rva,
                    data_rva: LittleEndian::read_u32(&data[..4]),
                    size: LittleEndian::read_u32(&data[4..8]),
                });
            }
            if let Some(first) = leaves.first() {
                out.push(ResourceEntry {
                    ty: ty.clone(),
                    name,
                    data_rva: first.data_rva,
                    size: first.size,
                    codepage,
                    native_leaves: leaves,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_names_are_not_empty_keys_and_languages_share_one_entry() {
        let mut root = [0; 116];
        for (at, count) in [(0, 1), (24, 1), (48, 2)] {
            root[at + 14] = count;
        }
        for (at, key, target) in [
            (16, 10u32, 0x8000_0018u32),
            (40, 0x8000_0070, 0x8000_0030),
            (64, 1033, 80),
            (72, 1036, 96),
        ] {
            root[at..at + 4].copy_from_slice(&key.to_le_bytes());
            root[at + 4..at + 8].copy_from_slice(&target.to_le_bytes());
        }
        root[80] = 42;
        root[96] = 43;
        root[112] = 1;
        root[114] = b'A';
        for end in 0..root.len() {
            assert!(parse_resources(&root[..end], 0x1000).is_empty());
        }
        let resources = parse_resources(&root, 0x1000);
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].name, ResourceKey::Name("A".into()));
        assert_eq!(resources[0].data_rva, 42);
        assert_eq!(resources[0].native_leaves.len(), 2);
        assert_eq!(resources[0].native_leaves[1].directory_entry_rva, 0x1060);
        assert_eq!(resources[0].native_leaves[1].data_rva, 43);
        assert!(parse_resources(&root, u32::MAX).is_empty());
    }
}
