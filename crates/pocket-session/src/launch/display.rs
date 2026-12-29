use super::NativeLaunch;
use pocket_core::{Emulator, GlesDriver};
use pocket_library::gpu_profile::GpuCompatibilityProfile;

/// A Gizmondo card uses the console driver regardless of saved Pocket PC overrides.
#[derive(Debug, PartialEq, Eq)]
enum Graphics {
    Gizmondo,
    PocketPc {
        profile: GpuCompatibilityProfile,
        programmable: bool,
    },
}

impl Graphics {
    fn resolve(
        gizmondo: bool,
        profile: GpuCompatibilityProfile,
        imports_gles2: impl FnOnce() -> bool,
    ) -> Self {
        if gizmondo {
            Self::Gizmondo
        } else {
            Self::PocketPc {
                profile,
                programmable: profile.programmable_gles() || imports_gles2(),
            }
        }
    }
}

impl NativeLaunch<'_> {
    /// Historical throughput is measured in guest pixels. Keep the saved
    /// supersampling policy for machines without an active ARM speed profile.
    pub(crate) fn internal_resolution(&self) -> u8 {
        use pocket_core::pe::machine::{MIPS_R3000, MIPS_R4000};
        if self.device.is_none()
            || self
                .image
                .is_some_and(|pe| matches!(pe.machine, MIPS_R3000 | MIPS_R4000))
        {
            self.config.gles_internal_resolution
        } else {
            1
        }
    }

    /// GLES2 entry points can coexist with a GLES1 client. Keep the renderer
    /// selection independent of the programmable pipeline.
    pub fn configure_graphics(&self, emu: &mut Emulator, capture_gles2: bool) {
        let graphics = Graphics::resolve(self.gizmondo, self.driver().unwrap_or_default(), || {
            self.profile.allows_driver_choice()
                && self
                    .image
                    .is_some_and(pocket_library::uses_programmable_gles)
        });
        let (programmable, driver) = match graphics {
            Graphics::Gizmondo => (false, GlesDriver::Gizmondo),
            Graphics::PocketPc {
                profile,
                programmable,
            } => {
                let driver = if profile == GpuCompatibilityProfile::Intel2700g {
                    GlesDriver::Intel2700G
                } else if profile.nvidia_combiners() {
                    GlesDriver::GoForce5500
                } else if !programmable && self.driver() == Some(GpuCompatibilityProfile::Generic) {
                    emu.generic_gles_driver()
                } else {
                    GlesDriver::Generic
                };
                (programmable, driver)
            }
        };
        emu.set_gpu_renderer(self.config.gpu_renderer);
        emu.set_programmable_gles(programmable);
        if programmable && capture_gles2 {
            pocket_core::winceapi::gles2::capture_textures_on_start();
        }
        emu.set_gles_driver(driver);
        emu.set_gles_internal_resolution(self.internal_resolution());
    }

    /// GAPI can query geometry on the first guest instruction.
    pub fn configure_screen(&self, emu: &mut Emulator) -> (u32, u32) {
        let settings = &self.game.settings;
        let size = if self.gizmondo {
            settings.screen.gizmondo_size()
        } else {
            settings.screen.resolve_image(self.image)
        };
        emu.set_screen_size(size.0, size.1);
        if !self.gizmondo && self.profile.has_3d() {
            emu.set_egl_surface_format(settings.egl_surface_format);
        }
        emu.set_pocketpc_gapi_columns(if self.gizmondo {
            size == (320, 240)
                && self
                    .image
                    .is_some_and(pocket_library::analysis::uses_rotated_gizmondo_lcd)
        } else {
            settings.pocketpc_gapi_columns
        });
        if self.config.show_ips {
            if let Some(process) = emu.process_mut() {
                process.state.framebuffer.enable_ips();
            }
        }
        size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_does_not_probe_pocket_pc_gles_imports() {
        for profile in GpuCompatibilityProfile::ALL {
            assert_eq!(
                Graphics::resolve(true, profile, || panic!("unexpected GLES2 probe")),
                Graphics::Gizmondo
            );
        }
    }

    #[test]
    fn gles2_imports_do_not_replace_the_gles1_profile() {
        for profile in GpuCompatibilityProfile::ALL {
            for imports in [false, true] {
                assert_eq!(
                    Graphics::resolve(false, profile, || imports),
                    Graphics::PocketPc {
                        profile,
                        programmable: imports || profile == GpuCompatibilityProfile::Adreno200
                    }
                );
            }
        }
    }
}
