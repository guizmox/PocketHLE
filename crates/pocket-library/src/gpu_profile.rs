//! Pocket PC compatibility choices shared by import and executable selection.
use crate::ScreenPref;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuCompatibilityProfile {
    #[default]
    Generic,
    NvidiaGoforce5500,
    Intel2700g,
    #[serde(alias = "qualcomm_snapdragon")]
    Adreno200,
}
impl GpuCompatibilityProfile {
    pub const ALL: [Self; 4] = [
        Self::Generic,
        Self::NvidiaGoforce5500,
        Self::Intel2700g,
        Self::Adreno200,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Generic => "Generic OpenGL ES (1.1, Common)",
            Self::NvidiaGoforce5500 => "NVIDIA GoForce 5500 (OpenGL ES 1.1, Common)",
            Self::Intel2700g => "Intel 2700G (OpenGL ES 1.0, Common-Lite)",
            Self::Adreno200 => "Generic OpenGL ES (2.0, Common)",
        }
    }
    pub fn nvidia_combiners(self) -> bool {
        self == Self::NvidiaGoforce5500
    }
    pub fn intel_depth_bias(self) -> bool {
        self == Self::Intel2700g
    }

    pub fn programmable_gles(self) -> bool {
        self == Self::Adreno200
    }
}

use pocket_profiles::{builtins, catalog, gpu::Compatibility, Id};
mod management;
pub use management::{
    delete_profile, export_profile, export_profile_to, import_profile, initialize_profiles,
    profile_files,
};
pub use pocket_profiles::{read_profile, ProfileFile, MAX_PROFILE_BYTES};

/// A game persists only this stable device ID, never a menu index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PocketPcProfile(Id);

impl Default for PocketPcProfile {
    fn default() -> Self {
        Self::UNICORN
    }
}

impl PocketPcProfile {
    pub const UNICORN: Self = Self(builtins::UNICORN);
    pub const SA1110: Self = Self(builtins::SA1110);
    pub const S3C2440: Self = Self(builtins::S3C2440);
    pub const PXA255: Self = Self(builtins::PXA255);
    pub const PXA270_520: Self = Self(builtins::PXA270_520);
    pub const PXA270_624: Self = Self(builtins::PXA270_624);
    pub const AXIM: Self = Self(builtins::AXIM);
    pub const XDA_FLAME: Self = Self(builtins::XDA_FLAME);

    pub fn all() -> impl ExactSizeIterator<Item = Self> {
        catalog().pocket_pc().into_iter().map(Self)
    }

    pub fn id(self) -> Id {
        self.0
    }

    pub fn device(self) -> Option<&'static pocket_profiles::Device> {
        if self == Self::UNICORN || self.0 == builtins::GIZMONDO {
            return None;
        }
        catalog().device(self.0)
    }

    pub fn is_available(self) -> bool {
        self == Self::UNICORN || self.device().is_some()
    }

    pub fn label(self) -> &'static str {
        if self == Self::UNICORN {
            "Unicorn ARM CPU"
        } else {
            self.device().map_or("Unavailable profile", |d| &d.name)
        }
    }

    pub fn description(self) -> &'static str {
        if !self.is_available() {
            "This device is unavailable. Select another one or restore its profile and restart."
        } else if self.allows_driver_choice() {
            "Unicorn runs at full speed. Other profiles approximate the original CPU speed at native resolution."
        } else if self.has_3d() {
            "Emulates the original CPU and GPU speeds at native resolution and selects the matching graphics driver."
        } else {
            "Emulates the original CPU speed at native resolution. OpenGL ES and Direct3D Mobile are unavailable."
        }
    }

    pub fn allows_driver_choice(self) -> bool {
        self == Self::UNICORN
    }

    pub fn has_3d(self) -> bool {
        self.driver(GpuCompatibilityProfile::Generic).is_some()
    }

    /// The saved manual choice survives switching to a fixed device and back.
    pub fn driver(self, manual: GpuCompatibilityProfile) -> Option<GpuCompatibilityProfile> {
        if self == Self::UNICORN {
            return Some(manual);
        }
        match catalog().gpu(self.device()?.gpu?.as_str())?.compatibility {
            Compatibility::Generic => Some(GpuCompatibilityProfile::Generic),
            Compatibility::Intel2700G => Some(GpuCompatibilityProfile::Intel2700g),
            Compatibility::GoForce5500 => Some(GpuCompatibilityProfile::NvidiaGoforce5500),
            Compatibility::GoForce4500 => None,
        }
    }
}

impl crate::GameEntry {
    // Resolve the original executable first. The profile itself selects a
    // renderer variant, so consulting launch_path here would recurse.
    fn supports_arm_profile(&self, root: &std::path::Path) -> bool {
        !self.is_windows_ce()
            && !crate::is_gizmondo_game(self, root)
            && crate::analysis::cached_module(&self.executable_path(root))
                .is_none_or(|image| image.native_arm)
    }

    pub fn effective_pocketpc_profile(&self, root: &std::path::Path) -> PocketPcProfile {
        let saved = self.settings.pocketpc_profile;
        if saved == PocketPcProfile::UNICORN || self.supports_arm_profile(root) {
            saved
        } else {
            PocketPcProfile::UNICORN
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ImportAdvice {
    pub may_run_fast: bool,
    pub choose_gpu_profile: bool,
    pub display: DisplayChoices,
}
impl ImportAdvice {
    pub fn for_game(game: &crate::GameEntry, root: &std::path::Path) -> Option<Self> {
        if game.is_windows_ce() || crate::is_gizmondo_game(game, root) {
            return None;
        }
        let path = game.launch_path(root);
        let label = crate::analysis::detect_graphics_api_cached(&path);
        let choose_gpu_profile = matches!(
            label,
            Some("OpenGL ES" | "OpenGL ES CM" | "OpenGL ES 1.1 CM")
        ) && !pocket_pe::load_file(&path)
            .ok()
            .is_some_and(|image| crate::uses_programmable_gles(&image));
        Some(Self {
            may_run_fast: crate::frame_pacing::may_run_fast(&path),
            choose_gpu_profile,
            display: DisplayChoices::for_game(game, root),
        })
    }
    pub fn message(self) -> String {
        let mut paragraphs = vec!["Choose the size the game expects. If the picture is cut off, try another resolution. For a sideways image, use the rotation button during play. The game remembers the angle."];
        if self.choose_gpu_profile {
            paragraphs.push(if self.display.supports_arm_profile {
                "This game uses OpenGL ES. Choose a device with a GPU or use Unicorn ARM CPU to select the GPU compatibility profile manually."
            } else {
                "This game uses OpenGL ES. Keep the proposed GPU compatibility profile if unsure."
            });
        }
        if self.may_run_fast {
            paragraphs.push("This game may run too fast at higher frame rates. If that happens, try setting an FPS limit in the game settings.");
        }
        paragraphs.join("\n\n")
    }
}

/// Screen choices for the compatibility dialog and per-game graphics settings.
#[derive(Debug, Clone, Copy)]
pub struct DisplayChoices {
    pub supports_arm_profile: bool,
    pub graphics: crate::analysis::GraphicsOptions,
    automatic_size: (u32, u32),
}

impl DisplayChoices {
    pub fn for_game(game: &crate::GameEntry, root: &std::path::Path) -> Self {
        let path = game.launch_path(root);
        Self {
            supports_arm_profile: game.supports_arm_profile(root),
            graphics: crate::analysis::graphics_options(&path),
            automatic_size: crate::analysis::default_screen_size_cached(&path),
        }
    }

    pub fn resolution(self, screen: ScreenPref) -> String {
        if screen == ScreenPref::Portrait {
            let (width, height) = self.automatic_size;
            format!("Auto (estimated {width}×{height})")
        } else {
            let (width, height) = screen.size();
            format!("{width}×{height}")
        }
    }

    /// Keep the pixel dimensions when possible. Auto resolves to portrait,
    /// so landscape needs an explicit size even for high-resolution games.
    pub fn reorient(self, screen: ScreenPref) -> ScreenPref {
        let (width, height) = if screen == ScreenPref::Portrait {
            self.automatic_size
        } else {
            screen.size()
        };
        ScreenPref::ALL
            .into_iter()
            .find(|&choice| choice != ScreenPref::Portrait && choice.size() == (height, width))
            .unwrap_or(if screen.is_landscape() {
                ScreenPref::Portrait
            } else {
                ScreenPref::Landscape
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn processor_profiles_are_per_game_and_keep_the_manual_driver() {
        let config = crate::LauncherConfig::default();
        let defaults: crate::GameSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults.pocketpc_profile, PocketPcProfile::UNICORN);
        assert_eq!(
            PocketPcProfile::all().next().unwrap(),
            defaults.pocketpc_profile
        );
        let mut settings = defaults.clone();
        let mut ids = std::collections::BTreeSet::new();
        for profile in PocketPcProfile::all() {
            settings.pocketpc_profile = profile;
            assert_eq!(
                settings.has_custom_settings(&config),
                profile != PocketPcProfile::UNICORN
            );
            let mut selected = settings.clone();
            selected.gpu_compatibility_profile = GpuCompatibilityProfile::Adreno200;
            let json = serde_json::to_value(&selected).unwrap();
            assert!(ids.insert(json["pocketpc_profile"].as_str().unwrap().to_owned()));
            let saved: crate::GameSettings = serde_json::from_value(json).unwrap();
            assert_eq!(saved, selected);
            assert_eq!(
                saved.pocketpc_profile.allows_driver_choice(),
                profile == PocketPcProfile::UNICORN
            );
        }
    }

    #[test]
    fn changing_the_executable_rechecks_processor_support_without_resetting_it() {
        use pocket_pe::machine::{ARM, MIPS_R4000, THUMB};
        let root = tempfile::tempdir().unwrap();
        let mut game: crate::GameEntry = serde_json::from_value(serde_json::json!({
            "id": "test", "display_name": "Test", "executable": "extracted/arm.exe",
            "source_cab": "test.cab", "platform": "pocket_pc"
        }))
        .unwrap();
        game.settings.pocketpc_profile = PocketPcProfile::AXIM;
        for (name, machine, managed, supported) in [
            ("arm.exe", ARM, false, true),
            ("mips.exe", MIPS_R4000, false, false),
            ("managed.exe", ARM, true, false),
            ("thumb.exe", THUMB, false, true),
        ] {
            game.executable = std::path::Path::new("extracted").join(name);
            let path = game.executable_path(root.path());
            crate::tests::write_pe_importing(&path, &["coredll.dll"]);
            let mut pe = std::fs::read(&path).unwrap();
            pe[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
            if managed {
                // Extend .idata with a CLR header and an empty metadata root.
                let optional = 0x80 + 24;
                let section = optional + 0xe0;
                let dir = optional + 208;
                pe[section + 8..section + 12].copy_from_slice(&160u32.to_le_bytes());
                pe[section + 16..section + 20].copy_from_slice(&160u32.to_le_bytes());
                pe[dir..dir + 4].copy_from_slice(&0x1040u32.to_le_bytes());
                pe[dir + 4..dir + 8].copy_from_slice(&72u32.to_le_bytes());
                pe.resize(0x2a0, 0);
                pe[0x240..0x244].copy_from_slice(&72u32.to_le_bytes());
                pe[0x248..0x24c].copy_from_slice(&0x1088u32.to_le_bytes());
                pe[0x24c..0x250].copy_from_slice(&24u32.to_le_bytes());
                pe[0x288..0x28c].copy_from_slice(b"BSJB");
            }
            std::fs::write(&path, pe).unwrap();
            let image = pocket_pe::load_file(&path).unwrap();
            assert_eq!(image.is_native_arm(), supported, "{name}");
            let advice = ImportAdvice::for_game(&game, root.path()).unwrap();
            assert_eq!(advice.display.supports_arm_profile, supported, "{name}");
            let expected = if supported {
                PocketPcProfile::AXIM
            } else {
                PocketPcProfile::UNICORN
            };
            assert_eq!(game.effective_pocketpc_profile(root.path()), expected);
        }
    }

    #[test]
    fn import_advice_does_not_offer_an_unavailable_processor() {
        let advice = ImportAdvice {
            may_run_fast: false,
            choose_gpu_profile: true,
            display: DisplayChoices {
                supports_arm_profile: false,
                graphics: Default::default(),
                automatic_size: (240, 320),
            },
        };
        assert!(!advice.message().contains("Unicorn"));
        assert!(advice.message().contains("GPU compatibility profile"));
    }

    #[test]
    fn profiles_round_trip_and_keep_vendor_behaviors_exclusive() {
        let default: crate::GameSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(
            default.gpu_compatibility_profile,
            GpuCompatibilityProfile::Generic
        );
        for (profile, flags) in GpuCompatibilityProfile::ALL.into_iter().zip([
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ]) {
            assert_eq!(
                (
                    profile.nvidia_combiners(),
                    profile.intel_depth_bias(),
                    profile.programmable_gles(),
                ),
                flags
            );
            let settings = crate::GameSettings {
                gpu_compatibility_profile: profile,
                ..Default::default()
            };
            let restored: crate::GameSettings =
                serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
            assert_eq!(restored, settings);
            assert!(!(profile.nvidia_combiners() && profile.intel_depth_bias()));
            assert_eq!(
                settings.has_custom_settings(&crate::LauncherConfig::default()),
                profile != GpuCompatibilityProfile::Generic
            );
        }
    }
    #[test]
    fn retired_global_options_are_not_saved_or_inherited() {
        let config: crate::LauncherConfig = serde_json::from_str(
            r#"{"pocketpc_intel2700g_depth_bias":true,"pocketpc_nv_combiners":true}"#,
        )
        .unwrap();
        let json = serde_json::to_value(config).unwrap();
        assert!(json.get("pocketpc_processor").is_none());
        assert!(json.get("pocketpc_profile").is_none());
        assert!(json.get("pocketpc_gpu_timing").is_none());
        assert!(json.get("pocketpc_intel2700g_depth_bias").is_none());
        assert!(json.get("pocketpc_nv_combiners").is_none());
        let ids = ["generic", "nvidia_goforce5500", "intel2700g", "adreno200"];
        for (profile, id) in GpuCompatibilityProfile::ALL.into_iter().zip(ids) {
            assert_eq!(serde_json::to_value(profile).unwrap(), id);
        }
    }

    #[test]
    fn orientation_uses_detected_size_and_keeps_explicit_modes() {
        let advice = DisplayChoices {
            supports_arm_profile: true,
            graphics: Default::default(),
            automatic_size: (480, 640),
        };
        assert_eq!(
            advice.resolution(ScreenPref::Portrait),
            "Auto (estimated 480×640)"
        );
        assert_eq!(
            advice.reorient(ScreenPref::Portrait),
            ScreenPref::VgaLandscape
        );
        assert_eq!(advice.reorient(ScreenPref::Landscape), ScreenPref::Qvga);
        for screen in ScreenPref::ALL {
            let other = advice.reorient(screen);
            assert_ne!(other.is_landscape(), screen.is_landscape());
            if !matches!(
                screen,
                ScreenPref::Portrait | ScreenPref::Hpc | ScreenPref::SmallPortrait
            ) {
                assert_eq!(advice.reorient(other), screen);
            }
        }
    }

    #[test]
    fn import_message_keeps_display_advice_and_adds_gpu_choice_when_needed() {
        for may_run_fast in [false, true] {
            for uses_opengl_es in [false, true] {
                let text = ImportAdvice {
                    may_run_fast,
                    choose_gpu_profile: uses_opengl_es,
                    display: DisplayChoices {
                        supports_arm_profile: true,
                        graphics: Default::default(),
                        automatic_size: (240, 320),
                    },
                }
                .message();
                assert_eq!(text.contains("GPU compatibility profile"), uses_opengl_es);
                assert_eq!(text.contains("FPS limit"), may_run_fast);
                assert!(text.contains("rotation button"));
            }
        }
    }
}
