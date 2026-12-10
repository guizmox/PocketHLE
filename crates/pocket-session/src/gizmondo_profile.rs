//! Shared Gizmondo shell device mounts for desktop and Android.
use anyhow::{ensure, Context, Result};
mod registration;
pub mod user_data;
use pocket_core::{kernel::device_status::RadioMode, Emulator};
use pocket_library::{gizmondo_profile, GameEntry, LauncherConfig, Library};
use std::path::{Path, PathBuf};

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
                identity = Default::default();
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
        RadioMode::Host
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
    // Merge into the library entry so transient launch overrides stay local.
    let mut settings = library
        .get(id)
        .filter(|entry| entry.is_gizmondo_shell())
        .context("Unknown GTShell profile")?
        .settings
        .clone();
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
        RadioMode::Host => {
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

/// Foreground card launches may resolve to the original card or its private overlay.
pub fn card_contains(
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
                Some(lower.to_path_buf())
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
    if options.is_some_and(|options| options.mark_registered) {
        if let Err(error) = registration::mark_registered(&mut process.state.vfs) {
            log::warn!("Could not mark the GTShell profile registered: {error:#}");
        }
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
