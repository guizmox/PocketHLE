//! Optional catalogue evidence for UPX WinCE PE files. Only NRV2E-8 with
//! ordinal imports is supported. Never use these records for runtime binding.
use super::{ImportBinding, ImportSymbol, PE};

const MAX_SIZE: usize = 16 * 1024 * 1024;

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(at..)?.get(..4)?.try_into().ok()?,
    ))
}

pub(super) fn imports(bytes: &[u8], pe: &PE<'_>) -> Option<Vec<ImportSymbol>> {
    let [first, packed, ..] = pe.sections.as_slice() else {
        return None;
    };
    if first.name().ok()? != "UPX0" || packed.name().ok()? != "UPX1" {
        return None;
    }
    let start = packed.pointer_to_raw_data as usize;
    let header = bytes.get(start.checked_sub(32)?..start)?;
    if !header.starts_with(b"UPX!\x0d\x15\x09") {
        return None;
    }
    let size = word(header, 16)? as usize;
    let len = word(header, 20)? as usize;
    if size > MAX_SIZE || len > packed.size_of_raw_data as usize || len > MAX_SIZE {
        return None;
    }
    let data = bytes.get(start..)?.get(..len)?;
    if adler2::adler32_slice(data) != word(header, 12)? {
        return None;
    }
    let raw = decode(data, size)?;
    if adler2::adler32_slice(&raw) != word(header, 8)? {
        return None;
    }
    let original = word(&raw, size.checked_sub(4)?)? as usize;
    if !raw.get(original..)?.starts_with(b"PE\0\0") {
        return None;
    }
    // The WinCE trailer locates the ordinal table and original PE header.
    let start = word(&raw, size.checked_sub(14)?)? as usize;
    let dir = pe
        .header
        .optional_header?
        .data_directories
        .get_import_table()?
        .virtual_address;
    let section = pe
        .sections
        .iter()
        .find(|s| dir.wrapping_sub(s.virtual_address) < s.size_of_raw_data)?;
    let names = bytes
        .get(section.pointer_to_raw_data as usize..)?
        .get(..section.size_of_raw_data as usize)?
        .get((dir - section.virtual_address) as usize..)?;
    ordinals(raw.get(start..original)?, names)
}

fn ordinals(mut table: &[u8], names: &[u8]) -> Option<Vec<ImportSymbol>> {
    let mut imports = Vec::new();
    loop {
        let offset = word(table, 0)? as usize;
        if offset == 0 {
            return Some(imports);
        }
        let name = names.get(offset..)?;
        let end = name.iter().take(129).position(|b| *b == 0)?;
        let dll = std::str::from_utf8(&name[..end]).ok()?;
        if !dll.to_ascii_lowercase().ends_with(".dll") {
            return None;
        }
        table = table.get(8..)?;
        while let Some((&tag, rest)) = table.split_first() {
            if tag == 0 {
                table = rest;
                break;
            }
            if tag != 0xff || imports.len() >= 4096 {
                return None;
            }
            let ordinal = u16::from_le_bytes(rest.get(..2)?.try_into().ok()?);
            imports.push(ImportSymbol {
                dll: dll.into(),
                binding: ImportBinding::Ordinal(ordinal),
                iat_va: 0,
            });
            table = rest.get(2..)?;
        }
    }
}

struct Bits<'a> {
    bytes: std::slice::Iter<'a, u8>,
    bits: u8,
    remaining: u8,
}
impl Bits<'_> {
    fn byte(&mut self) -> Option<u32> {
        self.bytes.next().copied().map(u32::from)
    }
    fn bit(&mut self) -> Option<u32> {
        if self.remaining == 0 {
            self.bits = *self.bytes.next()?;
            self.remaining = 8;
        }
        self.remaining -= 1;
        Some(u32::from((self.bits >> self.remaining) & 1))
    }
    fn append(&mut self, n: u32) -> Option<u32> {
        n.checked_mul(2)?.checked_add(self.bit()?)
    }
}

// NRV2E interleaves flag bytes, literals and overlapping back references.
// Reject truncated input, invalid distances and any expansion past the header.
fn decode(data: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut src = Bits {
        bytes: data.iter(),
        bits: 0,
        remaining: 0,
    };
    let mut out = Vec::with_capacity(size);
    let mut distance = 1;
    loop {
        while src.bit()? != 0 {
            if out.len() == size {
                return None;
            }
            out.push(src.byte()? as u8);
        }
        let mut code = 1;
        loop {
            code = src.append(code)?;
            if src.bit()? != 0 {
                break;
            }
            code = src.append(code.checked_sub(1)?)?;
        }
        let short = if code == 2 {
            src.bit()? != 0
        } else {
            let encoded = code.checked_sub(3)?.checked_mul(256)? | src.byte()?;
            if encoded == u32::MAX {
                return (out.len() == size && src.bytes.len() == 0).then_some(out);
            }
            distance = (encoded >> 1) as usize + 1;
            encoded & 1 == 0
        };
        let length = if short {
            1 + src.bit()?
        } else if src.bit()? != 0 {
            3 + src.bit()?
        } else {
            let mut n = 1;
            loop {
                n = src.append(n)?;
                if src.bit()? != 0 {
                    break;
                }
            }
            n.checked_add(3)?
        };
        let count = (length as usize).checked_add(1 + usize::from(distance > 0x500))?;
        if distance > out.len() || count > size - out.len() {
            return None;
        }
        for _ in 0..count {
            out.push(out[out.len() - distance]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_stream_requires_exact_length_and_terminator() {
        let abc = [225, 65, 66, 67, 36, 146, 73, 37, 64, 255];
        assert_eq!(decode(&abc, 3).unwrap(), b"ABC");
        assert!(decode(&abc, 2).is_none());
        assert!(decode(&abc, 4).is_none());
        for len in 0..abc.len() {
            assert!(decode(&abc[..len], 3).is_none());
        }
    }
    #[test]
    fn ordinal_table_is_all_or_nothing() {
        let mut table = [1, 0, 0, 0, 8, 0, 0, 0, 255, 42, 0, 0, 0, 0, 0, 0];
        let names = b"\0COREDLL.dll\0";
        let result = ordinals(&table, names).unwrap();
        assert_eq!(result.len(), 1);
        assert!(matches!(result[0].binding, ImportBinding::Ordinal(42)));
        for len in 0..table.len() {
            assert!(ordinals(&table[..len], names).is_none());
        }
        assert!(ordinals(&table, &[]).is_none());
        table[8] = 42;
        assert!(ordinals(&table, names).is_none());
    }
}
