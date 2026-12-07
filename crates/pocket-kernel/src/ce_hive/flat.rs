use super::Hive;
use crate::registry::RegistryValue;

pub const SIGNATURE: [u8; 4] = [0xb2, 0x74, 0x83, 0x1d];

/// Parse the counted records in a flat, ROM-generated CE registry.
pub fn parse(bytes: &[u8]) -> Result<Hive, String> {
    let (header, mut records) = bytes.split_at_checked(8).ok_or("truncated CE FDF header")?;
    if !header.starts_with(&SIGNATURE)
        || u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize != bytes.len()
    {
        return Err("invalid CE FDF signature or length".into());
    }
    let mut hive = Hive::default();
    let mut current = None;
    let mut budget: usize = 32 * 1024 * 1024;
    while !records.is_empty() {
        let (header, rest) = records
            .split_at_checked(4)
            .ok_or("truncated CE FDF record")?;
        let length = usize::from(word(header, 0));
        let (record, rest) = rest
            .split_at_checked(length)
            .ok_or("truncated CE FDF payload")?;
        records = rest;
        match word(header, 2) {
            1 if record.len() >= 4 => {
                let root = ["HKCR", "HKCU", "HKLM", "HKU"]
                    .get(usize::from(word(record, 0)))
                    .ok_or("invalid CE FDF root")?;
                let (path, padding) = name(&record[4..], word(record, 2))?;
                if !matches!(padding, [] | [0, 0]) {
                    return Err("invalid CE FDF key padding".into());
                }
                let key = if path.is_empty() {
                    (*root).to_owned()
                } else {
                    format!("{root}\\{path}")
                };
                budget = budget
                    .checked_sub(key.len())
                    .ok_or("CE FDF decoded data exceeds quota")?;
                current = Some((hive.keys.len(), *root == "HKCR"));
                hive.keys.push(key);
            }
            2 if record.len() >= 6 => {
                let (index, classes_root) = current.ok_or("CE FDF value precedes its key")?;
                let (name, data) = name(&record[6..], word(record, 2))?;
                if data.len() != usize::from(word(record, 4)) {
                    return Err("invalid CE FDF value size".into());
                }
                let key = &hive.keys[index];
                budget = budget
                    .checked_sub(key.len() + name.len() + data.len() * 2)
                    .ok_or("CE FDF decoded data exceeds quota")?;
                let name = if classes_root && name.eq_ignore_ascii_case("Default") {
                    String::new()
                } else {
                    name
                };
                let value = match word(record, 0) {
                    1 if data.len().is_multiple_of(2) => {
                        RegistryValue::Sz(decode(data)?.trim_end_matches('\0').into())
                    }
                    3 => RegistryValue::Binary(data.to_vec()),
                    4 if data.len() == 4 => {
                        RegistryValue::Dword(u32::from_le_bytes(data.try_into().unwrap()))
                    }
                    1 | 4 => return Err("invalid CE FDF string/DWORD size".into()),
                    kind => RegistryValue::Raw {
                        kind: kind.into(),
                        bytes: data.to_vec(),
                    },
                };
                hive.values.push((key.clone(), name, value));
            }
            _ => return Err("invalid CE FDF record type or size".into()),
        }
    }
    Ok(hive)
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn decode(bytes: &[u8]) -> Result<String, String> {
    let words = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]));
    char::decode_utf16(words)
        .collect::<Result<_, _>>()
        .map_err(|_| "invalid UTF-16 in CE FDF".into())
}

fn name(bytes: &[u8], words: u16) -> Result<(String, &[u8]), String> {
    let (text, rest) = bytes
        .split_at_checked(usize::from(words) * 2)
        .ok_or("invalid CE FDF string size")?;
    let text = decode(text)?;
    let text = text.trim_matches('\0');
    if text.contains('\0') {
        return Err("embedded NUL in CE FDF name".into());
    }
    Ok((text.into(), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_records_keep_root_precedence_and_exact_value_types() {
        let mut bytes = SIGNATURE.to_vec();
        bytes.extend([0; 4]);
        let mut append = |kind: u16, words: &[u16]| {
            bytes.extend(((words.len() * 2) as u16).to_le_bytes());
            bytes.extend(kind.to_le_bytes());
            bytes.extend(words.iter().flat_map(|word| word.to_le_bytes()));
        };
        // One CE 3 key with a leading terminator and a padding WCHAR.
        append(1, &[2, 2, 0, 'X' as u16, 0]);
        append(2, &[4, 2, 4, 'N' as u16, 0, 42, 0]);
        // A later layout counts the trailing terminator and has no padding.
        append(1, &[1, 2, 'X' as u16, 0]);
        append(2, &[7, 1, 6, 0, 'A' as u16, 0, 0]);
        let size = bytes.len() as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        let hive = parse(&bytes).unwrap();
        assert_eq!(hive.keys, [r"HKLM\X", r"HKCU\X"]);
        assert_eq!(
            hive.values,
            [
                (r"HKLM\X".into(), "N".into(), RegistryValue::Dword(42)),
                (
                    r"HKCU\X".into(),
                    String::new(),
                    RegistryValue::Raw {
                        kind: 7,
                        bytes: vec![65, 0, 0, 0, 0, 0],
                    }
                ),
            ]
        );
        bytes[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(parse(&bytes).is_err());
    }
}
