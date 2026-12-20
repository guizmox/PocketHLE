//! Legacy 32-bit Inno Setup 2.0.11 and 3.0.5 containers. Only data is decoded; setup
//! scripts and desktop executables are never run. Format reference:
//! <https://github.com/dscharrer/innoextract> (loader/offsets, stream/block,
//! setup/data). Other Inno versions need their own metadata layouts.
use super::{cabwiz, charge, u32_at, Cabinet, Result};
use flate2::{Decompress, FlushDecompress, Status};

fn word(b: &[u8], p: usize) -> Result<usize> {
    u32_at(b, p).ok_or_else(|| "Truncated Inno metadata".into())
}
fn range(b: &[u8], p: usize, n: usize) -> Result<&[u8]> {
    b.get(p..p.checked_add(n).ok_or("Inno offset overflow")?)
        .ok_or_else(|| "Invalid Inno bounds".into())
}
fn crc32(b: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(b);
    crc.sum()
}
fn adler32(b: &[u8]) -> u32 {
    let (mut a, mut c) = (1u32, 0u32);
    for chunk in b.chunks(5552) {
        for byte in chunk {
            a += *byte as u32;
            c += a;
        }
        a %= 65521;
        c %= 65521;
    }
    (c << 16) | a
}
// Require an actual end of stream, including the zlib trailer. The extra
// byte lets the decoder distinguish an exact fit from excess output.
fn inflate(packed: &[u8], size: usize, budget: &mut usize) -> Result<Vec<u8>> {
    charge(size, budget)?;
    let mut out = Vec::new();
    out.try_reserve_exact(size + 1)
        .map_err(|_| "Cannot allocate Inno output")?;
    let mut decoder = Decompress::new(true);
    let status = decoder
        .decompress_vec(packed, &mut out, FlushDecompress::Finish)
        .map_err(|e| format!("Inno decompression failed: {e}"))?;
    if status != Status::StreamEnd
        || out.len() != size
        || decoder.total_in() as usize != packed.len()
    {
        return Err("Invalid Inno stream length".into());
    }
    Ok(out)
}

fn block(b: &[u8], pos: &mut usize, budget: &mut usize) -> Result<Vec<u8>> {
    let header = range(b, *pos, 12)?;
    if crc32(&header[4..]) != word(header, 0)? as u32 {
        return Err("Inno block header CRC mismatch".into());
    }
    let compressed = word(header, 4)?;
    let size = word(header, 8)?;
    if size > *budget {
        return Err("Inno block exceeds decoded size limit".into());
    }
    let stored = compressed == u32::MAX as usize;
    let mut left = if stored { size } else { compressed };
    if left > super::LIMIT {
        return Err("Inno block exceeds input size limit".into());
    }
    *pos += 12;
    let mut packed = Vec::new();
    while left != 0 {
        let n = left.min(4096);
        let expected = word(b, *pos)? as u32;
        let data = range(b, *pos + 4, n)?;
        if crc32(data) != expected {
            return Err("Inno block CRC mismatch".into());
        }
        packed.extend_from_slice(data);
        *pos += 4 + n;
        left -= n;
    }
    if stored {
        charge(packed.len(), budget)?;
        Ok(packed)
    } else {
        inflate(&packed, size, budget)
    }
}

fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (value, rest) = input
        .split_at_checked(n)
        .ok_or("Truncated Inno setup record")?;
    *input = rest;
    Ok(value)
}

fn field<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = word(take(input, 4)?, 0)?;
    take(input, len)
}

// Inno 3.0.5, standard single-language layout without optional tables
// before Files. Resolve the location index instead of relying on file order.
fn app_files(mut setup: &[u8], files: Vec<Vec<u8>>) -> Result<Vec<Cabinet>> {
    for _ in 0..21 {
        field(&mut setup)?;
    }
    if take(&mut setup, 48)?.iter().any(|&v| v != 0) {
        return Err("Unsupported optional Inno setup tables".into());
    }
    let counts = take(&mut setup, 8)?;
    let count = word(counts, 0)?;
    if count > 4096 || word(counts, 4)? != files.len() {
        return Err("Invalid Inno file counts".into());
    }
    take(&mut setup, 82)?; // remaining counts, version limits and setup flags
    for _ in 0..5 {
        field(&mut setup)?; // language and fonts
    }
    take(&mut setup, 24)?;
    field(&mut setup)?; // wizard images
    field(&mut setup)?;

    let mut assets = Vec::new();
    let mut paths = std::collections::HashSet::new();
    let mut files: Vec<_> = files.into_iter().map(Some).collect();
    for _ in 0..count {
        field(&mut setup)?; // source
        let dest = field(&mut setup)?;
        for _ in 0..3 {
            field(&mut setup)?;
        }
        let record = take(&mut setup, 37)?;
        if !dest
            .get(..6)
            .is_some_and(|s| s.eq_ignore_ascii_case(br"{app}\"))
        {
            continue;
        }
        let name =
            std::str::from_utf8(&dest[6..]).map_err(|_| "Unsupported Inno filename encoding")?;
        if name.len() > 1024
            || name.contains([':', '/', '\0', '{', '}'])
            || name.split('\\').any(|p| matches!(p, "" | "." | ".."))
        {
            return Err("Invalid Inno application path".into());
        }
        if !paths.insert(name.to_ascii_lowercase()) {
            return Err("Ambiguous Inno application path".into());
        }
        let index = word(record, 20)?;
        let file = files.get_mut(index).ok_or("Invalid Inno file index")?;
        let bytes = file.take().ok_or("Repeated Inno file index")?;
        assets.push(Cabinet {
            name: name.replace('\\', "/"),
            bytes,
        });
    }
    Ok(assets)
}

pub(super) fn extract(b: &[u8], budget: &mut usize) -> Result<Option<Vec<(String, Vec<u8>)>>> {
    if !b.starts_with(b"MZ") || b.get(0x30..0x34) != Some(b"Inno") {
        return Ok(None);
    }
    let table = word(b, 0x34)?;
    if word(b, 0x38)? as u32 != !(table as u32) {
        return Err("Invalid Inno loader pointer".into());
    }
    let loader = range(b, table, 44)?;
    if &loader[..12] != b"rDlPtS02\x87eVx" {
        return Err("Unsupported Inno loader version".into());
    }
    let header = word(loader, 36)?;
    let data = word(loader, 40)?;
    let version = range(b, header, 64)?;
    let version = version.split(|c| *c == 0).next().unwrap_or_default();
    let v3 = match version {
        b"Inno Setup Setup Data (2.0.11)" => false,
        b"Inno Setup Setup Data (3.0.5)" => true,
        _ => return Err("Unsupported Inno metadata version".into()),
    };
    // The embedded 3.0.5 stream ends where the setup executable begins.
    let end = if v3 { word(loader, 16)? } else { header };
    if end > header || data > end {
        return Err("Overlapping Inno data and metadata".into());
    }
    let mut pos = header + 64;
    // The first stream contains setup instructions. Validate it, but never
    // execute it or use its paths for host filesystem writes.
    let metadata = if table > header {
        &b[..table]
    } else if table + loader.len() <= data {
        b
    } else {
        return Err("Overlapping Inno loader and payload".into());
    };
    let setup = block(metadata, &mut pos, budget)?;
    let entries = block(metadata, &mut pos, budget)?;
    if entries.len() % 41 != 0 || entries.len() / 41 > 4096 {
        return Err("Invalid Inno file table".into());
    }
    let stream = &b[data..end];
    let payload = if stream.starts_with(b"idska32\x1a") {
        range(stream, 0, word(stream, 8)?)?
    } else if v3 && stream.starts_with(b"zlb\x1a") {
        stream
    } else {
        return Err("Unsupported Inno data slice".into());
    };
    let mut out = Vec::new();
    for entry in entries.chunks_exact(41) {
        if word(entry, 0)? != 1 || word(entry, 4)? != 1 {
            return Err("External Inno data slices are not supported".into());
        }
        let offset = word(entry, 8)?;
        let size = word(entry, 12)?;
        let packed_size = word(entry, 16)?;
        if range(payload, offset, 4)? != b"zlb\x1a" {
            return Err("Invalid Inno file chunk".into());
        }
        let packed = range(payload, offset + 4, packed_size)?;
        let decoded = inflate(packed, size, budget)?;
        if adler32(&decoded) != word(entry, 20)? as u32 {
            return Err("Inno file checksum mismatch".into());
        }
        out.push(decoded);
    }
    // Prefer existing cabinets. Raw CE packages describe their input files
    // through CabWiz, so only those need the setup file directory.
    if v3
        && !out.iter().any(|bytes| bytes.starts_with(b"MSCF"))
        && out.iter().any(|bytes| cabwiz::is_ce_inf(bytes))
    {
        let assets = app_files(&setup, out)?;
        let cabinets = cabwiz::from_app_manager(&assets, budget)?;
        return Ok(Some(
            cabinets.into_iter().map(|f| (f.name, f.bytes)).collect(),
        ));
    }
    Ok(Some(
        out.into_iter()
            .enumerate()
            .map(|(i, data)| (format!("inno-file-{i}"), data))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read, Write};

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut writer = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
        writer.write_all(data).unwrap();
        writer.finish().unwrap()
    }

    fn put(bytes: &mut [u8], pos: usize, n: usize) {
        bytes[pos..pos + 4].copy_from_slice(&(n as u32).to_le_bytes());
    }

    fn setup_files(names: &[(&str, usize)]) -> Vec<u8> {
        let mut setup = vec![0; 21 * 4 + 48];
        for _ in 0..2 {
            setup.extend_from_slice(&(names.len() as u32).to_le_bytes());
        }
        setup.extend_from_slice(&[0; 82 + 5 * 4 + 24 + 8]);
        for &(name, index) in names {
            setup.extend_from_slice(&[0; 4]);
            setup.extend_from_slice(&(name.len() as u32).to_le_bytes());
            setup.extend_from_slice(name.as_bytes());
            setup.extend_from_slice(&[0; 12]);
            let mut record = [0; 37];
            put(&mut record, 20, index);
            setup.extend_from_slice(&record);
        }
        setup
    }

    fn package(version: &str, setup: &[u8], files: &[&[u8]]) -> Vec<u8> {
        let mut bytes = vec![0; 64];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[48..52].copy_from_slice(b"Inno");
        let data = bytes.len();
        if version == "2.0.11" {
            bytes.extend_from_slice(b"idska32\x1a\0\0\0\0");
        }
        let mut entries = Vec::new();
        for file in files {
            let packed = zlib(file);
            let mut record = [0; 41];
            put(&mut record, 0, 1);
            put(&mut record, 4, 1);
            put(&mut record, 8, bytes.len() - data);
            put(&mut record, 12, file.len());
            put(&mut record, 16, packed.len());
            put(&mut record, 20, adler32(file) as usize);
            entries.extend_from_slice(&record);
            bytes.extend_from_slice(b"zlb\x1a");
            bytes.extend_from_slice(&packed);
        }
        let end = bytes.len();
        if version == "2.0.11" {
            put(&mut bytes, data + 8, end - data);
        }
        let header = end + 16;
        bytes.resize(header + 64, 0);
        let id = format!("Inno Setup Setup Data ({version})");
        bytes[header..header + id.len()].copy_from_slice(id.as_bytes());
        for block in [setup, entries.as_slice()] {
            let packed = zlib(block);
            let mut sizes = [0; 8];
            put(&mut sizes, 0, packed.len());
            put(&mut sizes, 4, block.len());
            bytes.extend_from_slice(&crc32(&sizes).to_le_bytes());
            bytes.extend_from_slice(&sizes);
            for chunk in packed.chunks(4096) {
                bytes.extend_from_slice(&crc32(chunk).to_le_bytes());
                bytes.extend_from_slice(chunk);
            }
        }
        let table = bytes.len();
        put(&mut bytes, 52, table);
        put(&mut bytes, 56, !table);
        bytes.extend_from_slice(b"rDlPtS02\x87eVx");
        bytes.resize(table + 44, 0);
        put(&mut bytes, table + 16, end);
        put(&mut bytes, table + 36, header);
        put(&mut bytes, table + 40, data);
        bytes
    }

    #[test]
    fn raw_ce_assets_use_declared_variants_and_location_indices() {
        let inf = br#"[Version]
CESignature="$Windows CE$"
[CEStrings]
AppName=Demo
InstallDir=%CE8%\Demo
[Strings]
cpu=2577
[CEDevice.Other]
ProcessorType=4000
[CEDevice.Risc]
ProcessorType=%cpu%
[SourceDisksNames]
1=,Common,,.
[SourceDisksNames.Risc]
2=,Device,,.\bin
[SourceDisksFiles]
run.exe=2
data.bin=1
[DefaultInstall]
CopyFiles=Files
[DestinationDirs]
Files=0,%InstallDir%
[Files]
run.exe,,,0x00000001
data.bin,,,0x80000000
"#;
        let ini = b"[CEAppManager]\nComponent=App\n[App]\nCabFiles=demo.RISC.cab";
        let names = setup_files(&[
            (r"{app}\pkg\demo.inf", 2),
            (r"{app}\pkg\list.ini", 1),
            (r"{app}\pkg\bin\run.exe", 3),
            (r"{app}\pkg\Data.bin", 0),
        ]);
        let bytes = package("3.0.5", &names, &[b"common", ini, inf, b"code"]);
        let cabs = super::super::extract(&bytes).unwrap().unwrap();
        assert_eq!(cabs.len(), 1);
        let mut archive = cab::Cabinet::new(Cursor::new(&cabs[0].bytes)).unwrap();
        let mut setup = Vec::new();
        archive
            .read_file("_setup.xml")
            .unwrap()
            .read_to_end(&mut setup)
            .unwrap();
        let script = pocket_cab::WinCeSetupScript::parse_bytes(&setup);
        assert_eq!(script.processor_type, Some(2577));
        assert_eq!(script.renames.len(), 2);
        for ((key, _), expected) in script.renames.iter().zip([b"code".as_slice(), b"common"]) {
            let mut data = Vec::new();
            archive
                .read_file(key)
                .unwrap()
                .read_to_end(&mut data)
                .unwrap();
            assert_eq!(data, expected);
        }
    }

    #[test]
    fn malformed_directory_never_selects_another_payload() {
        for names in [
            [(r"{app}\a", 0), (r"{app}\A", 1)],
            [(r"{app}\a", 0), (r"{app}\..\b", 1)],
            [(r"{app}\a", 0), (r"{app}\b", 0)],
            [(r"{app}\a", 0), (r"{app}\b", 2)],
        ] {
            assert!(app_files(&setup_files(&names), vec![vec![], vec![]]).is_err());
        }
        let valid = setup_files(&[(r"{app}\x", 0)]);
        for n in 0..valid.len() {
            assert!(app_files(&valid[..n], vec![vec![]]).is_err());
        }
    }

    #[test]
    fn embedded_cabs_keep_both_layouts_and_reject_corruption() {
        let cab = b"MSCFpayload";
        for version in ["2.0.11", "3.0.5"] {
            let mut bytes = package(version, b"setup", &[cab]);
            let files = extract(&bytes, &mut 4096).unwrap().unwrap();
            assert_eq!(files[0].1, cab);
            assert!(extract(&bytes, &mut 1).is_err());
            let table = word(&bytes, 52).unwrap();
            let header = word(&bytes, table + 36).unwrap();
            bytes[header + 64] ^= 1;
            assert!(extract(&bytes, &mut 4096).is_err());
            bytes[header + 64] ^= 1;
            bytes[header - 17] ^= 1;
            assert!(extract(&bytes, &mut 4096).is_err());
        }
        let mut bytes = package("3.0.5", b"setup", &[cab]);
        let table = word(&bytes, 52).unwrap();
        put(&mut bytes, table + 16, usize::MAX);
        assert!(extract(&bytes, &mut 4096).is_err());
        let compressed = zlib(cab);
        assert!(inflate(&compressed[..compressed.len() - 1], cab.len(), &mut 4096).is_err());
    }
}
