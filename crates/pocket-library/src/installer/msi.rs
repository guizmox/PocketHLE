//! Windows Installer packages. A desktop MSI stores its cabinets as streams of
//! a compound file. Visual Studio setup projects wrap Pocket PC cabinets this
//! way. The database tables and custom actions are never evaluated.
use super::{charge, Result};
use std::io::{Cursor, Read};

const MAGIC: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

type Members = Vec<(String, Vec<u8>)>;

pub(super) fn extract(b: &[u8], budget: &mut usize) -> Result<Option<Members>> {
    if !b.starts_with(&MAGIC) {
        return Ok(None);
    }
    let mut file = cfb::CompoundFile::open(Cursor::new(b)).map_err(|e| e.to_string())?;
    let streams: Vec<_> = file
        .walk()
        .filter(|e| e.is_stream() && e.len() >= 36)
        .map(|e| (e.path().to_owned(), e.name().to_owned(), e.len()))
        .take(4097)
        .collect();
    if streams.len() > 4096 {
        return Err("Too many Windows Installer streams".into());
    }
    let mut out = Vec::new();
    for (path, name, length) in streams {
        let mut stream = file.open_stream(path).map_err(|e| e.to_string())?;
        let mut magic = [0; 4];
        stream.read_exact(&mut magic).map_err(|e| e.to_string())?;
        if &magic != b"MSCF" {
            continue;
        }
        let length = usize::try_from(length).map_err(|_| "Windows Installer stream too large")?;
        charge(length, budget)?;
        let mut data = magic.to_vec();
        stream.read_to_end(&mut data).map_err(|e| e.to_string())?;
        out.push((stream_name(&name), data));
    }
    // A Word document or another compound file is not an installer.
    Ok((!out.is_empty()).then_some(out))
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
            0x4840 => {}
            _ => name.push(c),
        }
    }
    name
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    pub(crate) fn package(streams: &[(&str, &[u8])]) -> Vec<u8> {
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        for (name, data) in streams {
            file.create_stream(name).unwrap().write_all(data).unwrap();
        }
        file.flush().unwrap();
        file.into_inner().into_inner()
    }

    #[test]
    fn stream_names_use_the_windows_installer_alphabet() {
        // "Tables" marker, one packed pair, one single character.
        let pair = char::from_u32(0x3800 + 10 + (37 << 6)).unwrap();
        let single = char::from_u32(0x4800 + 63).unwrap();
        assert_eq!(stream_name(&format!("\u{4840}{pair}{single}")), "Ab_");
        assert_eq!(
            stream_name("\u{5}SummaryInformation"),
            "\u{5}SummaryInformation"
        );
    }

    #[test]
    fn only_cabinet_streams_are_returned_within_the_budget() {
        let cabinet = [b"MSCF".as_slice(), &[7; 60]].concat();
        let msi = package(&[("Data", &[1; 64]), ("Payload.cab", &cabinet)]);
        let mut budget = 1000;
        let found = extract(&msi, &mut budget).unwrap().unwrap();
        assert_eq!(found, [("Payload.cab".to_owned(), cabinet)]);
        assert_eq!(budget, 1000 - 64);
        assert!(extract(&msi, &mut 63).is_err());

        let document = package(&[("WordDocument", &[1; 64])]);
        assert!(extract(&document, &mut 1000).unwrap().is_none());
        assert!(extract(b"MZ", &mut 1000).unwrap().is_none());
        assert!(extract(&MAGIC, &mut 1000).is_err());
    }
}
