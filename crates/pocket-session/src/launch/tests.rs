use super::*;
use pocket_library::{CpuBackendPref, GamePlatform};

pub(super) fn game(platform: GamePlatform) -> GameEntry {
    serde_json::from_value(serde_json::json!({
        "id":"probe", "display_name":"Probe", "source_cab":"probe.cab",
        "executable":"extracted/probe.exe", "platform":platform
    }))
    .unwrap()
}

#[test]
fn child_inherits_live_ram_even_on_gizmondo() {
    let config = LauncherConfig::default();
    let game = game(GamePlatform::Gizmondo);
    let launch = NativeLaunch::new(&game, Path::new("."), &config, None);
    let parent = MemoryDivision::new(64 * 4096, 8).unwrap();
    let child = launch.memory(Some(parent.clone())).unwrap();
    parent.resize(12).unwrap();
    assert_eq!(child.store_pages(), 12);
    assert_eq!(
        launch.memory(None),
        Some(MemoryDivision::gizmondo_sdk_default())
    );
}

#[test]
fn pocket_pc_keeps_host_storage_and_uses_per_game_limits() {
    let config = LauncherConfig::default();
    let mut game = game(GamePlatform::PocketPc);
    game.settings.max_slices = 7;
    game.settings.instructions_per_slice = 1234;
    game.settings.frame_rate_limit = Some(pocket_library::FrameRateLimit::Unlimited);
    let launch = NativeLaunch::new(&game, Path::new("."), &config, None);
    assert!(launch.memory(None).is_none());
    let mut emu = Emulator::with_stub_cpu();
    assert_eq!(launch.configure_execution(&mut emu), Some(0));
    assert_eq!(
        (emu.max_slices, emu.instruction_budget_per_slice),
        (7, 1234)
    );
}

#[test]
fn unavailable_unicorn_preserves_each_frontends_policy() {
    let config = LauncherConfig::default();
    for requested in [CpuBackendPref::Stub, CpuBackendPref::Unicorn] {
        let mut game = game(GamePlatform::PocketPc);
        game.settings.cpu_backend = requested;
        let launch = NativeLaunch::new(&game, Path::new("."), &config, None);
        let mut lines = Vec::new();
        let (_, effective) = launch
            .start_cpu(Frontend::Desktop, false, &mut lines)
            .unwrap();
        assert_eq!(effective, CpuBackendPref::Stub);
        assert_eq!(lines.is_empty(), requested == CpuBackendPref::Stub);
        let mut lines = vec!["app".into()];
        let Err(error) = launch.start_cpu(Frontend::Android, false, &mut lines) else {
            panic!("Android must reject a trace-only CPU");
        };
        assert_eq!(error.failure, Failure::Cpu);
        let (message, status) = error.report(Frontend::Android, lines, None);
        assert_eq!(status, 0xc0000135);
        assert!(message.contains("Unicorn unavailable"));
        assert_eq!(
            message.starts_with("app"),
            requested == CpuBackendPref::Unicorn
        );
    }
}

#[test]
fn per_game_profiles_bind_cpu_gpu_and_native_resolution() {
    use GpuCompatibilityProfile as Driver;
    let config = LauncherConfig {
        gles_internal_resolution: 4,
        ..Default::default()
    };
    let mut game = game(GamePlatform::PocketPc);
    for driver in Driver::ALL {
        game.settings.gpu_compatibility_profile = driver;
        for profile in PocketPcProfile::all() {
            game.settings.pocketpc_profile = profile;
            let launch = NativeLaunch::new(&game, Path::new("."), &config, None);
            let (expected, timing, resolution) = match profile {
                PocketPcProfile::UNICORN => (Some(driver), None, 4),
                PocketPcProfile::AXIM => (Some(Driver::Intel2700g), Some(GpuTiming::INTEL2700G), 1),
                PocketPcProfile::XDA_FLAME => (
                    Some(Driver::NvidiaGoforce5500),
                    Some(GpuTiming::GOFORCE5500),
                    1,
                ),
                _ => (None, None, 1),
            };
            assert_eq!(launch.driver(), expected);
            assert_eq!(launch.gpu_timing(), timing);
            assert_eq!(launch.internal_resolution(), resolution);
        }
    }
}

#[test]
fn console_and_ce_ignore_saved_pocket_pc_profiles() {
    for platform in [
        GamePlatform::Gizmondo,
        GamePlatform::GizmondoShell,
        GamePlatform::WindowsCe,
    ] {
        let mut game = game(platform);
        game.settings.pocketpc_profile = PocketPcProfile::AXIM;
        for enabled in [false, true] {
            let config = LauncherConfig {
                gizmondo_real_speed: enabled,
                gles_internal_resolution: 3,
                ..Default::default()
            };
            let launch = NativeLaunch::new(&game, Path::new("."), &config, None);
            let paced = enabled && platform != GamePlatform::WindowsCe;
            assert_eq!(launch.profile, PocketPcProfile::UNICORN);
            assert_eq!(launch.gpu_timing(), paced.then_some(GpuTiming::GOFORCE4500));
            assert_eq!(launch.internal_resolution(), if paced { 1 } else { 3 });
        }
    }
}
