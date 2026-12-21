//! Resource finalization for CAB setup DLLs embedding zlib and explicit .cmp names.
//! Do not execute arbitrary installers or reinterpret .cmp files in ZIP imports.
use crate::CabFile;
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

const FILE_LIMIT: u64 = 128 * 1024 * 1024;
const IMPORT_LIMIT: u64 = 256 * 1024 * 1024;

fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle)
}

pub(super) fn materialise(files: &[CabFile], names: &[(PathBuf, PathBuf)]) -> io::Result<()> {
    // IonFx setup DLLs (including GeoRally EX) explicitly name each compressed
    // resource and embed zlib. Require both pieces of evidence; .cmp alone says
    // nothing about a file's format or whether its installer decompresses it.
    let mut installers = Vec::new();
    for file in files
        .iter()
        .filter(|f| f.short_name.to_ascii_lowercase().ends_with(".999"))
    {
        let bytes = fs::read(&file.extracted_path)?;
        if bytes.starts_with(b"MZ")
            && contains(&bytes, b"Install_Exit")
            && contains(&bytes, b"inflate 1.")
        {
            installers.push(bytes.to_ascii_lowercase());
        }
    }
    if installers.is_empty() {
        return Ok(());
    }
    let mut candidates: Vec<_> = names
        .iter()
        .map(|(_, p)| p.clone())
        .chain(files.iter().map(|f| f.extracted_path.clone()))
        .collect();
    candidates.sort();
    candidates.dedup();
    let mut budget = IMPORT_LIMIT;
    for source in candidates {
        if !source
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("cmp"))
        {
            continue;
        }
        let destination = source.with_extension("");
        // Assets only. An EXE/DLL compressed by an installer needs a separate,
        // explicitly supported install path, not executable discovery guesses.
        if !destination.extension().is_some_and(|s| {
            matches!(
                s.to_ascii_lowercase().to_str(),
                Some("pak" | "doc" | "res" | "dat" | "trk" | "txt")
            )
        }) {
            continue;
        }
        let Some(name) = source.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let name = name.to_ascii_lowercase();
        let wide: Vec<_> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        if !installers
            .iter()
            .any(|b| contains(b, name.as_bytes()) || contains(b, &wide))
        {
            continue;
        }
        if destination.try_exists()? {
            continue;
        }
        budget -= decode_resource(&source, &destination, budget.min(FILE_LIMIT))?;
        log::info!("installed compressed resource {}", destination.display());
    }
    Ok(())
}

fn decode_resource(source: &Path, destination: &Path, limit: u64) -> io::Result<u64> {
    if !fs::symlink_metadata(source)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular resource",
        ));
    }
    let file = fs::File::open(source)?;
    if file.metadata()?.len() > FILE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "compressed resource too large",
        ));
    }
    let mut input = BufReader::new(file);
    let mut decoder = flate2::Decompress::new(true);
    // Keep both buffers bounded. Only publish a complete, validated stream.
    let mut output =
        tempfile::NamedTempFile::new_in(destination.parent().unwrap_or(Path::new(".")))?;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let before_in = decoder.total_in();
        let before_out = decoder.total_out();
        let status = decoder
            .decompress(input.fill_buf()?, &mut chunk, flate2::FlushDecompress::None)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let produced = (decoder.total_out() - before_out) as usize;
        input.consume((decoder.total_in() - before_in) as usize);
        if decoder.total_in() > FILE_LIMIT || decoder.total_out() > limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "resource limit"));
        }
        output.write_all(&chunk[..produced])?;
        if status == flate2::Status::StreamEnd {
            if !input.fill_buf()?.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "trailing resource data",
                ));
            }
            break;
        }
        if decoder.total_in() == before_in && produced == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete zlib resource",
            ));
        }
    }
    output.flush()?;
    pocket_host_fs::persist_new(output, destination)?;
    Ok(decoder.total_out())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "pocket-cab-finalize-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn file(&self, name: &str, bytes: &[u8]) -> CabFile {
            let p = self.0.join(name);
            fs::write(&p, bytes).unwrap();
            CabFile {
                short_name: name.into(),
                extracted_path: p,
                size: bytes.len() as u64,
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn compressed(bytes: &[u8]) -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(bytes).unwrap();
        z.finish().unwrap()
    }
    #[test]
    fn cab_resources_require_installer_evidence_and_preserve_existing_files() {
        let f = Fixture::new();
        let resource = f.file("world.pak.cmp", &compressed(&vec![42u8; 200_000]));
        materialise(std::slice::from_ref(&resource), &[]).unwrap();
        assert!(!f.0.join("world.pak").exists());
        let mut installer = b"MZ Install_Exit inflate 1.2.2 ".to_vec();
        installer.extend(
            "%s\\WORLD.PAK.CMP"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        let setup = f.file("setup.999", &installer);
        let files = [setup, resource];
        materialise(&files, &[]).unwrap();
        assert_eq!(
            fs::read(f.0.join("world.pak")).unwrap(),
            vec![42u8; 200_000]
        );
        fs::write(f.0.join("world.pak"), b"keep installed changes").unwrap();
        materialise(&files, &[]).unwrap();
        assert_eq!(
            fs::read(f.0.join("world.pak")).unwrap(),
            b"keep installed changes"
        );
        assert!(f.0.join("world.pak.cmp").exists());
    }
    #[test]
    fn damaged_declared_resource_aborts_without_partial_output() {
        let f = Fixture::new();
        let setup = f.file("setup.999", b"MZ Install_Exit inflate 1.2.2 world.pak.cmp");
        let asset = f.file("world.pak.cmp", b"invalid compressed data");
        assert!(materialise(&[setup, asset], &[]).is_err());
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 2);
        assert!(!f.0.join("world.pak").exists());
    }
    #[test]
    fn streaming_resource_checks_exact_budget_and_never_replaces_files() {
        let f = Fixture::new();
        let data: Vec<_> = (0..100_000u32).flat_map(u32::to_le_bytes).collect();
        let src = f.file("big.pak.cmp", &compressed(&data)).extracted_path;
        let dst = src.with_extension("");
        let size = data.len() as u64;
        assert!(decode_resource(&src, &dst, size - 1).is_err());
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 1);
        assert_eq!(decode_resource(&src, &dst, size).unwrap(), size);
        assert_eq!(fs::read(&dst).unwrap(), data);
        fs::write(&dst, b"user data").unwrap();
        assert_eq!(
            decode_resource(&src, &dst, size).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&dst).unwrap(), b"user data");
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 2);
    }

    #[test]
    fn corrupt_truncated_oversized_and_trailing_streams_never_publish() {
        let f = Fixture::new();
        let good = compressed(&[42; 1024]);
        let mut corrupt = good.clone();
        let n = corrupt.len();
        corrupt[n - 1] ^= 1;
        let mut trailing = good.clone();
        trailing.push(99);
        for (i, b) in [corrupt, good[..good.len() - 2].to_vec(), trailing]
            .iter()
            .enumerate()
        {
            let src = f.file(&format!("bad{i}.pak.cmp"), b);
            let dst = src.extracted_path.with_extension("");
            assert!(decode_resource(&src.extracted_path, &dst, 4096).is_err());
            assert!(!dst.exists());
        }
        let src = f.file("large.pak.cmp", &good);
        let dst = src.extracted_path.with_extension("");
        assert!(decode_resource(&src.extracted_path, &dst, 100).is_err());
        assert!(!dst.exists());
    }
}
