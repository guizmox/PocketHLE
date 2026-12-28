//! Semantic launch requirements. Presentation and input preferences are deliberately absent.
use crate::LaunchContext;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub enum Engine {
    Arm,
    CompactFramework,
}

// Use the same unit-enum IDs as game.json. Display names can change freely.
fn profile_id(profile: impl serde::Serialize) -> String {
    match serde_json::to_value(profile) {
        Ok(serde_json::Value::String(id)) => id,
        _ => unreachable!("hardware profiles serialize as string IDs"),
    }
}

pub fn environment(context: &LaunchContext, engine: Engine) -> BTreeMap<String, String> {
    let game = &context.game;
    let config = &context.config;
    let launch = crate::launch::NativeLaunch::new(game, &context.library, config, None);
    let gizmondo = launch.is_gizmondo();
    let mut fields = BTreeMap::new();
    let native = matches!(engine, Engine::Arm);
    fields.insert(
        "Execution engine".into(),
        if native {
            "ARM WinCE"
        } else {
            "Compact Framework"
        }
        .into(),
    );
    fields.insert(
        "Device".into(),
        if game.is_windows_ce() {
            "Windows CE"
        } else if gizmondo {
            "Gizmondo"
        } else {
            "Pocket PC"
        }
        .into(),
    );
    if game.is_windows_ce() {
        fields.insert(
            "Windows CE profile".into(),
            format!("{:?}", game.settings.windows_ce),
        );
        fields.insert("Windows CE environment".into(), game.id.clone());
    }
    // A live GTShell snapshot contains the phone device object and its code addresses.
    if native && game.is_gizmondo_shell() {
        fields.insert("GTShell phone device layer".into(), "Firmware DLL".into());
    }
    // Keep the requested panel policy stable across launcher -> child variants.
    // Runtime display changes are part of the captured kernel, not new settings.
    fields.insert(
        "Guest display policy".into(),
        if gizmondo {
            format!("{:?}", game.settings.screen.gizmondo_size())
        } else {
            format!("{:?}", game.settings.screen)
        },
    );
    if !native || launch.profile.has_3d() {
        fields.insert("GPU rendering".into(), config.gpu_renderer.to_string());
    }
    fields.insert(
        "Internal resolution policy".into(),
        if native {
            launch.internal_resolution()
        } else {
            config.gles_internal_resolution
        }
        .to_string(),
    );
    if native {
        // Preserve the saved environment of snapshots made in standard mode.
        if config.experimental_vfp {
            fields.insert("ARM floating-point mode".into(), "Experimental".into());
        }
        let (preset, platform) = config.device_identity_hex(gizmondo);
        let preset = if !gizmondo && !game.settings.pocketpc_preset_id.trim().is_empty() {
            game.settings.pocketpc_preset_id.trim()
        } else {
            preset
        };
        fields.insert("Device preset".into(), preset.to_ascii_lowercase());
        fields.insert("Device platform".into(), platform.to_ascii_lowercase());
        if launch.gpu_timing().is_some() {
            fields.insert("GPU timing".into(), "Enabled".into());
        }
        if let Some(device) = launch.device {
            use sha2::{Digest, Sha256};
            let catalog = pocket_profiles::catalog();
            // Ignore menu labels and order. Include guest identities and timing data.
            let models = (
                catalog.cpu(device.cpu.as_str()),
                device.gpu.and_then(|id| catalog.gpu(id.as_str())),
            );
            let bytes = serde_json::to_vec(&models).expect("serializable hardware models");
            fields.insert(
                "Hardware calibration".into(),
                Sha256::digest(bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            );
        }
        if !gizmondo {
            if !game.is_windows_ce() {
                fields.insert("Processor".into(), profile_id(launch.profile));
            }
            if let Some(driver) = launch.driver() {
                fields.insert("Graphics profile".into(), profile_id(driver));
                fields.insert(
                    "EGL formats".into(),
                    format!("{:?}", game.settings.egl_surface_format),
                );
            }
            // Keep the existing snapshot fingerprint for the default identity.
            if let Some((major, minor, _)) =
                pocket_library::analysis::pocketpc_version(game, &context.library, gizmondo)
            {
                fields.insert("Reported OS version".into(), format!("{major}.{minor}"));
            }
            fields.insert(
                "GAPI columns".into(),
                game.settings.pocketpc_gapi_columns.to_string(),
            );
            for (key, value) in [
                ("Owner name", &game.settings.pocketpc_owner_name),
                ("Device name", &game.settings.pocketpc_device_name),
                ("Device ID", &game.settings.pocketpc_device_id),
                ("OEM override", &game.settings.pocketpc_oem_info),
                ("Platform override", &game.settings.pocketpc_platform_type),
                ("Random seed policy", &game.settings.pocketpc_random_seed),
            ] {
                fields.insert(key.into(), value.clone());
            }
        }
    }
    fields
}

pub fn validate(
    saved: &BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
) -> Result<(), String> {
    let mut keys: std::collections::BTreeSet<_> = saved.keys().collect();
    keys.extend(current.keys());
    let differences: Vec<_> = keys
        .into_iter()
        .filter_map(|key| {
            let before = saved.get(key);
            let now = current.get(key);
            // Older snapshots record the default legacy ARM CE heap policy.
            if key == "Executable heap"
                && before.is_some_and(|value| value == "true")
                && now.is_none()
            {
                return None;
            }
            (before != now).then(|| {
                format!(
                    "{key}: saved {}, current {}",
                    before.map_or("<missing>", String::as_str),
                    now.map_or("<missing>", String::as_str)
                )
            })
        })
        .collect();
    if differences.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Snapshot emulation settings are incompatible:\n{}",
            differences.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_snapshot_heap_policy_must_match_the_loader_default() {
        let current = BTreeMap::new();
        let legacy = |value: &str| BTreeMap::from([("Executable heap".into(), value.into())]);
        assert!(validate(&legacy("true"), &current).is_ok());
        assert!(validate(&legacy("false"), &current).is_err());
    }

    #[test]
    fn mismatches_are_complete_and_deterministic() {
        let saved = BTreeMap::from([
            ("Processor".into(), "pxa270".into()),
            ("Guest display".into(), "320x240".into()),
        ]);
        assert!(validate(&saved, &saved).is_ok());
        let current = BTreeMap::from([
            ("Processor".into(), "arm1136".into()),
            ("Guest display".into(), "640x480".into()),
        ]);
        let text = validate(&saved, &current).unwrap_err();
        assert!(text.contains("saved 320x240, current 640x480"));
        assert!(text.contains("saved pxa270, current arm1136"));
        assert!(text.find("Guest display").unwrap() < text.find("Processor").unwrap());
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use pocket_library::gpu_profile::PocketPcProfile;
    fn fixture() -> LaunchContext {
        let game = serde_json::from_value(serde_json::json!({
            "id": "fixture",
            "display_name": "Fixture",
            "executable": "extracted/game.exe",
            "source_cab": "fixture.cab",
            "platform": "pocket_pc"
        }))
        .unwrap();
        LaunchContext {
            library: "/library".into(),
            card: "/library/games/fixture/extracted".into(),
            game,
            config: Default::default(),
        }
    }
    #[test]
    fn snapshots_match_the_launched_resolution_without_changing_preferences() {
        let mut ctx = fixture();
        ctx.config.gles_internal_resolution = 7;
        assert_eq!(
            environment(&ctx, Engine::Arm)["Internal resolution policy"],
            "7"
        );
        ctx.game.settings.pocketpc_profile = PocketPcProfile::PXA270_624;
        assert_eq!(
            environment(&ctx, Engine::Arm)["Internal resolution policy"],
            "1"
        );
        assert_eq!(
            environment(&ctx, Engine::CompactFramework)["Internal resolution policy"],
            "7"
        );
        ctx.game.platform = Some(pocket_library::GamePlatform::Gizmondo);
        let unpaced = environment(&ctx, Engine::Arm);
        assert_eq!(unpaced["Internal resolution policy"], "7");
        ctx.config.gizmondo_real_speed = true;
        let paced = environment(&ctx, Engine::Arm);
        assert_eq!(paced["Internal resolution policy"], "1");
        assert_eq!(ctx.config.gles_internal_resolution, 7);
        ctx.config.gles_internal_resolution = 2;
        assert_eq!(paced, environment(&ctx, Engine::Arm));
    }

    #[test]
    fn renderer_changes_only_invalidate_snapshots_with_3d() {
        let mut ctx = fixture();
        for profile in PocketPcProfile::all() {
            ctx.game.settings.pocketpc_profile = profile;
            ctx.config.gpu_renderer = true;
            let saved = environment(&ctx, Engine::Arm);
            let managed = environment(&ctx, Engine::CompactFramework);
            ctx.config.gpu_renderer = false;
            let current = environment(&ctx, Engine::Arm);
            assert_eq!(saved.contains_key("GPU rendering"), profile.has_3d());
            assert_eq!(validate(&saved, &current).is_err(), profile.has_3d());
            assert!(validate(&managed, &environment(&ctx, Engine::CompactFramework)).is_err());
        }
    }

    #[test]
    fn snapshot_profile_ids_match_persisted_settings() {
        use pocket_library::gpu_profile::GpuCompatibilityProfile;
        let mut ctx = fixture();
        for profile in PocketPcProfile::all() {
            ctx.game.settings.pocketpc_profile = profile;
            for manual in GpuCompatibilityProfile::ALL {
                ctx.game.settings.gpu_compatibility_profile = manual;
                let fields = environment(&ctx, Engine::Arm);
                assert_eq!(serde_json::to_value(profile).unwrap(), fields["Processor"]);
                let driver = fields.get("Graphics profile");
                assert_eq!(
                    serde_json::to_value(profile.driver(manual)).unwrap(),
                    serde_json::to_value(driver).unwrap()
                );
            }
        }
    }

    #[test]
    fn snapshots_only_compare_effective_gpu_timing() {
        use pocket_library::gpu_profile::GpuCompatibilityProfile;
        let mut context = fixture();
        context.game.settings.gpu_compatibility_profile = GpuCompatibilityProfile::Generic;
        assert!(!environment(&context, Engine::Arm).contains_key("GPU timing"));
        context.game.settings.pocketpc_profile = PocketPcProfile::AXIM;
        let timed = environment(&context, Engine::Arm);
        assert!(timed.contains_key("GPU timing"));
        context.game.settings.gpu_compatibility_profile = GpuCompatibilityProfile::Adreno200;
        assert_eq!(timed, environment(&context, Engine::Arm));
        context.game.settings.pocketpc_profile = PocketPcProfile::PXA270_624;
        let without_gpu = environment(&context, Engine::Arm);
        assert!(!without_gpu.contains_key("Graphics profile"));
        assert!(!without_gpu.contains_key("EGL formats"));
        assert!(validate(&timed, &without_gpu).is_err());
    }

    #[test]
    fn snapshots_only_compare_cpu_settings_for_the_active_platform() {
        let mut context = fixture();
        let pocket = environment(&context, Engine::Arm);
        context.config.gizmondo_real_speed = true;
        assert_eq!(pocket, environment(&context, Engine::Arm));
        context.game.settings.pocketpc_profile = PocketPcProfile::PXA270_624;
        assert!(validate(&pocket, &environment(&context, Engine::Arm)).is_err());

        context.game.platform = Some(pocket_library::GamePlatform::Gizmondo);
        let giz = environment(&context, Engine::Arm);
        context.game.settings.pocketpc_profile = PocketPcProfile::UNICORN;
        assert_eq!(giz, environment(&context, Engine::Arm));
        context.config.gizmondo_real_speed = false;
        assert!(validate(&giz, &environment(&context, Engine::Arm)).is_err());
    }

    #[test]
    fn snapshots_compare_the_reported_version_not_the_selector() {
        use pocket_library::windows_ce::PocketPcVersion;
        let mut context = fixture();
        let default = environment(&context, Engine::Arm);
        context.game.settings.pocketpc_version = Some(PocketPcVersion::Automatic);
        assert_eq!(environment(&context, Engine::Arm), default); // Missing EXE
        context.game.settings.pocketpc_version = Some(PocketPcVersion::Ce420);
        let manual = environment(&context, Engine::Arm);
        assert_eq!(manual["Reported OS version"], "4.20");
        assert!(validate(&default, &manual).is_err());
    }

    #[test]
    fn experimental_vfp_snapshots_require_the_same_mode() {
        let standard = fixture();
        let mut experimental = standard.clone();
        experimental.config.experimental_vfp = true;
        let saved = environment(&standard, Engine::Arm);
        let changed = environment(&experimental, Engine::Arm);
        assert!(validate(&saved, &saved).is_ok());
        assert!(validate(&changed, &changed).is_ok());
        assert!(validate(&saved, &changed)
            .unwrap_err()
            .contains("ARM floating-point mode"));
        assert!(validate(&changed, &saved).is_err());
        assert_eq!(
            environment(&standard, Engine::CompactFramework),
            environment(&experimental, Engine::CompactFramework)
        );
    }

    #[test]
    fn ce_device_identity_and_abi_profile_are_restore_requirements() {
        let mut context = fixture();
        context.game.platform = Some(pocket_library::GamePlatform::WindowsCe);
        context.game.settings.windows_ce = Some(pocket_library::windows_ce::Profile::Ce6);
        let reference = environment(&context, Engine::Arm);
        let mut changed = context.clone();
        changed.game.id = "another-device".into();
        assert_ne!(reference, environment(&changed, Engine::Arm));
        changed = context.clone();
        changed.game.settings.windows_ce = Some(pocket_library::windows_ce::Profile::Ce5);
        assert_ne!(reference, environment(&changed, Engine::Arm));
    }

    #[test]
    fn presentation_input_and_provider_preferences_do_not_invalidate_archives() {
        let context = fixture();
        let mut changed = context.clone();
        changed.config.desktop_vsync = !changed.config.desktop_vsync;
        changed.config.gps_enabled = !changed.config.gps_enabled;
        changed.config.camera_enabled = !changed.config.camera_enabled;
        changed.game.settings.pocketpc_stylus_grid.columns = 7;
        changed.game.settings.pocketpc_stylus_grid.rows = 8;
        changed.game.settings.upscale_filter = "xbrz".into();
        let mut settings = serde_json::to_value(&changed.game.settings).unwrap();
        settings["rotation"] = "cw90".into();
        changed.game.settings = serde_json::from_value(settings).unwrap();
        for engine in [Engine::Arm, Engine::CompactFramework] {
            assert_eq!(environment(&context, engine), environment(&changed, engine));
        }
    }
    #[test]
    fn native_requirements_are_not_imposed_on_the_managed_interpreter() {
        let context = fixture();
        let mut changed = context.clone();
        changed.game.settings.pocketpc_profile = PocketPcProfile::SA1110;
        changed.game.settings.gpu_compatibility_profile =
            pocket_library::gpu_profile::GpuCompatibilityProfile::NvidiaGoforce5500;
        assert_ne!(
            environment(&context, Engine::Arm),
            environment(&changed, Engine::Arm)
        );
        assert_eq!(
            environment(&context, Engine::CompactFramework),
            environment(&changed, Engine::CompactFramework)
        );
        changed.config.gles_internal_resolution = 2;
        assert_ne!(
            environment(&context, Engine::CompactFramework),
            environment(&changed, Engine::CompactFramework)
        );
    }
}
