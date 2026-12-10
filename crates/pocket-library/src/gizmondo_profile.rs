//! Import and storage layout for a Gizmondo shell device.
use crate::{
    GameEntry, GamePlatform, GameSettings, Library, LibraryError, PreparedImport, ScreenPref,
};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub struct Volume {
    pub guest: &'static str,
    pub archive: &'static str,
    pub data: &'static str,
}

pub const FLASH: Volume = Volume {
    guest: "\\Flash Disk\\",
    archive: "Flash Disk",
    data: "flash",
};
pub const FLASH2: Volume = Volume {
    guest: "\\Flash Disk2\\",
    archive: "Flash Disk2",
    data: "flash2",
};
pub const WINDOWS: Volume = Volume {
    guest: "\\Windows\\",
    archive: "Windows",
    data: "windows",
};
pub const CARD: Volume = Volume {
    guest: "\\SD Card\\",
    archive: "SD Card",
    data: "cards/sd-card",
};
pub const VOLUMES: [Volume; 4] = [FLASH, FLASH2, WINDOWS, CARD];

const SHELL: &str = "GTShell.exe";

fn invalid(message: impl Into<String>) -> LibraryError {
    LibraryError::InvalidSettings(message.into())
}

fn find_root(source: &Path) -> Result<Option<PathBuf>, LibraryError> {
    let mut archive = zip::ZipArchive::new(fs::File::open(source)?)?;
    if archive.len() > crate::add_data::MAX_ENTRIES {
        return Err(invalid("Too many ZIP entries"));
    }
    let mut root = None;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let name = entry.name().replace('\\', "/");
        let parts: Vec<_> = name.split('/').collect();
        let [.., flash, shell] = parts.as_slice() else {
            continue;
        };
        if !flash.eq_ignore_ascii_case(FLASH2.archive) || !shell.eq_ignore_ascii_case(SHELL) {
            continue;
        }
        let path = crate::backup::safe_path(&name).map_err(|e| invalid(e.to_string()))?;
        if parts.len() > 3 || root.is_some() {
            return Err(invalid(
                "Expected one Flash Disk2/GTShell.exe at the ZIP root or one level below it",
            ));
        }
        root = Some(
            path.parent()
                .and_then(Path::parent)
                .unwrap_or(Path::new(""))
                .to_owned(),
        );
    }
    Ok(root)
}

pub(crate) fn arm_pe(path: &Path, dll: bool) -> Result<bool, LibraryError> {
    Ok(crate::sniff_pe(path)?.is_some_and(|pe| {
        matches!(
            pe.machine,
            crate::IMAGE_FILE_MACHINE_ARM
                | crate::IMAGE_FILE_MACHINE_THUMB
                | crate::IMAGE_FILE_MACHINE_ARMNT
        ) && pe.is_dll() == dll
    }))
}

pub(crate) fn prepare(
    library: &Library,
    source: &Path,
) -> Result<Option<PreparedImport>, LibraryError> {
    let Some(prefix) = find_root(source)? else {
        return Ok(None);
    };
    let name = source
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("profile");
    let id = crate::sanitize_id(Some(&format!("gtshell-{name}")));
    let previous = library.previous_import(
        &id,
        &source.file_name().unwrap_or_default().to_string_lossy(),
    )?;
    if previous
        .as_ref()
        .is_some_and(|entry| !entry.is_gizmondo_shell())
    {
        return Err(invalid("This archive name belongs to an existing application. Rename the ZIP and import it again."));
    }
    let staging = tempfile::Builder::new()
        .prefix(".pending-import-")
        .tempdir_in(library.root())?;
    let payload = staging.path().join("payload");
    fs::create_dir(&payload)?;
    crate::add_data::unpack_subtree(source, &payload, None)
        .map_err(|error| invalid(format!("Invalid Gizmondo GTShell profile: {error:#}")))?;
    let payload = if let Some(wrapper) = prefix.file_name() {
        crate::add_data::child(&payload, wrapper).map_err(|error| invalid(error.to_string()))?
    } else {
        payload
    };

    let directory = staging.path().join("apps").join(&id);
    let extracted = directory.join("extracted");
    fs::create_dir_all(&extracted)?;
    for volume in VOLUMES {
        let path = crate::add_data::child(&payload, volume.archive.as_ref())
            .map_err(|e| invalid(e.to_string()))?;
        if path.is_dir() {
            fs::rename(path, extracted.join(volume.archive))?;
        } else if path.exists() {
            return Err(invalid(format!("{} must be a directory", volume.archive)));
        } else {
            fs::create_dir(extracted.join(volume.archive))?;
        }
        fs::create_dir_all(directory.join("saves").join(volume.data))?;
    }

    let flash2 = extracted.join(FLASH2.archive);
    let shell =
        crate::add_data::child(&flash2, SHELL.as_ref()).map_err(|e| invalid(e.to_string()))?;
    if !shell.is_file() || !arm_pe(&shell, false)? {
        return Err(invalid(
            "Flash Disk2/GTShell.exe must be an ARM Windows CE executable",
        ));
    }
    let mfc = crate::add_data::child(&flash2, "mfcce400.dll".as_ref())
        .map_err(|e| invalid(e.to_string()))?;
    if !mfc.is_file() || !arm_pe(&mfc, true)? {
        return Err(invalid(
            "Place a loadable ARM mfcce400.dll beside GTShell.exe in Flash Disk2",
        ));
    }
    let entry = GameEntry {
        platform: Some(GamePlatform::GizmondoShell),
        id,
        display_name: "GTShell".into(),
        provider: Some("Gizmondo".into()),
        executable: PathBuf::from("extracted")
            .join(FLASH2.archive)
            .join(shell.file_name().ok_or(LibraryError::NoExecutable)?),
        source_cab: source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        install_dir: None,
        install_dirs: Vec::new(),
        save_prefix: None,
        registry: Vec::new(),
        imported_at: crate::now_unix_seconds(),
        settings: GameSettings {
            screen: ScreenPref::Landscape,
            max_slices: 0,
            import_executable_selected: true,
            ..GameSettings::default()
        },
        icon: (shell.metadata()?.len() <= 32 * 1024 * 1024)
            .then(|| crate::extract_icon_png(&directory, &shell))
            .flatten(),
        companions: crate::record_extracted_libraries(&extracted, &directory),
    };
    Ok(Some(PreparedImport {
        staging,
        target_root: library.root().to_path_buf(),
        profile: library.profile,
        zip_source: false,
        entries: vec![entry],
        updates: previous.into_iter().collect(),
        cabinet_choices: Vec::new(),
        executable_choices: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn profile(source: &Path, shell_machine: u16, mfc: bool) {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("shell.exe");
        let dll = directory.path().join("mfc.dll");
        crate::tests::write_stub_pe(&executable, shell_machine, 2);
        crate::tests::write_stub_pe(&dll, crate::IMAGE_FILE_MACHINE_ARM, 0x2002);
        let mut zip = zip::ZipWriter::new(fs::File::create(source).unwrap());
        for (name, bytes) in [
            (
                "Profile/flash disk2/gtSHELL.exe",
                fs::read(executable).unwrap(),
            ),
            ("Profile/Flash Disk/MyTones/mail.wav", b"tone".to_vec()),
            ("Profile/Windows/coredll.dll", fs::read(&dll).unwrap()),
            ("Profile/SD Card/autorun.exe", b"card".to_vec()),
        ] {
            zip.start_file(name, zip::write::FileOptions::default())
                .unwrap();
            zip.write_all(&bytes).unwrap();
        }
        if mfc {
            zip.start_file(
                "Profile/FLASH DISK2/MFCCE400.dll",
                zip::write::FileOptions::default(),
            )
            .unwrap();
            zip.write_all(&fs::read(dll).unwrap()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn zip_installs_an_app_and_reimport_preserves_its_volume_data() {
        let workspace = tempfile::tempdir().unwrap();
        let source = workspace.path().join("console.zip");
        profile(&source, crate::IMAGE_FILE_MACHINE_ARM, true);
        let root = workspace.path().join("library");
        let mut library = Library::open(&root).unwrap();

        let pending = library.prepare_import(&source).unwrap();
        assert!(pending.ce_profile_choices().is_empty());
        assert!(pending.platform_choices().is_empty());
        assert!(pending.executable_choices().is_empty());
        let installed = library.apply_prepared_import(pending, false).unwrap();
        let app = &installed[0];
        assert!(app.is_gizmondo_shell());
        assert!(crate::is_gizmondo_game(app, &root));
        assert_eq!(app.relative_dir(), Path::new("apps/gtshell-console"));
        assert_eq!(
            app.executable,
            Path::new("extracted/Flash Disk2/gtSHELL.exe")
        );
        assert!(app
            .extracted_dir(&root)
            .join("Windows/coredll.dll")
            .is_file());
        assert!(app.save_dir(&root).join(CARD.data).is_dir());

        let data = workspace.path().join("new.dll");
        fs::write(&data, b"local data").unwrap();
        crate::add_data::prepare_at(
            &library,
            &app.id,
            &data,
            "new.dll",
            false,
            crate::add_data::Destination::Windows,
        )
        .unwrap()
        .apply(&mut library, false)
        .unwrap();

        let pending = library.prepare_import(&source).unwrap();
        assert_eq!(pending.updates()[0].id, app.id);
        assert!(library.apply_prepared_import(pending, false).is_err());
        let pending = library.prepare_import(&source).unwrap();
        library.apply_prepared_import(pending, true).unwrap();
        assert_eq!(
            fs::read(app.save_dir(&root).join("windows/new.dll")).unwrap(),
            b"local data"
        );
        assert!(app.save_dir(&root).join(CARD.data).is_dir());

        let backup = workspace.path().join("backup.zip");
        crate::backup::save(&root, &backup).unwrap();
        let restored = workspace.path().join("restored");
        fs::create_dir(&restored).unwrap();
        crate::backup::restore(&restored, &backup, crate::backup::RestoreMode::Replace).unwrap();
        assert!(app.save_dir(&restored).join("windows/new.dll").is_file());
    }

    #[test]
    fn invalid_shell_zip_reports_the_missing_or_invalid_component() {
        let workspace = tempfile::tempdir().unwrap();
        let source = workspace.path().join("console.zip");
        let library = Library::open(workspace.path().join("library")).unwrap();
        for (machine, mfc, error) in [
            (0x14c, true, "GTShell.exe must be an ARM"),
            (
                crate::IMAGE_FILE_MACHINE_ARM,
                false,
                "mfcce400.dll beside GTShell.exe",
            ),
        ] {
            profile(&source, machine, mfc);
            assert!(
                matches!(library.prepare_import(&source), Err(e) if e.to_string().contains(error))
            );
        }
        assert!(library.games().is_empty());
    }
}
