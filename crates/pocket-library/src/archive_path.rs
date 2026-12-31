//! ZIP and RAR extraction into private staging directories shared by the library and CLI.
use crate::LibraryError;
use std::collections::{hash_map::Entry, HashMap};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Keep the extracted tree private until classification has completed.
/// Portable games can transfer the tree directly to the publisher.
pub(super) struct StagedArchive {
    pub staging: tempfile::TempDir,
    pub extracted_dir: PathBuf,
    pub written: Vec<PathBuf>,
}

impl StagedArchive {
    pub fn new(
        library: &crate::Library,
        extract: impl FnOnce(&Path) -> Result<Vec<PathBuf>, LibraryError>,
    ) -> Result<Self, LibraryError> {
        let staging = tempfile::Builder::new()
            .prefix(".archive-import-")
            .tempdir_in(library.root.join("games"))?;
        let extracted_dir = staging.path().join("single/extracted");
        fs::create_dir_all(&extracted_dir)?;
        let written = extract(&extracted_dir)?;
        if written.is_empty() {
            return Err(LibraryError::NoExecutable);
        }
        Ok(Self {
            staging,
            extracted_dir,
            written,
        })
    }
}

pub(crate) fn is_device_name(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

/// Normalize both separators and preserve the legacy RAR lossy UTF-8 conversion.
/// Some packers include a C terminator and zero padding. Never discard a nonzero
/// suffix. Extraction additionally rejects rooted names and empty file paths.
pub fn relative_path(raw: &[u8]) -> Option<PathBuf> {
    let name = String::from_utf8_lossy(raw);
    let mut path = PathBuf::new();
    for part in name.trim_end_matches('\0').split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".."
            || part.ends_with(['.', ' '])
            || part.contains([':', '<', '>', '"', '|', '?', '*'])
            || part.chars().any(|c| c.is_ascii_control())
            || is_device_name(part)
            || pocket_kernel::vfs::Vfs::is_overlay_storage_component(part)
        {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn directory_names(path: &Path) -> io::Result<HashMap<String, OsString>> {
    let mut names = HashMap::new();
    for entry in fs::read_dir(path)? {
        let name = entry?.file_name();
        let key = name.to_string_lossy().to_ascii_lowercase();
        if names.insert(key, name).is_some() {
            return Err(invalid(format!("Ambiguous names in {}", path.display())));
        }
    }
    Ok(names)
}

/// Cache each directory once, including files installed before a nested ZIP.
/// Match the VFS ASCII case policy and preserve existing directory spelling.
#[derive(Default)]
struct Staging {
    directories: HashMap<PathBuf, HashMap<String, OsString>>,
    written: Vec<PathBuf>,
}

impl Staging {
    fn open(&mut self, root: &Path, raw: &[u8], directory: bool) -> io::Result<Option<File>> {
        let relative = relative_path(raw)
            .filter(|p| {
                !raw.starts_with(b"/")
                    && !raw.starts_with(b"\\")
                    && (directory || !p.as_os_str().is_empty())
            })
            .ok_or_else(|| {
                invalid(format!(
                    "Invalid archive path: {:?}",
                    String::from_utf8_lossy(raw)
                ))
            })?;
        let mut path = root.to_path_buf();
        let mut parts = relative.iter().peekable();
        while let Some(part) = parts.next() {
            let names = match self.directories.entry(path.clone()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(directory_names(&path)?),
            };
            let key = part.to_string_lossy().to_ascii_lowercase();
            let file = !directory && parts.peek().is_none();
            if let Some(existing) = names.get(&key) {
                path.push(existing);
                let meta = fs::symlink_metadata(&path)?;
                if file || !meta.is_dir() || crate::add_data::is_reparse_point(&meta) {
                    return Err(invalid(format!(
                        "Conflicting archive path: {}",
                        path.display()
                    )));
                }
            } else {
                names.insert(key, part.to_owned());
                path.push(part);
                if file {
                    let output = File::create_new(&path)?;
                    self.written.push(path);
                    return Ok(Some(output));
                }
                fs::create_dir(&path)?;
            }
        }
        Ok(None)
    }
}

/// Extract into a caller-owned private directory. Discard the staging tree on error.
pub fn extract_zip(source: &Path, root: &Path) -> Result<Vec<PathBuf>, LibraryError> {
    let mut zip = zip::ZipArchive::new(File::open(source)?)?;
    // The ZIP index hides all but one entry with the same raw name.
    if zip.has_duplicate_names() {
        return Err(invalid("Duplicate ZIP path in central directory").into());
    }
    let mut stage = Staging::default();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let name = entry.name()?;
        if entry
            .unix_mode()
            .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000))
        {
            return Err(invalid(format!("Unsupported ZIP member: {name:?}")).into());
        }
        let directory = name.trim_end_matches('\0').ends_with(['/', '\\']);
        if directory && entry.size() != 0 {
            return Err(invalid(format!("ZIP directory contains data: {name:?}")).into());
        }
        if let Some(mut file) = stage.open(root, name.as_bytes(), directory)? {
            let expected = entry.size();
            let mut reader = entry.by_ref().take(expected.saturating_add(1));
            if io::copy(&mut reader, &mut file)? != expected {
                return Err(invalid(format!("Invalid ZIP entry size at index {index}")).into());
            }
        }
    }
    Ok(stage.written)
}

/// Stream RAR members into the same private staging layout as ZIP members.
pub fn extract_rar(source: &Path, root: &Path) -> Result<Vec<PathBuf>, LibraryError> {
    let archive = rars::ArchiveReader::read_path(source)
        .map_err(|error| LibraryError::Rar(error.to_string()))?;
    let mut stage = Staging::default();
    archive
        .extract_to(None, |meta| {
            match stage.open(root, meta.name_bytes(), meta.is_directory)? {
                Some(file) => Ok(Box::new(file)),
                None => Ok(Box::new(io::sink())),
            }
        })
        .map_err(|error| LibraryError::Rar(error.to_string()))?;
    Ok(stage.written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_mixed_separators_and_dot_components() {
        let expected = PathBuf::from("Games").join("New Game").join("Play.EXE");
        for name in [r"/Games//./New Game\Play.EXE", r"Games\New Game\\Play.EXE"] {
            assert_eq!(relative_path(name.as_bytes()).as_ref(), Some(&expected));
        }
    }

    #[test]
    fn rejects_parent_and_colon_components_at_any_depth() {
        for name in ["..", r"a\..\b", "a/..", "C:/game.exe", "a/b:c"] {
            assert_eq!(relative_path(name.as_bytes()), None, "{name}");
        }
    }

    #[test]
    fn preserves_legacy_empty_and_non_utf8_names() {
        assert_eq!(relative_path(b""), Some(PathBuf::new()));
        assert_eq!(relative_path(br"./\\."), Some(PathBuf::new()));
        assert_eq!(relative_path(b"a\xff.exe"), Some("a\u{fffd}.exe".into()));
    }

    #[test]
    fn only_trailing_zero_padding_is_ignored() {
        assert_eq!(relative_path(b"File.txt\0\0"), Some("File.txt".into()));
        for name in [
            "a\0b", "a\0/../x", "NUL.txt", "a/lpt1", "x. ", "bar.", "abc?",
        ] {
            assert_eq!(relative_path(name.as_bytes()), None, "{name:?}");
        }
    }

    fn zip(dir: &Path, names: &[&str]) -> PathBuf {
        use std::io::Write;
        let path = dir.join("test.zip");
        let mut writer = zip::ZipWriter::new(File::create(&path).unwrap());
        for name in names {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"payload").unwrap();
        }
        writer.finish().unwrap();
        path
    }

    #[test]
    fn zip_reuses_directory_spelling_and_keeps_entry_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = zip(root, &["Data\\./one.txt\0", "DATA//two.txt"]);
        let paths = extract_zip(&source, root).unwrap();
        assert_eq!(
            paths,
            [root.join("Data/one.txt"), root.join("Data/two.txt")]
        );
        assert_eq!(fs::read(&paths[0]).unwrap(), b"payload");
    }

    #[test]
    fn invalid_or_conflicting_members_abort_before_library_publication() {
        for name in [
            "DATA\\./one.txt\0",
            "data",
            "data/one.txt/x",
            "a\0b",
            "/x",
            "\\x",
            "../x",
            "C:\\x",
            "\0",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let source = zip(dir.path(), &["Data/one.txt", name]);
            let root = dir.path().join("library");
            let mut lib = crate::Library::open(&root).unwrap();
            let error = lib.import_zip(&source).unwrap_err();
            assert!(
                matches!(error, LibraryError::Io(ref e) if e.kind() == io::ErrorKind::InvalidData),
                "{name:?}: {error}"
            );
            assert!(lib.games().is_empty());
            assert_eq!(fs::read_dir(root.join("games")).unwrap().count(), 0);
        }
    }

    #[test]
    fn rejected_update_preserves_catalogue_executable_and_save() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        let fixture = dir.path().join("fixture.exe");
        crate::tests::write_pe_importing(&fixture, &[]);
        let bytes = fs::read(&fixture).unwrap();
        let source = dir.path().join("test.zip");
        let mut writer = zip::ZipWriter::new(File::create(&source).unwrap());
        writer
            .start_file("Game.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
        writer.finish().unwrap();

        let mut library = crate::Library::open(&root).unwrap();
        let game = library.import_zip(&source).unwrap().clone();
        let save = game.save_dir(&root).join("slot.dat");
        fs::create_dir_all(game.save_dir(&root)).unwrap();
        fs::write(&save, b"saved").unwrap();
        let catalogue = root.join("library.json");
        let before = fs::read(&catalogue).unwrap();

        let update = zip(dir.path(), &["Game.exe", "./GAME.EXE"]);
        assert!(
            matches!(library.prepare_import(update), Err(LibraryError::Io(ref e))
             if e.kind() == io::ErrorKind::InvalidData)
        );
        assert_eq!(fs::read(catalogue).unwrap(), before);
        assert_eq!(fs::read(game.executable_path(&root)).unwrap(), bytes);
        assert_eq!(fs::read(save).unwrap(), b"saved");
    }

    #[test]
    fn zip_links_are_not_extracted_as_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("links.zip");
        let mut writer = zip::ZipWriter::new(File::create(&source).unwrap());
        writer
            .add_symlink("game", "Game.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.finish().unwrap();
        assert!(extract_zip(&source, dir.path()).is_err());
        assert!(!dir.path().join("game").exists());
    }

    #[test]
    fn duplicate_central_directory_names_are_rejected_before_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/legacy-backup-duplicate.zip");
        let error = extract_zip(&source, dir.path()).unwrap_err();
        assert!(error.to_string().contains("Duplicate ZIP path"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn rar_and_zip_share_directory_and_collision_rules() {
        use rars::{rar15_40, ArchiveVersion, FeatureSet};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = root.join("game.rar");
        let bytes = rar15_40::write_stored_archive(
            &[rar15_40::StoredEntry {
                name: b"Data\\sound.bin",
                data: b"original",
                file_time: 0,
                file_attr: 0x20,
                host_os: 3,
                password: None,
                file_comment: None,
            }],
            rar15_40::WriterOptions::new(ArchiveVersion::Rar15, FeatureSet::store_only()),
        )
        .unwrap();
        fs::write(&source, bytes).unwrap();
        let paths = extract_rar(&source, root).unwrap();
        assert_eq!(paths, [root.join("Data/sound.bin")]);
        assert!(extract_zip(&zip(root, &["data/SOUND.bin"]), root).is_err());
        assert_eq!(fs::read(&paths[0]).unwrap(), b"original");
    }

    #[cfg(unix)]
    #[test]
    fn nested_extraction_does_not_follow_an_existing_directory_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("data")).unwrap();
        let source = zip(dir.path(), &["data/test"]);
        assert!(extract_zip(&source, dir.path()).is_err());
        assert!(!outside.path().join("test").exists());
    }
}
