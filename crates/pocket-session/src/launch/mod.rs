//! Shared configuration for native desktop and Android processes.
//! The process driver owns resource lifetimes. Frontends provide host services and presentation.
pub mod child;
mod cpu;
mod display;
mod error;
mod execution;
mod guest;
mod managed;
pub mod process;
mod registry;
mod startup;
pub use execution::{release_process, EntryPoint, RunReport};
pub use guest::GuestProgram;
pub use managed::managed_outcome;
pub use startup::ProcessStartup;
#[cfg(test)]
mod tests;

use crate::devices::{Devices, SetupError};
use crate::input::AccelerometerKeys;
pub use error::{Failure, Frontend, LaunchError};
use pocket_core::winceapi::gles::timing::Profile as GpuTiming;
use pocket_core::{
    ce_image::WindowsCeImage,
    kernel::{
        memory_division::MemoryDivision, processor_info::PocketPcProcessor, ProcessHandleContext,
    },
    pe::LoadedImage,
    Emulator,
};
use pocket_library::{GameEntry, LauncherConfig};
use std::path::Path;

use pocket_library::gpu_profile::{GpuCompatibilityProfile, PocketPcProfile};

/// Borrow the launcher's pinned configuration and the already decoded PE metadata.
pub struct NativeLaunch<'a> {
    game: &'a GameEntry,
    root: &'a Path,
    config: &'a LauncherConfig,
    image: Option<&'a LoadedImage>,
    gizmondo: bool,
    processor: PocketPcProcessor,
    pub(crate) profile: PocketPcProfile,
}

impl<'a> NativeLaunch<'a> {
    pub fn new(
        game: &'a GameEntry,
        root: &'a Path,
        config: &'a LauncherConfig,
        image: Option<&'a LoadedImage>,
    ) -> Self {
        let gizmondo = pocket_library::is_gizmondo_game(game, root);
        let profile = if gizmondo || game.is_windows_ce() {
            PocketPcProfile::Unicorn
        } else if let Some(pe) = image {
            if pe.is_native_arm() {
                game.settings.pocketpc_profile
            } else {
                PocketPcProfile::Unicorn
            }
        } else {
            game.effective_pocketpc_profile(root)
        };
        let processor = match profile {
            PocketPcProfile::Unicorn if gizmondo && config.gizmondo_real_speed => {
                PocketPcProcessor::S3c2440
            }
            PocketPcProfile::Unicorn => PocketPcProcessor::GenericArm,
            PocketPcProfile::Sa1110 => PocketPcProcessor::Sa1110,
            PocketPcProfile::S3c2440 => PocketPcProcessor::S3c2440,
            PocketPcProfile::Pxa255 => PocketPcProcessor::Pxa255,
            PocketPcProfile::Pxa270At520 | PocketPcProfile::XdaFlame => {
                PocketPcProcessor::Pxa270At520
            }
            PocketPcProfile::Pxa270At624 | PocketPcProfile::Axim => PocketPcProcessor::Pxa270,
        };
        Self {
            game,
            root,
            config,
            image,
            gizmondo,
            processor,
            profile,
        }
    }

    pub(crate) fn driver(&self) -> Option<GpuCompatibilityProfile> {
        self.profile
            .driver(self.game.settings.gpu_compatibility_profile)
    }

    pub(crate) fn gpu_timing(&self) -> Option<GpuTiming> {
        if self.gizmondo {
            return self
                .config
                .gizmondo_real_speed
                .then_some(GpuTiming::GoForce4500);
        }
        match self.profile {
            PocketPcProfile::Axim => Some(GpuTiming::Intel2700G),
            PocketPcProfile::XdaFlame => Some(GpuTiming::GoForce5500),
            _ => None,
        }
    }

    pub fn is_gizmondo(&self) -> bool {
        self.gizmondo
    }

    fn zones(&self) -> bool {
        self.game.settings.controls_mode() == pocket_library::stylus_grid::ControlsMode::Zones
    }

    /// Key translation is also used by managed applications before CPU selection.
    pub fn configure_input(&self, keypad: &mut bool, keys: &mut AccelerometerKeys) {
        if self.game.is_windows_ce() {
            return;
        }
        let settings = &self.game.settings;
        *keypad = settings.pocketpc_phone_softkeys && !self.gizmondo;
        keys.configure(
            settings.accelerometer_arrows,
            (settings.rotation.degrees() / 90) as u8,
        );
        if !self.gizmondo
            && settings.accelerometer_output == pocket_library::AccelerometerOutput::Stick
        {
            keys.set_aim(self.config.stylus_stick.clone(), (240, 320), self.zones());
        }
    }

    /// Prepare any CE image before loading the executable into its address space.
    pub fn load_image(
        &self,
        emu: &mut Emulator,
        path: &Path,
        cached: &mut Option<crate::ce::Environment>,
    ) -> Result<Option<std::sync::Arc<WindowsCeImage>>, LaunchError> {
        // Static imports must see the same GPU as later LoadLibrary calls.
        if !self.profile.has_3d() {
            emu.disable_guest_3d();
        } else if !self.profile.allows_driver_choice() {
            emu.disable_guest_gles2();
        }
        let image = crate::ce::prepare(emu, self.game, self.root, cached).map_err(|error| {
            LaunchError::new(
                Failure::CeImage,
                format!("Cannot initialize Windows CE image: {error:#}"),
            )
        })?;
        crate::ce::load_executable(emu, self.game, self.root, path).map_err(|error| {
            LaunchError::new(Failure::Image, format!("load_pe failed: {error:#}"))
        })?;
        Ok(image)
    }

    /// Must follow PE loading. Windows CE images supply their own input and runtime files.
    pub fn configure_platform(
        &self,
        emu: &mut Emulator,
        notice: impl FnMut(String) + Send + 'static,
    ) {
        emu.set_pocket_pc_input(!self.gizmondo);
        if self.gizmondo {
            emu.set_gizmondo_platform_identity();
        }
        emu.set_gizmondo_audio_compatibility(self.gizmondo);
        let pocket_pc = !self.gizmondo && !self.game.is_windows_ce();
        if let Some(process) = emu.process_mut() {
            process.state.accelerometer_to_arrows =
                !self.game.is_windows_ce() && self.game.settings.accelerometer_arrows.enabled();
            if pocket_pc {
                process.state.virtual_tilt_axes =
                    self.game.settings.effective_tilt_axes(self.config);
            }
            process.state.touch_steering.enabled = pocket_pc && self.zones();
        }
        if pocket_pc {
            emu.configure_pocketpc_dependencies(self.root, notice);
        }
    }

    fn memory(&self, inherited: Option<MemoryDivision>) -> Option<MemoryDivision> {
        inherited.or_else(|| self.gizmondo.then(MemoryDivision::gizmondo_sdk_default))
    }

    /// Attach shared handles before assigning RAM or mounting private storage.
    pub fn configure_resources(
        &self,
        emu: &mut Emulator,
        handles: Option<ProcessHandleContext>,
        inherited: Option<MemoryDivision>,
        card: &Path,
    ) -> Result<(), LaunchError> {
        if let Some(context) = handles {
            context.table.defer_process_exit();
            let process = emu.process_mut().ok_or_else(|| {
                LaunchError::new(
                    Failure::Handles,
                    "Cannot inherit process resources: no loaded process",
                )
            })?;
            process
                .state
                .attach_handle_context(context)
                .map_err(|error| {
                    LaunchError::new(
                        Failure::Handles,
                        format!("Cannot inherit process resources: {error}"),
                    )
                })?;
        }
        let ram = self.memory(inherited);
        if !emu.set_memory_division(ram) {
            return Err(LaunchError::new(
                Failure::Memory,
                "Insufficient device RAM to load process",
            ));
        }
        if !self.gizmondo && !self.game.is_windows_ce() {
            emu.configure_pocketpc_storage(self.root).map_err(|error| {
                LaunchError::new(
                    Failure::Storage,
                    format!("Cannot initialize PocketPC storage: {error:#}"),
                )
            })?;
        }
        if self.game.is_gizmondo_shell() {
            crate::gizmondo_profile::configure(emu, self.game, self.root, card).map_err(
                |error| {
                    LaunchError::new(
                        Failure::Profile,
                        format!("Cannot mount Gizmondo profile: {error:#}"),
                    )
                },
            )?;
        }
        if !self.gizmondo {
            emu.set_pocketpc_processor(self.processor)
                .map_err(|error| LaunchError::new(Failure::PocketPcIdentity, error.to_string()))?;
        }
        Ok(())
    }

    pub fn devices(&self) -> Devices<'a> {
        Devices::new(self.game, self.root, self.config, self.gizmondo)
    }

    pub fn configure_devices(
        &self,
        emu: &mut Emulator,
        devices: &Devices<'_>,
        image: Option<&WindowsCeImage>,
        primary: bool,
    ) -> Result<(), LaunchError> {
        if let Some(process) = emu.process_mut() {
            devices
                .apply(&mut process.state, image, primary)
                .map_err(|error| {
                    let kind = match &error {
                        SetupError::Gps(_) => Failure::Gps,
                        SetupError::Registry(_) => Failure::Registry,
                        SetupError::Identity(_) => Failure::Identity,
                        SetupError::Colors(_) => Failure::Colors,
                    };
                    LaunchError::new(kind, error.to_string())
                })?;
        }
        if !self.gizmondo {
            self.configure_identity(emu).map_err(|error| {
                LaunchError::new(
                    Failure::PocketPcIdentity,
                    format!("Invalid PocketPC identity: {error}"),
                )
            })?;
        }
        Ok(())
    }

    fn configure_identity(&self, emu: &mut Emulator) -> anyhow::Result<()> {
        let settings = &self.game.settings;
        emu.set_pocketpc_identity(
            &settings.pocketpc_owner_name,
            &settings.pocketpc_device_name,
            &settings.pocketpc_device_id,
        )?;
        emu.set_pocketpc_preset_hex(&settings.pocketpc_preset_id)?;
        emu.set_pocketpc_random_seed(&settings.pocketpc_random_seed)?;
        emu.set_pocketpc_oem_identity(
            &settings.pocketpc_oem_info,
            &settings.pocketpc_platform_type,
        )
    }
}
