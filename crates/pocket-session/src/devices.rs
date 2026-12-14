//! Shared device and registry setup for native sessions.
use crate::{ce, gizmondo_profile};
use pocket_core::{
    ce_image::WindowsCeImage,
    kernel::{colors, device_identity::DeviceIdentity, device_status::RadioMode, KernelState},
};
use pocket_library::{GameEntry, LauncherConfig};
use std::path::Path;

pub enum SetupError {
    Gps(String),
    Registry(String),
    Identity(String),
    Colors(String),
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gps(error) => write!(f, "Invalid fixed GPS coordinates: {error}"),
            Self::Registry(error) => write!(f, "Cannot initialize device registry: {error}"),
            Self::Identity(error) => write!(f, "Invalid device identity: {error}"),
            Self::Colors(error) => f.write_str(error),
        }
    }
}

pub struct Devices<'a> {
    game: &'a GameEntry,
    root: &'a Path,
    config: &'a LauncherConfig,
    gizmondo: bool,
    colors: bool,
    pub radio: RadioMode,
}

impl<'a> Devices<'a> {
    pub fn new(
        game: &'a GameEntry,
        root: &'a Path,
        config: &'a LauncherConfig,
        gizmondo: bool,
    ) -> Self {
        Self {
            game,
            root,
            config,
            gizmondo,
            colors: pocket_library::is_colors_game(game, root),
            radio: gizmondo_profile::radio_mode(config, game, gizmondo),
        }
    }

    pub fn uses_fixed_gps(&self) -> bool {
        self.colors && self.config.gps_fixed_enabled
    }

    pub fn random_gps_config(&self) -> Option<LauncherConfig> {
        (self.uses_fixed_gps() && self.config.gps_fixed_random).then(|| self.config.clone())
    }

    pub fn apply(
        &self,
        state: &mut KernelState,
        ce_image: Option<&WindowsCeImage>,
        primary: bool,
    ) -> Result<(), SetupError> {
        state.pocketpc_version = if self.gizmondo || self.game.is_windows_ce() {
            None
        } else {
            self.game
                .settings
                .pocketpc_version
                .map(|version| version.version())
        };
        let config = self.config;
        if self.colors {
            state
                .vfs
                .set_colors_language(pocket_library::colors_launch_language(
                    self.game,
                    self.root,
                    &config.colors_language,
                ));
        }
        state
            .vfs
            .bluetooth
            .service
            .set_allowed(config.bluetooth_enabled);
        state
            .vfs
            .camera_service()
            .set_allowed(config.camera_enabled);
        let gps = state.vfs.gps_service();
        gps.set_allowed(config.gps_enabled);
        state.vfs.set_radio_mode(self.radio.clone());
        if self.uses_fixed_gps() {
            let gps = state.vfs.gps_service();
            gps.set_fixed_position(config.simulated_gps_position())
                .map_err(|error| SetupError::Gps(error.to_string()))?;
            gps.set_allowed(true);
            log::info!("GPS1 fixed simulation activated");
        }

        if let Some(image) = ce_image {
            ce::configure(image, state, self.game, self.root)
                .map_err(|error| SetupError::Registry(error.to_string()))?;
        } else {
            let path = gizmondo_profile::registry_path(self.game, self.root, self.gizmondo);
            state
                .registry
                .configure_persistence(&path)
                .map_err(|error| SetupError::Registry(error.to_string()))?;
        }
        if self.gizmondo {
            gizmondo_profile::configure_telephony(&mut state.registry, &self.radio);
            if self.game.is_gizmondo_shell() {
                if let Err(error) = gizmondo_profile::configure_rom_settings(state) {
                    log::warn!("Could not load the GTShell ROM settings: {error:#}");
                }
                gizmondo_profile::configure_shell_folders(state)
                    .map_err(|error| SetupError::Registry(error.to_string()))?;
                if primary {
                    gizmondo_profile::configure_registration(state, self.game)
                        .map_err(|error| SetupError::Identity(error.to_string()))?;
                }
            }
            if primary {
                state
                    .registry
                    .reset_gizmondo_backlight()
                    .map_err(|error| SetupError::Registry(error.to_string()))?;
                state.sync_backlight();
            }
        }
        let (preset, platform) = config.device_identity_hex(self.gizmondo);
        DeviceIdentity::configure(&mut state.registry, preset, platform)
            .map_err(|error| SetupError::Identity(error.to_string()))?;
        if self.gizmondo {
            state.internet.set_gprs_enabled(config.gprs_enabled);
            if self.game.is_gizmondo_shell() {
                // GTShell uses its stock GPRS phone-book entry for web services
                // and SmartAdds. Provision it independently of the current
                // modem state. WinINet carries both over the host provider.
                state.internet.attached_ras_profile = Some("GPRS".into());
            }
            let server = if self.colors {
                &config.colors_server_url
            } else {
                ""
            };
            colors::configure(state, server, &config.colors_terminal_id)
                .map_err(SetupError::Colors)?;
        }
        Ok(())
    }
}
