use super::*;
use crate::tests::{update_fixture, write_stub_pe, write_test_cab};
use crate::LauncherProfile;
use std::io::Write;

#[test]
fn cancelling_update_discards_only_staging() {
    let dir = tempfile::tempdir().unwrap();
    let mut library = Library::open(dir.path().join("library")).unwrap();
    let old = update_fixture(dir.path(), b"installed");
    let game = library.import_zip(old).unwrap().clone();
    let catalogue = library.root().join("library.json");
    let manifest = library.root().join(game.relative_dir()).join("game.json");
    let before = fs::read(&catalogue).unwrap();
    let metadata = fs::read(&manifest).unwrap();
    let check_installed = || {
        assert_eq!(fs::read(&catalogue).unwrap(), before);
        assert_eq!(fs::read(&manifest).unwrap(), metadata);
        assert_eq!(
            fs::read(game.extracted_dir(library.root()).join("data.bin")).unwrap(),
            b"installed"
        );
    };

    let pending = library
        .prepare_import(update_fixture(dir.path(), b"replacement"))
        .unwrap();
    assert_eq!(pending.next_review(), ImportReview::Update);
    let staging = pending.staging.path().to_owned();
    assert_eq!(
        fs::read(
            pending.entries()[0]
                .extracted_dir(&staging)
                .join("data.bin")
        )
        .unwrap(),
        b"replacement"
    );
    check_installed();
    drop(pending);
    assert!(!staging.try_exists().unwrap());
    check_installed();
    let reopened = Library::open(library.root()).unwrap();
    assert_eq!(reopened.games().len(), 1);
    assert_eq!(reopened.games()[0].id, game.id);
}

#[test]
fn confirmation_cannot_be_transferred_to_another_library_or_profile() {
    let dir = tempfile::tempdir().unwrap();
    let source = Library::open(dir.path().join("source")).unwrap();
    let archive = update_fixture(dir.path(), b"new");
    for mut destination in [
        Library::open(dir.path().join("other")).unwrap(),
        Library::open_with_profile(source.root(), LauncherProfile::SteamDeck).unwrap(),
    ] {
        let pending = source.prepare_import(&archive).unwrap();
        let staging = pending.staging.path().to_owned();
        let target = destination.root().join(pending.entries()[0].relative_dir());
        let err = destination
            .apply_prepared_import(pending, true)
            .unwrap_err();
        assert!(
            matches!(err, LibraryError::InvalidId(reason) if reason == "import belongs to another library or profile")
        );
        assert!(!staging.try_exists().unwrap());
        assert!(!target.try_exists().unwrap());
        assert!(Library::open(destination.root())
            .unwrap()
            .games()
            .is_empty());
    }
}

#[test]
fn cabinet_selection_stays_private_until_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let mut library = Library::open(dir.path().join("library")).unwrap();
    let exe = dir.path().join("game.exe");
    write_stub_pe(&exe, pocket_pe::machine::ARM, 0x0102);
    let bytes = fs::read(exe).unwrap();
    let path = dir.path().join("bundle.zip");
    let mut bundle = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    for name in ["Alpha", "Beta"] {
        let xml = format!(
            r#"<wap-provisioningdoc><parm name="AppName" value="{name}" /></wap-provisioningdoc>"#
        );
        let cab = dir.path().join(format!("{name}.cab"));
        write_test_cab(
            &cab,
            &[("_setup.xml", xml.as_bytes()), ("game.exe", &bytes)],
        );
        bundle
            .start_file(
                format!("{name}.cab"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        bundle.write_all(&fs::read(cab).unwrap()).unwrap();
    }
    bundle.finish().unwrap();

    let mut pending = library.prepare_import(&path).unwrap();
    assert_eq!(pending.next_review(), ImportReview::Cabinet);
    assert_eq!(pending.cabinet_choices().len(), 2);
    assert!(pending.choose_cabinet(usize::MAX).is_err());
    assert_eq!(pending.next_review(), ImportReview::Cabinet);
    let index = pending
        .cabinet_choices()
        .iter()
        .find(|c| c.name == "Beta.cab")
        .unwrap()
        .index;
    pending.choose_cabinet(index).unwrap();
    assert_eq!(pending.next_review(), ImportReview::Ready);
    assert!(Library::open(library.root()).unwrap().games().is_empty());
    let games = library.apply_prepared_import(pending, false).unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].display_name, "Beta");
}

#[test]
fn another_handle_installing_during_review_wins() {
    let dir = tempfile::tempdir().unwrap();
    let mut reviewer = Library::open(dir.path().join("library")).unwrap();
    let pending = reviewer
        .prepare_import(update_fixture(dir.path(), b"pending"))
        .unwrap();
    assert_eq!(pending.next_review(), ImportReview::Ready);
    let staging = pending.staging.path().to_owned();

    let mut other = Library::open(reviewer.root()).unwrap();
    let installed = other
        .import_zip(update_fixture(dir.path(), b"installed"))
        .unwrap()
        .clone();
    let catalogue = reviewer.root().join("library.json");
    let before = fs::read(&catalogue).unwrap();
    assert!(matches!(
        reviewer.apply_prepared_import(pending, true),
        Err(LibraryError::CatalogueChanged)
    ));
    assert!(!staging.try_exists().unwrap());
    assert_eq!(fs::read(catalogue).unwrap(), before);
    assert_eq!(
        fs::read(installed.extracted_dir(reviewer.root()).join("data.bin")).unwrap(),
        b"installed"
    );
}

#[test]
fn concurrent_prepared_imports_publish_only_the_winners_payload() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("library");
    let payloads = [b"blue", b"gold"];
    // The fixture reuses one ZIP path. Finish both independent reviews before racing.
    let imports = payloads.map(|payload| {
        let library = Library::open(&root).unwrap();
        let pending = library
            .prepare_import(update_fixture(dir.path(), payload))
            .unwrap();
        assert_eq!(pending.next_review(), ImportReview::Ready);
        (library, pending)
    });
    let staging = imports.each_ref().map(|(_, p)| p.staging.path().to_owned());
    let start = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let writers = imports.map(|(mut library, pending)| {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                library.apply_prepared_import(pending, false)
            })
        });
        writers.map(|writer| writer.join().unwrap())
    });
    let winner = match results {
        [Ok(_), Err(LibraryError::CatalogueChanged)] => 0,
        [Err(LibraryError::CatalogueChanged), Ok(_)] => 1,
        other => panic!("expected one import and one conflict, got {other:?}"),
    };
    for path in staging {
        assert!(!path.try_exists().unwrap());
    }
    let reopened = Library::open(&root).unwrap();
    assert_eq!(reopened.games().len(), 1);
    let data = reopened.games()[0].extracted_dir(&root).join("data.bin");
    assert_eq!(fs::read(data).unwrap(), payloads[winner]);
}

#[test]
fn package_labels_are_whole_unambiguous_high_resolution_tokens() {
    let outer = Some(ScreenPref::Wvga);
    assert_eq!(ScreenPref::package_label("data.cab", outer), outer);
    assert_eq!(ScreenPref::package_label("data_QVGA.cab", outer), None);
    assert_eq!(ScreenPref::package_label("data_VGA_WVGA.cab", outer), None);
    for (name, expected) in [
        ("App.WVGA_480x800.cab", Some(ScreenPref::Wvga)),
        ("App_800X480.zip", Some(ScreenPref::WvgaLandscape)),
        ("app-vga.CAB", Some(ScreenPref::Vga)),
        ("app.640x480.msi", Some(ScreenPref::VgaLandscape)),
        ("app_240x400_WVGA.cab", None),
        ("app_320x240_VGA.cab", None),
        ("app_vga_wvga.rar", None),
        ("app_480x800_800x480.exe", None),
        ("app_superwvga.zip", None),
        ("WVGA/app.zip", None),
        (r"VGA\app.zip", None),
    ] {
        assert_eq!(
            ScreenPref::from_package_path(Path::new(name)),
            expected,
            "{name}"
        );
    }
}

#[test]
fn package_screen_is_a_one_time_choice_for_pocket_pc_only() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("game.exe");
    crate::tests::write_pe_importing(&exe, &[]);
    let path = dir.path().join("game-WVGA.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    zip.start_file("game.exe", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&fs::read(&exe).unwrap()).unwrap();
    zip.finish().unwrap();
    for platform in [GamePlatform::Gizmondo, GamePlatform::PocketPc] {
        let root = dir.path().join(format!("{platform:?}"));
        let mut library = Library::open(&root).unwrap();
        let mut pending = library.prepare_import(&path).unwrap();
        let id = pending.entries()[0].id.clone();
        assert!(pending.choose_platform(&id, platform));
        let game = library
            .apply_prepared_import(pending, false)
            .unwrap()
            .remove(0);
        if platform == GamePlatform::Gizmondo {
            assert_eq!(game.settings.screen, ScreenPref::Portrait);
            assert_eq!(game.resolved_screen_size(&root), (320, 240));
            continue;
        }
        assert_eq!(game.settings.screen, ScreenPref::Wvga);
        for screen in [ScreenPref::Qvga, ScreenPref::Portrait] {
            let pending = library.prepare_import(&path).unwrap();
            assert_eq!(pending.updates().len(), 1);
            let mut settings = game.settings.clone();
            settings.screen = screen;
            library.update_settings(&id, settings).unwrap();
            library.apply_prepared_import(pending, true).unwrap();
            let reopened = Library::open(&root).unwrap();
            assert_eq!(reopened.get(&id).unwrap().settings.screen, screen);
        }
    }
}

#[test]
fn selected_cabinet_supplies_its_own_screen_label() {
    let dir = tempfile::tempdir().unwrap();
    let mut lib = Library::open(dir.path().join("library")).unwrap();
    let exe = dir.path().join("game.exe");
    crate::tests::write_pe_importing(&exe, &[]);
    let path = dir.path().join("variants.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    for name in ["Game-VGA.cab", "Game-WVGA.cab"] {
        let cab = dir.path().join(name);
        let xml = format!(
            r#"<wap-provisioningdoc><parm name="AppName" value="{name}" /></wap-provisioningdoc>"#
        );
        write_test_cab(
            &cab,
            &[
                ("_setup.xml", xml.as_bytes()),
                ("game.exe", &fs::read(&exe).unwrap()),
            ],
        );
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&fs::read(cab).unwrap()).unwrap();
    }
    zip.finish().unwrap();
    let mut pending = lib.prepare_import(path).unwrap();
    let index = pending
        .cabinet_choices()
        .iter()
        .find(|c| c.name == "Game-WVGA.cab")
        .unwrap()
        .index;
    pending.choose_cabinet(index).unwrap();
    let games = lib.apply_prepared_import(pending, false).unwrap();
    assert_eq!(games[0].settings.screen, ScreenPref::Wvga);
}
