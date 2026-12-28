use super::{Failure, Frontend, LaunchError, NativeLaunch};
use pocket_core::Emulator;
use pocket_library::CpuBackendPref;

#[cfg(feature = "unicorn")]
fn arm_profile(launch: &NativeLaunch<'_>) -> pocket_core::cpu::unicorn::ArmProfile {
    use super::PocketPcProcessor;
    use pocket_core::cpu::unicorn::ArmProfile;
    match launch.processor {
        PocketPcProcessor::GenericArm => ArmProfile::PocketHleCpu,
        PocketPcProcessor::Sa1110 => ArmProfile::Sa1110,
        PocketPcProcessor::S3c2440 if launch.gizmondo => ArmProfile::Gizmondo,
        PocketPcProcessor::S3c2440 => ArmProfile::S3c2440,
        PocketPcProcessor::Pxa255 => ArmProfile::Pxa255,
        PocketPcProcessor::Pxa270At520 => ArmProfile::Pxa270At520,
        PocketPcProcessor::Pxa270 => ArmProfile::Pxa270,
    }
}

#[cfg(feature = "unicorn")]
fn unicorn(
    machine: u16,
    profile: pocket_core::cpu::unicorn::ArmProfile,
    vfp: bool,
) -> anyhow::Result<Emulator> {
    use pocket_core::{
        cpu::Arch,
        pe::machine::{MIPS_R3000, MIPS_R4000},
    };
    match machine {
        MIPS_R3000 | MIPS_R4000 => Emulator::with_unicorn_cpu_for_arch(Arch::Mips),
        _ => Emulator::with_arm_profile(profile, vfp),
    }
}

impl NativeLaunch<'_> {
    /// A workspace build can enable Unicorn on a sibling crate. Honor the
    /// calling frontend's own feature selection even when Cargo unifies features.
    pub fn start_cpu(
        &self,
        frontend: Frontend,
        enabled: bool,
        lines: &mut Vec<String>,
    ) -> Result<(Emulator, CpuBackendPref), LaunchError> {
        let requested = self.game.settings.cpu_backend;
        let unavailable = || anyhow::anyhow!("binary was not compiled with the `unicorn` feature");
        #[cfg(feature = "unicorn")]
        let cpu = if enabled {
            let machine = self
                .image
                .map_or(pocket_core::pe::machine::ARM, |pe| pe.machine);
            unicorn(machine, arm_profile(self), self.config.experimental_vfp)
        } else {
            Err(unavailable())
        };
        #[cfg(not(feature = "unicorn"))]
        let cpu = {
            let _ = enabled;
            Err::<Emulator, _>(unavailable())
        };
        match cpu {
            Ok(emu) => {
                if requested == CpuBackendPref::Stub {
                    lines.push("Saved CPU backend was Stub (trace-only); promoting to Unicorn so the game can actually execute.".into());
                }
                Ok((emu, CpuBackendPref::Unicorn))
            }
            Err(error) if frontend == Frontend::Desktop => {
                if requested == CpuBackendPref::Unicorn {
                    lines.push(format!(
                        "Unicorn unavailable, falling back to stub: {error}"
                    ));
                }
                Ok((Emulator::with_stub_cpu(), CpuBackendPref::Stub))
            }
            Err(error) => {
                if requested == CpuBackendPref::Stub {
                    lines.clear();
                }
                Err(LaunchError::new(
                    Failure::Cpu,
                    format!("Unicorn unavailable: {error}"),
                ))
            }
        }
    }

    pub fn configure_execution(&self, emu: &mut Emulator) -> Option<u32> {
        let settings = &self.game.settings;
        let fps = settings.effective_frame_rate_limit(self.config);
        emu.set_frame_rate_limit(fps);
        emu.max_slices = settings.max_slices;
        emu.instruction_budget_per_slice = settings.instructions_per_slice;
        fps
    }
}

#[cfg(all(test, feature = "unicorn"))]
mod tests {
    use super::*;
    use crate::launch::tests::game;
    use pocket_core::cpu::unicorn::ArmProfile;
    use pocket_library::{gpu_profile::PocketPcProfile, GamePlatform, LauncherConfig};
    use std::path::Path;

    #[test]
    fn launcher_profiles_select_the_matching_arm_engine() {
        let mut game = game(GamePlatform::PocketPc);
        let mut config = LauncherConfig::default();
        assert_eq!(game.settings.pocketpc_profile, PocketPcProfile::Unicorn);
        for (profile, expected) in [
            (PocketPcProfile::Unicorn, ArmProfile::PocketHleCpu),
            (PocketPcProfile::Sa1110, ArmProfile::Sa1110),
            (PocketPcProfile::S3c2440, ArmProfile::S3c2440),
            (PocketPcProfile::Pxa255, ArmProfile::Pxa255),
            (PocketPcProfile::Pxa270At624, ArmProfile::Pxa270),
            (PocketPcProfile::Axim, ArmProfile::Pxa270),
            (PocketPcProfile::Pxa270At520, ArmProfile::Pxa270At520),
            (PocketPcProfile::XdaFlame, ArmProfile::Pxa270At520),
        ] {
            game.settings.pocketpc_profile = profile;
            for vfp in [false, true] {
                config.experimental_vfp = vfp;
                let launch = NativeLaunch::new(&game, Path::new("."), &config, None);
                assert_eq!(arm_profile(&launch), expected);
                launch
                    .start_cpu(Frontend::Android, true, &mut Vec::new())
                    .unwrap();
            }
        }
    }

    #[test]
    fn platform_speed_settings_are_independent_and_survive_config_reload() {
        let mut config = LauncherConfig::default();
        assert!(!config.gizmondo_real_speed);
        for enabled in [false, true] {
            config.gizmondo_real_speed = enabled;
            let saved = serde_json::to_string(&config).unwrap();
            let reloaded = serde_json::from_str(&saved).unwrap();
            let profile = |platform| {
                let mut game = game(platform);
                game.settings.pocketpc_profile = PocketPcProfile::Axim;
                arm_profile(&NativeLaunch::new(&game, Path::new("."), &reloaded, None))
            };
            let expected = if enabled {
                ArmProfile::Gizmondo
            } else {
                ArmProfile::PocketHleCpu
            };
            assert_eq!(profile(GamePlatform::Gizmondo), expected);
            assert_eq!(profile(GamePlatform::GizmondoShell), expected);
            assert_eq!(profile(GamePlatform::PocketPc), ArmProfile::Pxa270);
            assert_eq!(profile(GamePlatform::WindowsCe), ArmProfile::PocketHleCpu);
        }
    }
}
