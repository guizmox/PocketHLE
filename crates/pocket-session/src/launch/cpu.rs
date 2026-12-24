use super::{Failure, Frontend, LaunchError, NativeLaunch};
use pocket_core::Emulator;
use pocket_library::CpuBackendPref;

#[cfg(feature = "unicorn")]
fn unicorn(machine: u16, vfp: bool) -> anyhow::Result<Emulator> {
    use pocket_core::{
        cpu::Arch,
        pe::machine::{MIPS_R3000, MIPS_R4000},
    };
    match machine {
        MIPS_R3000 | MIPS_R4000 => Emulator::with_unicorn_cpu_for_arch(Arch::Mips),
        _ => Emulator::with_unicorn_vfp_mode(Arch::Arm, vfp),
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
            unicorn(machine, self.config.experimental_vfp)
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
