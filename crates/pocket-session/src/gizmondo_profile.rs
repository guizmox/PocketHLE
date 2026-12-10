//! Shared Gizmondo shell device mounts for desktop and Android.
use anyhow::{ensure, Context, Result};
use pocket_core::Emulator;
use pocket_library::{gizmondo_profile, GameEntry};
use std::path::{Path, PathBuf};

pub fn registry_path(game: &GameEntry, library_root: &Path, is_gizmondo: bool) -> PathBuf {
    if game.is_gizmondo_shell() {
        return game.save_dir(library_root).join("registry.json");
    }
    library_root.join(if is_gizmondo {
        "registry-gizmondo.json"
    } else {
        "registry-pocketpc.json"
    })
}

/// Provide the DAL selected by the stock Gizmondo registry. A saved
/// device-specific selection takes precedence over the built-in provider.
pub fn configure_telephony(
    registry: &mut pocket_core::kernel::registry::Registry,
    host_allowed: bool,
) {
    use pocket_core::kernel::registry::RegistryValue;
    let key = r"HKLM\Software\uPhone";
    if registry.value(key, "DeviceDll").is_none() {
        registry.set_volatile_value(key, "DeviceDll", RegistryValue::Sz("dalgzmdo.dll".into()));
    }
    let unavailable = || {
        let host = pocket_core::kernel::device_status::host_status();
        // Preserve the firmware's missing-SIM and PIN/PUK paths when the
        // SIM state is known even if the host withheld network telemetry.
        host.airplane == Some(true) || (host.cellular == u8::MAX && !matches!(host.sim, 1..=3))
    };
    if !host_allowed || unavailable() {
        // With the host radio disconnected, expose CE's normal flight-mode
        // startup state for this session without changing saved preferences.
        registry.set_volatile_value(
            r"HKLM\Software\uPhone\Config",
            "FlightMode",
            RegistryValue::Dword(1),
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
    process.state.cedb.path = Some(saves.join("cedb-contacts.json"));
    let module_path = game
        .gizmondo_guest_exe_path(library_root)
        .context("Missing Gizmondo executable name")?;
    emu.set_module_path(module_path);
    emu.set_default_dir(gizmondo_profile::FLASH2.guest);
    Ok(())
}
