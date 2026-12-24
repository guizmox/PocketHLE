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
