//! Explicit CE environment selection, independent of host frontend and image name.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Ce211,
    Ce3,
    Ce4,
    Ce5,
    Ce6,
}
impl Profile {
    pub const ALL: [Self; 5] = [Self::Ce211, Self::Ce3, Self::Ce4, Self::Ce5, Self::Ce6];
    pub fn label(self) -> &'static str {
        match self {
            Self::Ce211 => "Windows CE 2.11",
            Self::Ce3 => "Windows CE 3",
            Self::Ce4 => "Windows CE 4",
            Self::Ce5 => "Windows CE 5",
            Self::Ce6 => "Windows CE 6",
        }
    }
    pub(crate) fn badge(self) -> &'static str {
        match self {
            Self::Ce211 => "CE 2.11",
            Self::Ce3 => "CE 3",
            Self::Ce4 => "CE 4",
            Self::Ce5 => "CE 5",
            Self::Ce6 => "CE 6",
        }
    }
    pub fn version(self) -> (u32, u32, u32) {
        match self {
            Self::Ce211 => (2, 11, 0),
            Self::Ce3 => (3, 0, 0),
            Self::Ce4 => (4, 0, 0),
            Self::Ce5 => (5, 0, 0),
            Self::Ce6 => (6, 0, 0),
        }
    }
}
impl std::str::FromStr for Profile {
    type Err = &'static str;

    fn from_str(version: &str) -> Result<Self, Self::Err> {
        match version {
            "2.11" => Ok(Self::Ce211),
            "3" | "3.0" => Ok(Self::Ce3),
            "4" => Ok(Self::Ce4),
            "5" => Ok(Self::Ce5),
            "6" => Ok(Self::Ce6),
            _ => Err("choose 2.11, 3, 4, 5 or 6"),
        }
    }
}

/// Compatibility identity for a single Pocket PC application. Keep these
/// choices separate from the profiles supported by the native image loader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PocketPcVersion {
    Automatic,
    #[serde(rename = "2.11")]
    Ce211,
    #[serde(rename = "3.0")]
    Ce30,
    #[serde(rename = "4.0")]
    Ce40,
    #[serde(rename = "4.10")]
    Ce410,
    #[serde(rename = "4.20", alias = "4.2")]
    Ce420,
    #[serde(rename = "4.21")]
    Ce421,
    #[serde(rename = "5.0")]
    Ce50,
    #[serde(rename = "5.1")]
    Ce51,
    #[serde(rename = "5.2")]
    Ce52,
    #[serde(rename = "6.0")]
    Ce60,
}
impl PocketPcVersion {
    pub const ALL: [Self; 11] = [
        Self::Automatic,
        Self::Ce211,
        Self::Ce30,
        Self::Ce40,
        Self::Ce410,
        Self::Ce420,
        Self::Ce421,
        Self::Ce50,
        Self::Ce51,
        Self::Ce52,
        Self::Ce60,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Ce211 => "Windows CE 2.11",
            Self::Ce30 => "Pocket PC 2000 / 2002",
            Self::Ce40 => "Windows CE 4.0",
            Self::Ce410 => "Windows CE 4.10",
            Self::Ce420 => "WM 2003",
            Self::Ce421 => "WM 2003 SE",
            Self::Ce50 => "Windows CE 5.0",
            Self::Ce51 => "WM 5.0",
            Self::Ce52 => "WM 6.x",
            Self::Ce60 => "Windows CE 6.0",
        }
    }

    pub(crate) fn badge(self, minimum: bool) -> &'static str {
        let labels = match self {
            Self::Automatic => return self.label(),
            Self::Ce211 => ["CE 2.11", "CE 2.11+"],
            Self::Ce30 => ["CE 3.0", "CE 3.0+"],
            Self::Ce40 => ["CE 4.0", "CE 4.0+"],
            Self::Ce410 => ["CE 4.10", "CE 4.10+"],
            Self::Ce420 => ["WM 2003", "WM 2003+"],
            Self::Ce421 => ["WM 2003 SE", "WM 2003 SE+"],
            Self::Ce50 => ["CE 5.0", "CE 5.0+"],
            Self::Ce51 => ["WM 5.0", "WM 5.0+"],
            Self::Ce52 => ["WM 6.x", "WM 6.x+"],
            Self::Ce60 => ["CE 6.0", "CE 6.0+"],
        };
        labels[usize::from(minimum)]
    }

    /// The catalogue and Automatic must recognize the same native PE targets.
    pub(crate) fn from_target((major, minor): (u16, u16)) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| {
            choice
                .fixed_version()
                .is_some_and(|(a, b, _)| (a, b) == (major.into(), minor.into()))
        })
    }

    pub fn fixed_version(self) -> Option<(u32, u32, u32)> {
        Some(match self {
            Self::Automatic => return None,
            Self::Ce211 => (2, 11, 0),
            Self::Ce30 => (3, 0, 0),
            Self::Ce40 => (4, 0, 0),
            Self::Ce410 => (4, 10, 0),
            Self::Ce420 => (4, 20, 1081),
            Self::Ce421 => (4, 21, 1088),
            Self::Ce50 => (5, 0, 0),
            Self::Ce51 => (5, 1, 0),
            Self::Ce52 => pocket_kernel::DEFAULT_POCKET_PC_VERSION,
            Self::Ce60 => (6, 0, 0),
        })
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
            let name = entry.name()?.replace('\\', "/");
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
            pocket_host_fs::copy_data(path, dest)?;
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
        return Err(LibraryError::WindowsCeSystemArchitecture {
            file: core
                .strip_prefix(&extracted)
                .unwrap_or(core)
                .display()
                .to_string(),
            machine: header.machine,
            architecture: match header.machine {
                0x0166 => "MIPS R4000",
                0x014c => "x86",
                0x01a2 => "SH-3",
                0x01a6 => "SH-4",
                _ => "an unsupported architecture",
            },
        });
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

/// Complete the legacy Pocket IE registration in the new device's private
/// registry. The source filesystem and its registry files are read-only.
pub(crate) fn initialize_pocket_ie(filesystem: &Path, saves: &Path) -> anyhow::Result<()> {
    use pocket_kernel::{
        ce_hive::image,
        registry::{Registry, RegistryValue},
    };

    let mut windows = None;
    for entry in fs::read_dir(filesystem)? {
        let entry = entry?;
        if entry.file_name().eq_ignore_ascii_case("Windows") && entry.file_type()?.is_dir() {
            anyhow::ensure!(
                windows.replace(entry.path()).is_none(),
                "Ambiguous Windows directories"
            );
        }
    }
    let Some(windows) = windows else {
        return Ok(());
    };
    let entries = fs::read_dir(windows)?.collect::<std::io::Result<Vec<_>>>()?;
    let mut files = std::collections::HashSet::new();
    for entry in &entries {
        if entry.file_type()?.is_file() {
            files.insert(entry.file_name().to_ascii_lowercase());
        }
    }
    if !["iexplore.exe", "asform.dll", "webview.dll", "blank.htm"]
        .iter()
        .all(|name| files.contains(std::ffi::OsStr::new(name)))
    {
        return Ok(());
    }

    let mut registry = Registry::with_device_defaults();
    image::seed(&mut registry, &image::load(&entries)?)?;
    for (key, name, value) in [
        (
            r"HKCU\Software\Apps\PocketIE",
            "StartPage",
            "file:///windows/blank.htm",
        ),
        (
            r"HKCR\CLSID\{2ECBC943-FF44-11CF-B8A5-A8AE00C10000}\InprocServer32",
            "",
            "asform.dll",
        ),
        (
            r"HKCR\CLSID\{698E3FCA-70C3-11D0-81E8-00A0C90AD20A}\InprocServer32",
            "",
            "webview.dll",
        ),
        (r"HKCR\.htm", "", "htmlfile"),
        (
            r"HKCR\htmlfile\shell\open\command",
            "",
            "iexplore.exe file:%1",
        ),
    ] {
        if registry.value(key, name).is_none()
            && (!name.is_empty() || registry.value(key, "default").is_none())
        {
            anyhow::ensure!(
                registry.set_value(key, name, RegistryValue::Sz(value.into())),
                "Registry allocation failed for {key}"
            );
        }
    }
    fs::create_dir_all(saves)?;
    registry.configure_persistence(&saves.join("registry.json"))?;
    registry.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn supported_targets_round_trip_and_image_profiles_have_a_native_abi() {
        for choice in PocketPcVersion::ALL {
            if let Some((major, minor, _)) = choice.fixed_version() {
                assert_eq!(
                    PocketPcVersion::from_target((major as u16, minor as u16)),
                    Some(choice)
                );
            }
        }
        assert_eq!(PocketPcVersion::from_target((4, 2)), None);
        for profile in Profile::ALL {
            assert!(
                pocket_kernel::ce_services::ApiSetAbi::for_image_version(profile.version())
                    .is_some()
            );
        }
    }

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
                .start_file(name, zip::write::SimpleFileOptions::default())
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
    fn mixed_image_rejects_non_arm_system_core_with_a_real_filename_and_atomic_cleanup() {
        let source = tempfile::tempdir().unwrap();
        let windows = source.path().join("Windows");
        fs::create_dir(&windows).unwrap();
        crate::tests::write_stub_pe(&windows.join("coredll.dll"), 0x0166, 2);
        crate::tests::write_stub_pe(
            &windows.join("explorer.exe"),
            crate::IMAGE_FILE_MACHINE_ARM,
            2,
        );
        let original = fs::read(windows.join("coredll.dll")).unwrap();
        let destination = tempfile::tempdir().unwrap();
        let library = Library::open(destination.path()).unwrap();
        let error = match library.prepare_import(source.path()) {
            Err(e) => e,
            Ok(_) => panic!("a mixed image with a MIPS system core must be rejected"),
        };
        assert!(
            matches!(&error,LibraryError::WindowsCeSystemArchitecture {file,machine:0x0166,architecture:"MIPS R4000"} if Path::new(file)==Path::new("Windows/coredll.dll"))
        );
        assert!(!error
            .to_string()
            .contains("file `Windows CE image requires"));
        assert!(library.games().is_empty());
        assert_eq!(fs::read(windows.join("coredll.dll")).unwrap(), original);
    }

    #[test]
    fn reconstructed_arm_image_import_preserves_stale_headers_and_original_bytes() {
        let source = tempfile::tempdir().unwrap();
        let core = source.path().join("Windows/coredll.dll");
        crate::tests::write_pe_importing(&core, &[]);
        let mut bytes = fs::read(&core).unwrap();
        bytes.resize(0x400, 0);
        bytes[0x84..0x86].copy_from_slice(&0x0166u16.to_le_bytes());
        bytes[0x96..0x98].copy_from_slice(&0x2102u16.to_le_bytes());
        for (offset, value) in [
            (0x98 + 104, 0u32),
            (0x98 + 108, 0), // No imports.
            (0x98 + 120, 0x1020),
            (0x98 + 124, 8), // Packed ARM table.
            (0x178 + 8, 0x200),
            (0x178 + 16, 0x200),
            (0x178 + 36, 0x6000_0020),
            (0x200, 0xe3a0_0001),
            (0x204, 0xe12f_ff1e),
            (0x220, 0x11000),
            (0x224, 0x4000_0200),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        fs::write(&core, &bytes).unwrap();
        let explorer = core.with_file_name("explorer.exe");
        let mut executable = bytes.clone();
        executable[0x96..0x98].copy_from_slice(&0x0102u16.to_le_bytes());
        fs::write(&explorer, &executable).unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut library = Library::open(root.path()).unwrap();
        let mut pending = library.prepare_import(source.path()).unwrap();
        let id = pending.entries()[0].id.clone();
        assert!(pending.choose_ce_profile(&id, Profile::Ce4));
        assert!(pending.choose_executable(&id, 0));
        let installed = library
            .apply_prepared_import(pending, false)
            .unwrap()
            .remove(0);
        let installed_core = installed
            .extracted_dir(root.path())
            .join("Windows/coredll.dll");
        assert_eq!(fs::read(installed_core).unwrap(), bytes);
        assert_eq!(fs::read(core).unwrap(), bytes);
        assert_eq!(fs::read(explorer).unwrap(), executable);
        assert_eq!(
            pocket_pe::load_bytes(&executable).unwrap().machine,
            pocket_pe::machine::ARM
        );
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
    fn pocket_ie_defaults_are_persisted_at_import_only_for_ce211_with_browser_files() {
        use pocket_kernel::{
            ce_hive::flat::SIGNATURE,
            registry::{Registry, RegistryValue},
        };
        let source = tempfile::tempdir().unwrap();
        let windows = source.path().join("wInDoWs");
        fs::create_dir(&windows).unwrap();
        for (name, flags) in [
            ("coredll.dll", 0x2002),
            ("explorer.exe", 2),
            ("IEXPLORE.EXE", 2),
        ] {
            crate::tests::write_stub_pe(&windows.join(name), crate::IMAGE_FILE_MACHINE_ARM, flags);
        }
        fs::write(windows.join("asform.dll"), []).unwrap();
        fs::write(windows.join("BLANK.HTM"), []).unwrap();
        let mut fdf = SIGNATURE.to_vec();
        fdf.extend([0; 4]);
        let key: Vec<_> = r"Software\Apps\PocketIE".encode_utf16().collect();
        let name: Vec<_> = "StartPage".encode_utf16().collect();
        let home: Vec<_> = "file:///windows/custom.htm\0".encode_utf16().collect();
        for (kind, words) in [
            (1u16, [[1, key.len() as u16].as_slice(), &key].concat()),
            (
                2,
                [
                    [1, name.len() as u16, (home.len() * 2) as u16].as_slice(),
                    &name,
                    &home,
                ]
                .concat(),
            ),
        ] {
            fdf.extend(((words.len() * 2) as u16).to_le_bytes());
            fdf.extend(kind.to_le_bytes());
            fdf.extend(words.into_iter().flat_map(u16::to_le_bytes));
        }
        let len = fdf.len() as u32;
        fdf[4..8].copy_from_slice(&len.to_le_bytes());
        fs::write(windows.join("default.fdf"), &fdf).unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut library = Library::open(root.path()).unwrap();
        for (profile, has_webview, expected) in [
            (Profile::Ce211, false, false),
            (Profile::Ce3, true, false),
            (Profile::Ce211, true, true),
        ] {
            if has_webview {
                fs::write(windows.join("webview.dll"), []).unwrap();
            }
            let mut pending = library.prepare_import(source.path()).unwrap();
            let id = pending.entries()[0].id.clone();
            assert!(pending.choose_ce_profile(&id, profile));
            let game = library
                .apply_prepared_import(pending, false)
                .unwrap()
                .remove(0);
            let path = game.save_dir(root.path()).join("registry.json");
            assert_eq!(path.is_file(), expected);
            if expected {
                let mut registry = Registry::new();
                registry.configure_persistence(&path).unwrap();
                assert_eq!(
                    registry.value(r"HKCU\Software\Apps\PocketIE", "StartPage"),
                    Some(RegistryValue::Sz("file:///windows/custom.htm".into()))
                );
                assert_eq!(
                    registry.value(
                        r"HKCR\CLSID\{698E3FCA-70C3-11D0-81E8-00A0C90AD20A}\InprocServer32",
                        ""
                    ),
                    Some(RegistryValue::Sz("webview.dll".into()))
                );
                assert_eq!(
                    registry.value(r"HKCR\.htm", ""),
                    Some(RegistryValue::Sz("htmlfile".into()))
                );
            }
        }
        assert_eq!(fs::read(windows.join("default.fdf")).unwrap(), fdf);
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
