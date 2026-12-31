//! Import and storage layout for a Gizmondo shell device.

use crate::{
    GameEntry, GamePlatform, GameSettings, Library, LibraryError, PreparedImport, ScreenPref,
};
use pocket_kernel::device_status::SimulatedIdentity;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

mod version;

pub const DEFAULT_OPERATOR: &str = "PocketHLE-Telecom";
pub const DEFAULT_SIGNAL: u8 = 50;
pub const SIM_EMULATION_LABEL: &str = "SIM Emulation";
pub const SHOW_IMSI_FIELD: bool = false;
pub const IMPORT_SD_CARD_LABEL: &str = "Import SD Card (ZIP or VHD image)…";
pub const HOST_RADIO_HINT: &str =
    "To use a real SIM, enable Telephony (PAL1) in Gizmondo Options and turn off SIM Emulation.";

/// Virtual equipment identity generated once for each installed Gizmondo.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProfileIdentity {
    pub imei: String,
}

impl ProfileIdentity {
    pub(crate) fn generate() -> Result<Self, LibraryError> {
        let random = || getrandom::u64().map_err(|error| invalid(error.to_string()));
        // The virtual IMEI has a leading zero and the standard Luhn digit.
        let prefix = format!("{:014}", 1 + random()? % 9_999_999_999_999);
        let checksum: u32 = prefix
            .bytes()
            .rev()
            .enumerate()
            .map(|(index, digit)| {
                let digit = u32::from(digit - b'0');
                let product = digit * (2 - (index % 2) as u32);
                product / 10 + product % 10
            })
            .sum();
        Ok(Self {
            imei: format!("{prefix}{}", (10 - checksum % 10) % 10),
        })
    }

    pub fn default_radio(&self) -> SimulatedIdentity {
        SimulatedIdentity {
            imei: self.imei.clone(),
            ..SimulatedIdentity::default()
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub simulated_radio: bool,
    pub mark_registered: bool,
    #[serde(default)]
    pub server_registration: bool,
    #[serde(default)]
    pub smartadds: Option<bool>,
    pub operator: String,
    pub signal_percent: u8,
    pub identity: SimulatedIdentity,
    pub server: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            simulated_radio: false,
            mark_registered: false,
            server_registration: true,
            smartadds: Some(true),
            operator: DEFAULT_OPERATOR.into(),
            signal_percent: DEFAULT_SIGNAL,
            identity: SimulatedIdentity::default(),
            server: super::default_colors_server_url(),
        }
    }
}

impl Settings {
    pub fn for_game(game: &GameEntry, config: &super::LauncherConfig) -> Self {
        let mut settings = game.settings.gtshell.clone().unwrap_or_else(|| Self {
            simulated_radio: config.simulated_radio_enabled && !config.telephony_enabled,
            ..Self::default()
        });
        if let Some(identity) = &game.settings.gtshell_identity {
            settings.identity.imei.clone_from(&identity.imei);
        }
        settings.smartadds = Some(settings.smartadds_enabled());
        settings
    }

    pub fn smartadds_enabled(&self) -> bool {
        self.smartadds.unwrap_or_else(|| {
            pocket_kernel::internet::validate_private_registration_origin(&self.server).is_ok()
        })
    }
}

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

const DEFAULT_TITLE: &str = "GTShell";
const MAX_VERSION_PROBE_BYTES: u64 = 32 * 1024 * 1024;
const DEVICE_VERSION_LABEL: &str = "Ver %s %s Date %S %S ";

fn native_shell_version(bytes: &[u8]) -> Option<String> {
    // Retail GTShell has no VERSIONINFO. Its Device Info release string
    // precedes the UTF-16 format used to display the build and build date.
    let label: Vec<_> = DEVICE_VERSION_LABEL
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    bytes
        .windows(label.len())
        .enumerate()
        .find_map(|(offset, window)| {
            if window != label.as_slice() {
                return None;
            }
            let mut version: Vec<u8> = bytes[..offset]
                .rchunks_exact(2)
                .skip_while(|word| *word == [0, 0])
                .take_while(|word| word[1] == 0 && (word[0] == b'.' || word[0].is_ascii_digit()))
                .map(|word| word[0])
                .take(18)
                .collect();
            version.reverse();
            let version = String::from_utf8(version).ok()?;
            let parts: Vec<_> = version.split('.').collect();
            (parts.len() == 3 && parts.iter().all(|part| part.parse::<u16>().is_ok()))
                .then_some(version)
        })
}

fn shell_version(bytes: &[u8]) -> Option<String> {
    native_shell_version(bytes)
        .or_else(|| version::prototype(bytes))
        .or_else(|| {
            let [major, minor, build, revision] = pocket_pe::file_fixed_version(bytes)?;
            match (major, minor, build, revision) {
                (0, 0, 0, 0) => None,
                (_, _, _, 0) => Some(format!("{major}.{minor}.{build:04}")),
                _ => Some(format!("{major}.{minor}.{build}.{revision}")),
            }
        })
}

fn display_title(executable: &Path) -> String {
    let version = (|| {
        let metadata = executable.symlink_metadata().ok()?;
        if !metadata.is_file() || metadata.len() > MAX_VERSION_PROBE_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        fs::File::open(executable)
            .ok()?
            .take(MAX_VERSION_PROBE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() as u64 <= MAX_VERSION_PROBE_BYTES)
            .then(|| shell_version(&bytes))
            .flatten()
    })();
    version.map_or_else(
        || DEFAULT_TITLE.into(),
        |v| format!("{DEFAULT_TITLE} - {v}"),
    )
}

pub(crate) fn keep_display_title(previous: &GameEntry, root: &Path) -> bool {
    if previous.display_name == DEFAULT_TITLE {
        return false;
    }
    let executable = previous.executable_path(root);
    !previous.display_name.starts_with("GTShell - ")
        || !pocket_cab::plain_path_below(root, &executable, false)
        || previous.display_name != display_title(&executable)
}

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
        let name = entry.name()?.replace('\\', "/");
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
        display_name: display_title(&shell),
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
        package_screen: None,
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

    fn profile(source: &Path, shell_machine: u16, mfc: bool, version: Option<&str>) {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("shell.exe");
        let dll = directory.path().join("mfc.dll");
        crate::tests::write_stub_pe(&executable, shell_machine, 2);
        crate::tests::write_stub_pe(&dll, crate::IMAGE_FILE_MACHINE_ARM, 0x2002);
        let mut shell = fs::read(executable).unwrap();
        if let Some(version) = version {
            shell.extend(
                version
                    .encode_utf16()
                    .chain([0, 0])
                    .chain(DEVICE_VERSION_LABEL.encode_utf16())
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes),
            );
        }
        let mut zip = zip::ZipWriter::new(fs::File::create(source).unwrap());
        for (name, bytes) in [
            ("Profile/flash disk2/gtSHELL.exe", shell),
            ("Profile/Flash Disk/MyTones/mail.wav", b"tone".to_vec()),
            ("Profile/Windows/coredll.dll", fs::read(&dll).unwrap()),
            ("Profile/SD Card/autorun.exe", b"card".to_vec()),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&bytes).unwrap();
        }
        if mfc {
            zip.start_file(
                "Profile/FLASH DISK2/MFCCE400.dll",
                zip::write::SimpleFileOptions::default(),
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
        profile(
            &source,
            crate::IMAGE_FILE_MACHINE_ARM,
            true,
            Some("1.2.0012"),
        );
        let root = workspace.path().join("library");
        let mut library = Library::open(&root).unwrap();

        let pending = library.prepare_import(&source).unwrap();
        assert!(pending.ce_profile_choices().is_empty());
        assert!(pending.platform_choices().is_empty());
        assert!(pending.executable_choices().is_empty());
        let installed = library.apply_prepared_import(pending, false).unwrap();
        let app = &installed[0];
        assert!(app.is_gizmondo_shell());
        assert_eq!(app.display_name, "GTShell - 1.2.0012");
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

        profile(
            &source,
            crate::IMAGE_FILE_MACHINE_ARM,
            true,
            Some("1.3.0015"),
        );
        let pending = library.prepare_import(&source).unwrap();
        assert_eq!(pending.updates()[0].id, app.id);
        assert!(library.apply_prepared_import(pending, false).is_err());
        let pending = library.prepare_import(&source).unwrap();
        let updated = library.apply_prepared_import(pending, true).unwrap();
        assert_eq!(updated[0].display_name, "GTShell - 1.3.0015");
        assert_eq!(
            updated[0].settings.gtshell_identity,
            app.settings.gtshell_identity
        );
        library.rename_game(&app.id, "My Gizmondo").unwrap();
        let pending = library.prepare_import(&source).unwrap();
        let updated = library.apply_prepared_import(pending, true).unwrap();
        assert_eq!(updated[0].display_name, "My Gizmondo");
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
    fn remove_imported_profile_from_apps_and_persist_removal() {
        let workspace = tempfile::tempdir().unwrap();
        let source = workspace.path().join("console.zip");
        profile(
            &source,
            crate::IMAGE_FILE_MACHINE_ARM,
            true,
            Some("1.3.0021"),
        );
        let root = workspace.path().join("library");
        let mut library = Library::open(&root).unwrap();
        let pending = library.prepare_import(&source).unwrap();
        let game = library
            .apply_prepared_import(pending, false)
            .unwrap()
            .remove(0);
        assert_eq!(game.storage_category(), "apps");
        assert!(game.save_dir(&root).is_dir());
        library.remove(&game.id).unwrap();
        assert!(library.get(&game.id).is_none());
        assert!(!root.join(game.relative_dir()).exists());
        let reopened = Library::open(&root).unwrap();
        assert!(reopened.get(&game.id).is_none());
    }

    #[test]
    fn host_radio_is_the_default_and_older_profiles_load_identity_defaults() {
        let workspace = tempfile::tempdir().unwrap();
        let source = workspace.path().join("console.zip");
        profile(&source, crate::IMAGE_FILE_MACHINE_ARM, true, None);
        let mut library = Library::open(workspace.path().join("library")).unwrap();
        let pending = library.prepare_import(&source).unwrap();
        let games = library.apply_prepared_import(pending, false).unwrap();
        let mut game = games[0].clone();
        assert_eq!(game.display_name, "GTShell");
        let config = crate::LauncherConfig {
            telephony_enabled: true,
            simulated_radio_enabled: true,
            ..Default::default()
        };
        let defaults = Settings::for_game(&game, &config);
        assert!(!defaults.simulated_radio);
        assert!(defaults.server_registration && defaults.smartadds_enabled());

        game.settings.gtshell =
            Some(serde_json::from_str(r#"{"simulated_radio":true,"operator":"Test"}"#).unwrap());
        let saved = Settings::for_game(&game, &config);
        assert!(saved.simulated_radio);
        assert!(!saved.server_registration);
        assert!(saved.smartadds_enabled());
        assert_eq!(
            saved.identity,
            game.settings
                .gtshell_identity
                .as_ref()
                .unwrap()
                .default_radio()
        );
        let serialized = serde_json::to_string(&saved).unwrap();
        assert_eq!(
            serde_json::from_str::<Settings>(&serialized).unwrap(),
            saved
        );
        game.settings.gtshell.as_mut().unwrap().smartadds = Some(false);
        assert!(!Settings::for_game(&game, &config).smartadds_enabled());
    }

    #[test]
    fn profile_identities_are_distinct_and_migrate_once() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("library");
        let mut library = Library::open(&root).unwrap();
        for name in ["first.zip", "second.zip"] {
            let source = workspace.path().join(name);
            profile(&source, crate::IMAGE_FILE_MACHINE_ARM, true, None);
            let pending = library.prepare_import(&source).unwrap();
            library.apply_prepared_import(pending, false).unwrap();
        }
        let old = &mut library.library.games[0];
        let id = old.id.clone();
        old.settings.gtshell_identity = None;
        library.save().unwrap();
        let library = Library::open(&root).unwrap();
        let first = library
            .get(&id)
            .unwrap()
            .settings
            .gtshell_identity
            .as_ref()
            .unwrap();
        let second = library
            .games()
            .iter()
            .find(|game| game.id != id)
            .unwrap()
            .settings
            .gtshell_identity
            .as_ref()
            .unwrap();
        assert_ne!(first.imei, second.imei);
        assert_eq!(first.imei.len(), 15);
        let reopened = Library::open(&root).unwrap();
        assert_eq!(
            reopened
                .get(&id)
                .unwrap()
                .settings
                .gtshell_identity
                .as_ref(),
            Some(first)
        );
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
            profile(&source, machine, mfc, None);
            assert!(
                matches!(library.prepare_import(&source), Err(e) if e.to_string().contains(error))
            );
        }
        assert!(library.games().is_empty());
    }
}
