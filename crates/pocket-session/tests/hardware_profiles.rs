//! Separate process: opening the launcher's catalog pins the selected hardware.
use pocket_library::{gpu_profile::*, GameEntry, Library};
use pocket_session::{
    compatibility::{environment, Engine},
    LaunchContext,
};
use std::fs;

#[test]
fn custom_hardware_from_import_to_game_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    Library::open(root).unwrap();
    let cpu = String::from_utf8(export_profile(root, "cpu", "pxa270_624").unwrap())
        .unwrap()
        .replace("id = \"pxa270_624\"", "id = \"test_cpu\"")
        .replace("mhz = 624", "mhz = 416")
        .replace("PXA270", "Lab CPU")
        .replace("Intel Corporation", "Custom CPU vendor")
        .replace("revision = 5", "revision = 6\nprocessor_type = 2222");
    let gpu = String::from_utf8(export_profile(root, "gpu", "intel2700g").unwrap())
        .unwrap()
        .replace("id = \"intel2700g\"", "id = \"test_gpu\"")
        .replace("831_000", "456_000")
        .replace("Intel(r) 2700G Multimedia Accelerator", "Lab GPU")
        .replace(
            "vendor = \"Intel(r) Corporation\"",
            "vendor = \"Custom GPU vendor\"",
        );
    let device = br#"id="test_device"
name="Test device"
platform="pocketpc"
cpu="test_cpu"
gpu="test_gpu"
"#;
    assert!(import_profile(root, "devices", device).is_err());
    import_profile(root, "cpu", cpu.as_bytes()).unwrap();
    import_profile(root, "gpu", gpu.as_bytes()).unwrap();
    import_profile(root, "devices", device).unwrap();
    assert!(initialize_profiles(root).is_empty());
    assert_eq!(pocket_profiles::catalog().cpu("test_cpu").unwrap().mhz, 416);
    assert_eq!(
        pocket_profiles::catalog()
            .gpu("test_gpu")
            .unwrap()
            .triangles_per_second,
        456_000
    );
    let identity = &pocket_profiles::catalog().cpu("test_cpu").unwrap().identity;
    assert_eq!(identity.name, "Lab CPU");
    assert_eq!(identity.processor_type, 2222);
    assert_eq!(identity.revision, 6);
    let gpu_identity = &pocket_profiles::catalog().gpu("test_gpu").unwrap().identity;
    assert_eq!(gpu_identity.name, "Lab GPU");
    assert_eq!(gpu_identity.vendor, "Custom GPU vendor");
    let selected = PocketPcProfile::all()
        .find(|p| p.label() == "Test device")
        .unwrap();
    assert_eq!(
        selected.driver(GpuCompatibilityProfile::Generic),
        Some(GpuCompatibilityProfile::Intel2700g)
    );
    let game = |id: &str, profile: PocketPcProfile| {
        serde_json::json!({
            "id":id,"display_name":id,"platform":"pocket_pc","executable":"extracted/test.exe",
            "source_cab":"test.cab","settings":{"pocketpc_profile":profile,"gpu_compatibility_profile":"adreno200"}
        })
    };
    let games = [
        game("alpha", selected),
        game("beta", selected),
        game("other", PocketPcProfile::PXA255),
    ];
    fs::write(
        root.join("library.json"),
        serde_json::to_vec(&serde_json::json!({"games":games})).unwrap(),
    )
    .unwrap();
    let mut library = Library::open(root).unwrap();
    let context = LaunchContext {
        game: library.games()[0].clone(),
        config: Default::default(),
        library: root.into(),
        card: root.into(),
    };
    let env = environment(&context, Engine::Arm);
    assert_eq!(env["Processor"], "test_device");
    assert_eq!(env["Graphics profile"], "intel2700g");
    assert_eq!(env["Hardware calibration"].len(), 64);
    #[cfg(feature = "unicorn")]
    {
        use pocket_session::launch::{Frontend, NativeLaunch};
        let launch = NativeLaunch::new(&context.game, root, &context.config, None);
        launch
            .start_cpu(Frontend::Android, true, &mut Vec::new())
            .unwrap();
    }
    assert!(library.delete_profile("gpu", "test_gpu").is_err());
    assert!(library.delete_profile("cpu", "test_cpu").is_err());
    let file = profile_files(root)
        .unwrap()
        .into_iter()
        .find(|f| f.id == "test_device")
        .unwrap();
    assert_eq!(
        file.warning,
        "2 games will switch to Unicorn ARM CPU:\nalpha\nbeta"
    );

    // The same ID can belong to another library on disk.
    let other = tempfile::tempdir().unwrap();
    let mut other_library = Library::open(other.path()).unwrap();
    let other_device = b"id='test_device'\nname='Other'\nplatform='pocketpc'\ncpu='sa1110'\n";
    import_profile(other.path(), "devices", other_device).unwrap();
    other_library
        .delete_profile("devices", "test_device")
        .unwrap();
    assert!(selected.is_available());
    assert!(PocketPcProfile::all().any(|p| p == selected));

    library.delete_profile("devices", "test_device").unwrap();
    assert!(!PocketPcProfile::all().any(|p| p == selected));
    assert!(!selected.is_available());
    assert!(selected.device().is_none());
    assert_eq!(
        PocketPcProfile::all().next(),
        Some(PocketPcProfile::UNICORN)
    );
    assert_eq!(
        library.games()[0].settings.pocketpc_profile,
        PocketPcProfile::UNICORN
    );
    let reopened = Library::open(root).unwrap();
    for entry in &reopened.games()[..2] {
        let path = root.join(entry.relative_dir()).join("game.json");
        let manifest: GameEntry = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(manifest.settings.pocketpc_profile, PocketPcProfile::UNICORN);
        assert_eq!(entry.settings.pocketpc_profile, PocketPcProfile::UNICORN);
        assert_eq!(
            entry.settings.gpu_compatibility_profile,
            GpuCompatibilityProfile::Adreno200
        );
    }
    assert_eq!(
        reopened.games()[2].settings.pocketpc_profile,
        PocketPcProfile::PXA255
    );
    library.delete_profile("cpu", "test_cpu").unwrap();
    library.delete_profile("gpu", "test_gpu").unwrap();
    assert!(profile_files(root).unwrap().iter().all(|f| f.builtin));
}
