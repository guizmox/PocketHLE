//! Read embedded CAB streams only. Never run MSI actions or open external media.
use super::{cabinet_layer, charge, Cabinet, CabinetSource, Result};
use std::collections::HashSet;
use std::io::{Cursor, Read};

// The CFB signature alone also matches documents, transforms and patches.
const INSTALLER_CLSID: u128 = 0x000c1084_0000_0000_c000_000000000046;
const MAX_ROOT_ENTRIES: usize = 4096;
const MAX_COMPONENTS: usize = 256;

pub(super) fn extract(
    bytes: &[u8],
    depth: usize,
    source: &str,
    budget: &mut usize,
    out: &mut Vec<Cabinet>,
) -> Result<bool> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes))
        .map_err(|e| format!("Invalid Windows Installer container: {e}"))?;
    if file.root_entry().clsid().as_u128() != INSTALLER_CLSID {
        if depth > 0 && !source.to_ascii_lowercase().ends_with(".msi") {
            return Ok(false);
        }
        return Err("Compound file is not a Windows Installer package".into());
    }
    let entries: Vec<_> = file
        .read_root_storage()
        .take(MAX_ROOT_ENTRIES + 1)
        .collect();
    if entries.len() > MAX_ROOT_ENTRIES {
        return Err("Too many Windows Installer entries".into());
    }
    let mut media = Vec::new();
    for entry in entries {
        // Table streams and nested storages are not embedded media.
        if !entry.is_stream() || entry.name().starts_with('\u{4840}') || entry.len() < 4 {
            continue;
        }
        let name = stream_name(entry.name());
        let mut stream = file
            .open_stream(entry.path())
            .map_err(|e| format!("Opening MSI stream {name:?}: {e}"))?;
        if let Some(data) = read_cabinet(&mut stream, entry.len(), budget)
            .map_err(|e| format!("Reading MSI stream {name:?}: {e}"))?
        {
            cabinet_layer(
                &data,
                CabinetSource::MsiStream(&name),
                depth + 1,
                budget,
                &mut media,
            )
            .map_err(|e| format!("MSI cabinet {name:?}: {e}"))?;
        }
    }
    if media.is_empty() {
        return Err(
            "MSI contains no embedded Pocket PC cabinet. External media are not supported.".into(),
        );
    }
    // Validate each package independently, even after a valid sibling.
    super::qualify_names(&mut media, depth, source);
    for cabinet in media {
        if out.iter().any(|other| other.bytes == cabinet.bytes) {
            continue;
        }
        if out.len() >= super::MAX_CABINETS {
            return Err("Too many embedded cabinets".into());
        }
        out.push(cabinet);
    }
    Ok(true)
}

/// MSI File keys can hide a CAB even when a sibling has a .cab extension.
/// Opening a member can replay its entire solid folder. Bound both the number
/// of probes and the cumulative declared data preceding them.
pub(super) fn component_cabinets(
    archive: &mut cab::Cabinet<Cursor<&[u8]>>,
    budget: &mut usize,
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut names = HashSet::new();
    let mut probes = Vec::new();
    let mut work = super::LIMIT as u64;
    for folder in archive.folder_entries() {
        let mut offset = 0u64;
        for entry in folder.file_entries() {
            // The CAB reader opens members by name and returns the first match.
            if !names.insert(entry.name()) {
                return Err(format!("Duplicate MSI component key: {:?}", entry.name()));
            }
            let size = u64::from(entry.uncompressed_size());
            if size >= 4 {
                if probes.len() >= MAX_COMPONENTS {
                    return Err("Too many MSI cabinet components".into());
                }
                work = work
                    .checked_sub(offset)
                    .ok_or("MSI cabinet scan exceeds size limit")?;
                probes.push((entry.name().to_owned(), size));
            }
            offset += size;
        }
    }
    let mut cabinets = Vec::new();
    for (name, size) in probes {
        let mut file = archive
            .read_file(&name)
            .map_err(|e| format!("Opening MSI component {name:?}: {e}"))?;
        if let Some(data) = read_cabinet(&mut file, size, budget)
            .map_err(|e| format!("Reading MSI component {name:?}: {e}"))?
        {
            cabinets.push((name, data));
        }
    }
    Ok(cabinets)
}

/// Inspect only the signature of unrelated data. Charge a complete matching
/// stream before allocating it and reject short reads.
fn read_cabinet(mut reader: impl Read, length: u64, budget: &mut usize) -> Result<Option<Vec<u8>>> {
    let mut magic = [0; 4];
    reader.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if &magic != b"MSCF" {
        return Ok(None);
    }
    let size = usize::try_from(length).map_err(|_| "MSI cabinet is too large")?;
    if size < 36 {
        return Err("Truncated MSI cabinet header".into());
    }
    charge(size, budget)?;
    let mut data = vec![0; size];
    data[..4].copy_from_slice(&magic);
    reader
        .read_exact(&mut data[4..])
        .map_err(|e| e.to_string())?;
    Ok(Some(data))
}

/// Windows Installer packs one or two characters of `[0-9A-Za-z._]` into code
/// units from U+3800 to U+4840. U+4840 itself marks a database table.
fn stream_name(encoded: &str) -> String {
    const DIGITS: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";
    let mut name = String::new();
    for c in encoded.chars() {
        let digit = |value: u32| char::from(DIGITS[(value & 63) as usize]);
        match u32::from(c) {
            value @ 0x3800..0x4800 => {
                name.push(digit(value - 0x3800));
                name.push(digit((value - 0x3800) >> 6));
            }
            value @ 0x4800..0x4840 => name.push(digit(value - 0x4800)),
            _ => name.push(c),
        }
    }
    name
}

#[cfg(test)]
mod tests;
