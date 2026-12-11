//! Shared Gizmondo shell device mounts for desktop and Android.
use anyhow::{ensure, Context, Result};
mod registration;
pub mod user_data;
use pocket_core::{
    kernel::{device_status::RadioMode, KernelState, ProcessLaunch},
    Emulator,
};
use pocket_library::{gizmondo_profile, GameEntry, LauncherConfig, Library};
use std::path::{Path, PathBuf};

pub(crate) fn rom_data_start(game: &GameEntry, root: &Path) -> Result<Option<u32>> {
    let profile = root.join(game.relative_dir());
    let extracted = game.extracted_dir(root);
    let saves = game.save_dir(root);
    let mut start = None;
    for volume in [gizmondo_profile::FLASH2, gizmondo_profile::WINDOWS] {
        for directory in [extracted.join(volume.archive), saves.join(volume.data)] {
            ensure!(
                pocket_core::cab::plain_path_below(&profile, &directory, true),
                "Invalid Gizmondo ROM directory"
            );
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error).context("Reading Gizmondo ROM directory"),
            };
            for entry in entries {
                let entry = entry?;
                let path = entry.path();
                if entry.file_type()?.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
                {
                    if let Some(address) = pocket_core::ce_image::rom_data_start_in(&path, false) {
                        start = Some(start.map_or(address, |old: u32| old.min(address)));
                    }
                }
            }
        }
    }
    Ok(start)
}

const SHELL_FOLDERS: &str = r"HKLM\System\Explorer\Shell Folders";
const PROGRAMS: &str = r"\Windows\Programs";

pub(crate) fn configure_rom_settings(state: &mut KernelState) -> Result<()> {
    use pocket_core::kernel::{ce_hive, registry::RegistryValue};

    let browser_present = ["shdocvw.dll", "mshtml.dll", "urlmon.dll"]
        .iter()
        .all(|file| {
            state
                .vfs
                .resolve_mounted_file(&format!(r"\Windows\{file}"))
                .is_some()
        });
    // Apply the original shell folders and, when installed, browser settings.
    // Saved device settings take precedence over their firmware defaults.
    let hive_path = r"\Windows\default.hv";
    if state.vfs.resolve_mounted_file(hive_path).is_some() {
        let bytes = state
            .vfs
            .read_file_bytes(hive_path, 64 * 1024 * 1024)
            .map_err(|code| anyhow::anyhow!("Reading {hive_path} (WinCE error {code})"))?;
        let hive = ce_hive::parse(&bytes).map_err(anyhow::Error::msg)?;
        for (path, name, value) in hive.values {
            let key = path.to_ascii_lowercase();
            let shell = path.eq_ignore_ascii_case(SHELL_FOLDERS);
            let browser = browser_present
                && (key.starts_with(r"hkcr\")
                    || key.starts_with(r"hkcu\software\microsoft\internet explorer")
                    || key.starts_with(r"hklm\software\microsoft\internet explorer")
                    || key.starts_with(
                        r"hkcu\software\microsoft\windows\currentversion\internet settings",
                    )
                    || key.starts_with(
                        r"hklm\software\microsoft\windows\currentversion\internet settings",
                    ));
            if (shell || browser) && state.registry.value(&path, &name).is_none() {
                state.registry.set_volatile_value(&path, &name, value);
            }
        }
    }
    if !browser_present {
        return Ok(());
    }
    for (class, dll) in [
        ("{8856F961-340A-11D0-A96B-00C04FD705A2}", "shdocvw.dll"),
        ("{25336920-03F9-11CF-8FD0-00AA00686F13}", "mshtml.dll"),
        ("{25336921-03F9-11CF-8FD0-00AA00686F13}", "mshtml.dll"),
    ] {
        let path = format!(r"HKCR\CLSID\{class}\InprocServer32");
        if state.registry.value(&path, "").is_none()
            && state.registry.value(&path, "default").is_none()
        {
            state
                .registry
                .set_volatile_value(&path, "default", RegistryValue::Sz(dll.into()));
        }
    }
    Ok(())
}

/// The Gizmondo shell uses the legacy CE Programs folder.
pub(crate) fn configure_shell_folders(state: &mut KernelState) -> Result<()> {
    use pocket_core::kernel::registry::RegistryValue;

    if let Some(RegistryValue::Sz(path)) = state.registry.value(SHELL_FOLDERS, "Programs") {
        if !path.eq_ignore_ascii_case(PROGRAMS) && !path.is_empty() {
            return Ok(());
        }
    }
    match state.vfs.create_directory(PROGRAMS) {
        Ok(()) => (),
        Err(183)
            if state
                .vfs
                .attributes(PROGRAMS)
                .is_ok_and(|flags| flags & 0x10 != 0) =>
        {
            ()
        }
        Err(error) => {
            anyhow::bail!("Cannot prepare the Gizmondo Programs folder (WinCE error {error})")
        }
    }
    if state.registry.value(SHELL_FOLDERS, "Programs").is_none() {
        state.registry.set_volatile_value(
            SHELL_FOLDERS,
            "Programs",
            RegistryValue::Sz(PROGRAMS.into()),
        );
    }
    Ok(())
}

pub(crate) fn registry_path(game: &GameEntry, library_root: &Path, is_gizmondo: bool) -> PathBuf {
    if game.is_gizmondo_shell() {
        return game.save_dir(library_root).join("registry.json");
    }
    library_root.join(if is_gizmondo {
        "registry-gizmondo.json"
    } else {
        "registry-pocketpc.json"
    })
}

pub(crate) fn configure_registration(state: &mut KernelState, game: &GameEntry) -> Result<()> {
    let identity = game
        .settings
        .gtshell_identity
        .as_ref()
        .context("Missing GTShell profile identity")?;
    let imei = identity
        .imei
        .parse()
        .context("Invalid virtual GTShell IMEI")?;
    state.internet.set_gtshell_imei(imei);
    let defaults = gizmondo_profile::Settings::default();
    let options = game.settings.gtshell.as_ref().unwrap_or(&defaults);
    state
        .internet
        .set_gtshell_registration(options.server_registration);
    if let Err(error) = registration::apply(
        &mut state.vfs,
        &identity.imei,
        options.mark_registered,
        Some(options.smartadds_enabled()),
    ) {
        log::warn!("Could not apply GTShell provisioning preferences: {error:#}");
    }
    Ok(())
}

pub(crate) fn radio_mode(
    config: &LauncherConfig,
    game: &GameEntry,
    is_gizmondo: bool,
) -> RadioMode {
    if !is_gizmondo {
        return RadioMode::Off;
    }
    if game.is_gizmondo_shell() {
        let settings = gizmondo_profile::Settings::for_game(game, config);
        if settings.simulated_radio {
            let operator = settings.operator.trim();
            let operator = if operator.is_empty() {
                gizmondo_profile::DEFAULT_OPERATOR
            } else {
                operator
            };
            let mut identity = settings.identity;
            if identity.normalize().is_err() {
                identity = game
                    .settings
                    .gtshell_identity
                    .as_ref()
                    .map(gizmondo_profile::ProfileIdentity::default_radio)
                    .unwrap_or_default();
            }
            return RadioMode::Simulated {
                data_connected: config.gprs_enabled,
                operator: operator.chars().take(32).collect::<String>().into(),
                signal_percent: settings.signal_percent.min(100),
                identity: identity.into(),
            };
        }
    }
    if config.telephony_enabled {
        RadioMode::Host {
            imei: game
                .settings
                .gtshell_identity
                .as_ref()
                .map(|identity| identity.imei.as_str().into()),
        }
    } else {
        RadioMode::Off
    }
}

pub fn save_options(
    library: &mut Library,
    id: &str,
    mut options: gizmondo_profile::Settings,
) -> Result<gizmondo_profile::Settings> {
    ensure!(
        pocket_core::kernel::internet::validate_http_origin(&options.server).is_ok(),
        "Enter an HTTP(S) server origin without a path."
    );
    validate_private_server(&options)?;
    // Merge into the library entry so transient launch overrides stay local.
    let mut settings = library
        .get(id)
        .filter(|entry| entry.is_gizmondo_shell())
        .context("Unknown GTShell profile")?
        .settings
        .clone();
    options.mark_registered = settings
        .gtshell
        .as_ref()
        .is_some_and(|saved| saved.mark_registered);
    if let Some(identity) = &settings.gtshell_identity {
        options.identity.imei.clone_from(&identity.imei);
    }
    if let Err(error) = options.identity.normalize() {
        ensure!(!options.simulated_radio, "{error}");
        options.identity = settings
            .gtshell
            .as_ref()
            .map(|saved| saved.identity.clone())
            .unwrap_or_default();
    }
    settings.gtshell = Some(options.clone());
    library.update_settings(id, settings)?;
    Ok(options)
}

fn validate_private_server(options: &gizmondo_profile::Settings) -> Result<()> {
    if options.server_registration || options.smartadds_enabled() {
        ensure!(
            pocket_core::kernel::internet::validate_private_registration_origin(&options.server)
                .is_ok(),
            "Private registration and SmartAdds require HTTPS or a loopback HTTP server."
        );
    }
    Ok(())
}

/// Provide the DAL selected by the stock Gizmondo registry. A saved
/// device-specific selection takes precedence over the firmware default.
pub(crate) fn configure_telephony(
    registry: &mut pocket_core::kernel::registry::Registry,
    mode: &RadioMode,
) {
    use pocket_core::kernel::registry::RegistryValue;
    let key = r"HKLM\Software\uPhone";
    if registry.value(key, "DeviceDll").is_none() {
        registry.set_volatile_value(key, "DeviceDll", RegistryValue::Sz("dalgzmdo.dll".into()));
    }
    let startup_flight_mode = match mode {
        RadioMode::Off => Some(1),
        RadioMode::Simulated { .. } => Some(0),
        RadioMode::Host { .. } => {
            let host = mode.status();
            // Preserve a known missing SIM or a PIN/PUK request, even
            // when the frontend cannot obtain network telemetry.
            (host.airplane == Some(true)
                || (host.cellular == u8::MAX && !matches!(host.sim, 1..=3)))
            .then_some(1)
        }
    };
    if let Some(value) = startup_flight_mode {
        registry.set_volatile_value(
            r"HKLM\Software\uPhone\Config",
            "FlightMode",
            RegistryValue::Dword(value),
        );
    }
}

/// Resolve the executable selected by the guest VFS. Foreground handoffs must
/// stay on the selected card, including a GTShell profile's writable layer.
pub fn child_executable_reference(
    game: &GameEntry,
    library_root: &Path,
    card_root: &Path,
    request: &ProcessLaunch,
) -> Result<PathBuf, String> {
    let child = request
        .executable
        .canonicalize()
        .map_err(|error| format!("cannot resolve executable: {error}"))?;
    if !request.concurrent && !card_contains(game, library_root, card_root, &child) {
        return Err("executable is outside the mounted SD Card".into());
    }
    Ok(game.child_executable_reference(library_root, &child))
}

fn card_contains(
    game: &GameEntry,
    library_root: &Path,
    card_root: &Path,
    executable: &Path,
) -> bool {
    let lower_contains = card_root
        .canonicalize()
        .is_ok_and(|root| executable.starts_with(root));
    lower_contains
        || (game.is_gizmondo_shell()
            && game
                .save_dir(library_root)
                .join(gizmondo_profile::CARD.data)
                .canonicalize()
                .is_ok_and(|root| executable.starts_with(root)))
}

pub fn configure(
    emu: &mut Emulator,
    game: &GameEntry,
    library_root: &Path,
    card_root: &Path,
) -> Result<()> {
    let directory = library_root.join(game.relative_dir());
    ensure!(
        pocket_core::cab::plain_path_below(library_root, &directory, true),
        "Gizmondo profile directory is outside the library"
    );
    let extracted = game.extracted_dir(library_root);
    let saves = game.save_dir(library_root);
    let registry = saves.join("registry.json");
    match registry.symlink_metadata() {
        Ok(_) => ensure!(
            pocket_core::cab::plain_path_below(&directory, &registry, false),
            "Invalid Gizmondo registry path"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("Opening Gizmondo registry"),
    }
    let mut mounts = Vec::new();
    for volume in gizmondo_profile::VOLUMES {
        let local = extracted.join(volume.archive);
        let lower = if volume.guest == gizmondo_profile::CARD.guest {
            card_root
        } else {
            &local
        };
        let upper = saves.join(volume.data);
        ensure!(
            pocket_core::cab::plain_path_below(&directory, &upper, true),
            "Invalid writable Gizmondo volume {}",
            volume.guest
        );
        let external_card = volume.guest == gizmondo_profile::CARD.guest
            && game.settings.storage_card_dir.is_some();
        let lower = match lower.symlink_metadata() {
            Ok(meta) => {
                ensure!(
                    if external_card {
                        lower.is_dir()
                    } else {
                        meta.is_dir() && pocket_core::cab::plain_path_below(&directory, lower, true)
                    },
                    "Invalid Gizmondo volume {}",
                    volume.guest
                );
                // An imported card is backed directly by the writable volume.
                (lower != &upper).then(|| lower.to_path_buf())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !external_card => None,
            Err(error) => return Err(error).context("Opening Gizmondo volume"),
        };
        mounts.push((volume.guest, lower, upper));
    }
    let process = emu
        .process_mut()
        .context("Gizmondo process is not loaded")?;
    for (guest, lower, upper) in mounts {
        let aliases: &[_] = if guest == gizmondo_profile::CARD.guest {
            &[guest, "\\Storage Card\\"]
        } else {
            &[guest]
        };
        for &alias in aliases {
            if let Some(lower) = &lower {
                process.state.vfs.mount_read_only_filesystem(alias, lower);
            }
            process.state.vfs.mount_filesystem(alias, &upper);
        }
    }
    ensure!(
        process.state.vfs.resolve_mounted_file(r"\Windows\dalgzmdo.dll").is_some(),
        "GTShell requires the original dalgzmdo.dll. Add it to the Windows volume or reimport a ZIP with Windows/dalgzmdo.dll."
    );
    let options = game.settings.gtshell.as_ref();
    if let Some(options) = options {
        validate_private_server(options)?;
    }
    let server = options.map(|options| options.server.as_str());
    let defaults = gizmondo_profile::Settings::default();
    process
        .state
        .internet
        .set_gtshell_endpoint(server.unwrap_or(&defaults.server))
        .map_err(|_| anyhow::anyhow!("GTShell server must be an HTTP(S) origin"))?;
    process.state.cedb.path = Some(saves.join(user_data::CONTACTS_FILE));
    let module_path = game
        .gizmondo_guest_exe_path(library_root)
        .context("Missing Gizmondo executable name")?;
    emu.set_module_path(module_path);
    emu.set_default_dir(gizmondo_profile::FLASH2.guest);
    Ok(())
}
