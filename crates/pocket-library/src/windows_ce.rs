//! Explicit CE environment selection, independent of host frontend and image name.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Ce4,
    Ce5,
    Ce6,
}
impl Profile {
    pub const ALL: [Self; 3] = [Self::Ce4, Self::Ce5, Self::Ce6];
    pub fn label(self) -> &'static str {
        match self {
            Self::Ce4 => "Windows CE 4",
            Self::Ce5 => "Windows CE 5",
            Self::Ce6 => "Windows CE 6",
        }
    }
    pub fn version(self) -> (u32, u32, u32) {
        match self {
            Self::Ce4 => (4, 0, 0),
            Self::Ce5 => (5, 0, 0),
            Self::Ce6 => (6, 0, 0),
        }
    }
}

use crate::{
    GameEntry, GamePlatform, GameSettings, ImportExecutableChoice, Library, LibraryError,
    PreparedImport, ScreenPref,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Identify an extracted filesystem, never an old catalogue/configuration.
/// Selecting a CE version remains an explicit user decision.
pub(crate) fn prepare(
    library: &Library,
    source: &Path,
) -> Result<Option<PreparedImport>, LibraryError> {
    let mut image = None;
    if source.is_dir() {
        let candidates = crate::import_tree_files(source)?
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .is_some_and(|s| s.eq_ignore_ascii_case("coredll.dll"))
                    && p.parent()
                        .and_then(Path::file_name)
                        .is_some_and(|s| s.eq_ignore_ascii_case("Windows"))
            })
            .collect::<Vec<_>>();
        for path in candidates {
            set_image(
                &mut image,
                path.parent().unwrap().parent().unwrap().to_path_buf(),
            )?;
        }
    } else if source
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
    {
        let mut zip = zip::ZipArchive::new(fs::File::open(source)?)?;
        if zip.len() > 1_000_000 {
            return Err(LibraryError::InvalidSettings("Too many ZIP entries".into()));
        }
        for i in 0..zip.len() {
            let entry = zip.by_index(i)?;
            let name = entry.name().replace('\\', "/");
            if name.to_ascii_lowercase().ends_with("windows/coredll.dll") {
                let path = crate::backup::safe_path(&name)
                    .map_err(|e| LibraryError::InvalidSettings(e.to_string()))?;
                if path
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|s| s.eq_ignore_ascii_case("Windows"))
                {
                    set_image(
                        &mut image,
                        path.parent()
                            .unwrap()
                            .parent()
                            .unwrap_or(Path::new(""))
                            .to_path_buf(),
                    )?;
                }
            }
        }
    }
    let Some(image) = image else {
        return Ok(None);
    };
    let staging = tempfile::Builder::new()
        .prefix(".pending-import-")
        .tempdir_in(library.root())?;
    // Each import is a fresh device. Never merge an image by archive basename.
    let suffix = staging.path().file_name().unwrap().to_string_lossy();
    let id = crate::sanitize_id(Some(&format!(
        "ce-{}",
        suffix.trim_start_matches(".pending-import-")
    )));
    let directory = staging.path().join("winceos").join(&id);
    let extracted = directory.join("extracted");
    fs::create_dir_all(&extracted)?;
    if source.is_dir() {
        for path in crate::import_tree_files(&image)? {
            let rel = path
                .strip_prefix(&image)
                .map_err(|e| LibraryError::InvalidSettings(e.to_string()))?;
            if !pocket_cab::plain_path_below(&image, &path, false) {
                return Err(LibraryError::InvalidSettings(
                    "Image links are not supported".into(),
                ));
            }
            let dest = extracted.join(rel);
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::copy(path, dest)?;
        }
    } else {
        crate::add_data::unpack_subtree(source, &extracted, Some(&image))
            .map_err(|e| LibraryError::InvalidSettings(e.to_string()))?;
    }
    let files = crate::import_tree_files(&extracted)?;
    let core = files
        .iter()
        .find(|p| {
            p.file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("coredll.dll"))
                && p.parent()
                    .and_then(Path::file_name)
                    .is_some_and(|s| s.eq_ignore_ascii_case("Windows"))
        })
        .ok_or(LibraryError::NoExecutable)?;
    let header =
        crate::sniff_pe(core)?.ok_or_else(|| LibraryError::Pe("Invalid CE coredll.dll".into()))?;
    if !matches!(
        header.machine,
        crate::IMAGE_FILE_MACHINE_ARM
            | crate::IMAGE_FILE_MACHINE_THUMB
            | crate::IMAGE_FILE_MACHINE_ARMNT
    ) {
        return Err(LibraryError::NotArmPe(
            "Windows CE image requires ARM system files".into(),
        ));
    }
    let mut executables = crate::launch_executables_in(&directory)?;
    let index = executables.iter().position(|p| {
        p.to_string_lossy()
            .replace('\\', "/")
            .eq_ignore_ascii_case("extracted/Windows/explorer.exe")
    });
    if let Some(index) = index {
        executables.swap(0, index);
    }
    let executable = executables
        .first()
        .ok_or(LibraryError::NoExecutable)?
        .clone();
    let entry = GameEntry {
        platform: Some(GamePlatform::WindowsCe),
        id: id.clone(),
        display_name: "Windows CE".into(),
        provider: Some("Windows CE".into()),
        executable,
        source_cab: source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        install_dir: None,
        install_dirs: vec![],
        save_prefix: None,
        registry: vec![],
        imported_at: crate::now_unix_seconds(),
        settings: GameSettings {
            screen: ScreenPref::VgaLandscape,
            max_slices: 0,
            import_executable_selected: true,
            ..Default::default()
        },
        icon: None,
        companions: vec![],
    };
    crate::write_json(&directory.join("game.json"), &entry)?;
    Ok(Some(PreparedImport {
        staging,
        target_root: library.root().to_path_buf(),
        profile: library.profile,
        zip_source: false,
        entries: vec![entry],
        updates: vec![],
        cabinet_choices: vec![],
        executable_choices: vec![ImportExecutableChoice {
            id,
            display_name: "Windows CE desktop (Windows/explorer.exe) or another application".into(),
            executables,
        }],
    }))
}
fn set_image(image: &mut Option<PathBuf>, path: PathBuf) -> Result<(), LibraryError> {
    if image.as_ref().is_some_and(|old| old != &path) {
        return Err(LibraryError::InvalidSettings(
            "Multiple Windows CE filesystems found. Import each image separately.".into(),
        ));
    }
    *image = Some(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn archive(root: &Path) -> PathBuf {
        let pe = root.join("core.dll");
        crate::tests::write_stub_pe(&pe, crate::IMAGE_FILE_MACHINE_ARM, 0x2002);
        let exe = root.join("explorer.exe");
        crate::tests::write_stub_pe(&exe, crate::IMAGE_FILE_MACHINE_ARM, 2);
        let zip = root.join("backup.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        for (name, bytes) in [
            (
                "ce-images/wince6/fs/Windows/coredll.dll",
                fs::read(pe).unwrap(),
            ),
            (
                "ce-images/wince6/fs/Windows/explorer.exe",
                fs::read(exe).unwrap(),
            ),
            (
                "ce-images/wince6/fs/Windows/default.hv",
                b"source registry".to_vec(),
            ),
            ("games/game/saves/private.dat", b"old save".to_vec()),
            ("config.json", b"unrelated config".to_vec()),
            ("ce-data/wince6/registry.json", b"old device".to_vec()),
        ] {
            writer
                .start_file(name, zip::write::FileOptions::default())
                .unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.finish().unwrap();
        zip
    }
    fn install(library: &mut Library, source: &Path) -> GameEntry {
        let mut pending = library.prepare_import(source).unwrap();
        let id = pending.entries()[0].id.clone();
        assert!(pending.platform_choices().is_empty());
        assert_eq!(pending.ce_profile_choices().len(), 1);
        assert!(pending.choose_ce_profile(&id, Profile::Ce6));
        assert!(pending.choose_executable(&id, 0));
        library
            .apply_prepared_import(pending, false)
            .unwrap()
            .remove(0)
    }
    #[test]
    fn backup_import_retains_only_the_image_and_requires_an_explicit_profile() {
        let source = tempfile::tempdir().unwrap();
        let zip = archive(source.path());
        let root = tempfile::tempdir().unwrap();
        let mut library = Library::open(root.path()).unwrap();
        let pending = library.prepare_import(&zip).unwrap();
        assert!(library.apply_prepared_import(pending, false).is_err());
        let game = install(&mut library, &zip);
        assert!(game.relative_dir().starts_with("winceos"));
        assert_eq!(
            game.guest_launch_paths(root.path()).unwrap().module_path,
            "\\Windows\\explorer.exe"
        );
        assert!(!game.save_dir(root.path()).exists());
        assert_eq!(
            fs::read(game.extracted_dir(root.path()).join("Windows/default.hv")).unwrap(),
            b"source registry"
        );
        assert!(!root.path().join("ce-data").exists());
        assert_eq!(fs::read_dir(root.path().join("games")).unwrap().count(), 0);
        assert!(root
            .path()
            .join(game.relative_dir())
            .join("game.json")
            .is_file());
    }
    #[test]
    fn backup_round_trip_keeps_ce_sources_overlays_and_slots_in_their_category() {
        let fixture = tempfile::tempdir().unwrap();
        let zip = archive(fixture.path());
        let root = tempfile::tempdir().unwrap();
        let mut library = Library::open(root.path()).unwrap();
        let game = install(&mut library, &zip);
        let private = game
            .save_dir(root.path())
            .join("fs/My Documents/situation.dat");
        fs::create_dir_all(private.parent().unwrap()).unwrap();
        fs::write(&private, b"private data").unwrap();
        let slot = crate::snapshot_slot::path_for(root.path(), &game);
        assert!(slot.starts_with(root.path().join(game.relative_dir())));
        fs::create_dir_all(slot.parent().unwrap()).unwrap();
        fs::write(&slot, b"opaque snapshot payload").unwrap();
        let archive = fixture.path().join("library.zip");
        crate::backup::save(root.path(), &archive).unwrap();
        let destination = tempfile::tempdir().unwrap();
        Library::open(destination.path()).unwrap();
        crate::backup::restore(
            destination.path(),
            &archive,
            crate::backup::RestoreMode::MergeNoOverwrite,
        )
        .unwrap();
        let restored = Library::open(destination.path()).unwrap();
        let entry = restored.get(&game.id).unwrap();
        assert!(entry.is_windows_ce());
        assert!(entry.launch_path(destination.path()).is_file());
        assert_eq!(
            fs::read(
                entry
                    .save_dir(destination.path())
                    .join("fs/My Documents/situation.dat")
            )
            .unwrap(),
            b"private data"
        );
        assert_eq!(
            fs::read(crate::snapshot_slot::path_for(destination.path(), entry)).unwrap(),
            b"opaque snapshot payload"
        );
        assert!(!destination.path().join("games").join(&game.id).exists());
    }

    #[test]
    fn repeated_imports_are_independent_and_overlay_executables_can_be_selected() {
        let source = tempfile::tempdir().unwrap();
        let zip = archive(source.path());
        let root = tempfile::tempdir().unwrap();
        let mut lib = Library::open(root.path()).unwrap();
        let first = install(&mut lib, &zip);
        let second = install(&mut lib, &zip);
        assert_ne!(first.id, second.id);
        let path = source.path().join("tool.exe");
        crate::tests::write_stub_pe(&path, crate::IMAGE_FILE_MACHINE_ARM, 2);
        let mut pending = crate::add_data::prepare_at(
            &lib,
            &first.id,
            &path,
            "tool.exe",
            false,
            crate::add_data::Destination::DeviceRoot,
        )
        .unwrap();
        pending.choose_executable(Some("tool.exe")).unwrap();
        pending.apply(&mut lib, false).unwrap();
        let entry = lib.get(&first.id).unwrap();
        assert_eq!(entry.executable, PathBuf::from("saves/fs/tool.exe"));
        assert!(lib
            .launch_executables(&first.id)
            .unwrap()
            .contains(&entry.executable));
        assert_eq!(
            entry.guest_launch_paths(root.path()).unwrap().module_path,
            "\\tool.exe"
        );
        assert!(!second.save_dir(root.path()).exists());
        lib.switch_launch_executable(&first.id, Path::new("extracted/Windows/explorer.exe"))
            .unwrap();
        lib.rename_game(&first.id, "CE test").unwrap();
        let settings = lib.get(&first.id).unwrap().settings.clone();
        lib.update_settings(&first.id, settings).unwrap();
        lib.remove(&first.id).unwrap();
        assert!(lib.get(&second.id).is_some());
        assert!(second.extracted_dir(root.path()).is_dir());
    }
}
