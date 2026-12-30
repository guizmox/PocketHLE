use super::*;
use std::io::{self, Read, Write};

const PROGRESS: &[u8] = b"saved progress";
const SNAPSHOT: &[u8] = b"saved slot payload";
const NAME: &str = "My installed game";

fn arm_exe(path: &Path) -> Vec<u8> {
    tests::write_stub_pe(path, pocket_pe::machine::ARM, 0x0102);
    fs::read(path).unwrap()
}

fn write_cab(path: &Path, executable: &[u8]) {
    let mut cabinet = cab::CabinetBuilder::new();
    cabinet
        .add_folder(cab::CompressionType::None)
        .add_file("game.exe");
    let mut writer = cabinet.build(fs::File::create(path).unwrap()).unwrap();
    writer
        .next_file()
        .unwrap()
        .unwrap()
        .write_all(executable)
        .unwrap();
    writer.finish().unwrap();
}

fn write_rar(path: &Path, executable: &[u8]) {
    use rars::rar15_40::{write_stored_archive, StoredEntry, WriterOptions};

    let bytes = write_stored_archive(
        &[StoredEntry {
            name: b"game.exe",
            data: executable,
            file_time: 0,
            file_attr: 0x20,
            host_os: 3,
            password: None,
            file_comment: None,
        }],
        WriterOptions::default(),
    )
    .unwrap();
    fs::write(path, bytes).unwrap();
}

fn write_user_state(library: &mut Library, entry: &GameEntry) -> u64 {
    let saves = entry.save_dir(library.root());
    fs::create_dir_all(saves.join("nested")).unwrap();
    fs::write(saves.join("nested/progress.dat"), PROGRESS).unwrap();
    let sync = library
        .root()
        .join(entry.relative_dir())
        .join("sync/profile");
    fs::create_dir_all(&sync).unwrap();
    fs::write(sync.join("library.bin"), b"records").unwrap();
    library.rename_game(&entry.id, NAME).unwrap();
    let mut settings = library.get(&entry.id).unwrap().settings.clone();
    settings.rotation = RotationPref::Cw90;
    library.update_settings(&entry.id, settings).unwrap();
    snapshot_slot::save(&snapshot_slot::path_for(library.root(), entry), |output| {
        output.write_all(SNAPSHOT)
    })
    .unwrap()
}

fn assert_user_state(root: &Path, id: &str, timestamp: u64) -> Library {
    let library = Library::open(root).unwrap();
    let entry = library.get(id).unwrap();
    let manifest: GameEntry = serde_json::from_slice(
        &fs::read(root.join(entry.relative_dir()).join("game.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        fs::read(
            root.join(entry.relative_dir())
                .join("sync/profile/library.bin")
        )
        .unwrap(),
        b"records"
    );
    for entry in [entry, &manifest] {
        assert_eq!(entry.id, id);
        assert_eq!(entry.display_name, NAME);
        assert_eq!(entry.settings.rotation, RotationPref::Cw90);
    }
    assert_eq!(
        fs::read(entry.save_dir(root).join("nested/progress.dat")).unwrap(),
        PROGRESS
    );
    let (saved_at, mut reader) = snapshot_slot::open(&snapshot_slot::path_for(root, entry))
        .unwrap()
        .unwrap();
    let mut contents = Vec::new();
    reader.read_to_end(&mut contents).unwrap();
    assert_eq!(saved_at, timestamp);
    assert_eq!(contents, SNAPSHOT);
    library
}

// The first open may replay an undo journal. The second must see the same
// installation without needing any recovery work.
fn reopen_twice(root: &Path, entry: &GameEntry, timestamp: u64, catalogue: &[u8]) -> Library {
    let reopen = || {
        let library = assert_user_state(root, &entry.id, timestamp);
        assert_eq!(library.games().len(), 1);
        assert_eq!(fs::read(root.join("library.json")).unwrap(), catalogue);
        assert!(!root.join(transaction::JOURNAL).try_exists().unwrap());
        assert_eq!(fs::read_dir(root.join("games")).unwrap().count(), 1);
        library
    };
    drop(reopen());
    reopen()
}

#[test]
fn direct_reimports_keep_game_state_and_reject_incomplete_archives() {
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("game.exe");
    let bytes = arm_exe(&exe);
    let cab = temp.path().join("game.cab");
    write_cab(&cab, &bytes);
    let rar = temp.path().join("game.rar");
    write_rar(&rar, &bytes);

    for source in [&exe, &cab, &rar] {
        let root = temp.path().join(source.extension().unwrap());
        let mut library = Library::open(&root).unwrap();
        let entry = library.import_any(source).unwrap().clone();
        let timestamp = write_user_state(&mut library, &entry);
        let mut replacement = bytes.clone();
        replacement.push(0x42);
        match source.extension().unwrap().to_str().unwrap() {
            "exe" => fs::write(source, &replacement).unwrap(),
            "cab" => write_cab(source, &replacement),
            "rar" => write_rar(source, &replacement),
            _ => unreachable!(),
        }

        let updated = library.import_any(source).unwrap().clone();
        assert_eq!(updated.id, entry.id);
        assert_eq!(updated.relative_dir(), entry.relative_dir());
        assert_eq!(updated.executable, entry.executable);
        assert_eq!(
            fs::read(updated.executable_path(&root)).unwrap(),
            replacement
        );
        assert_user_state(&root, &entry.id, timestamp);

        fs::write(source, b"incomplete download").unwrap();
        assert!(library.import_any(source).is_err());
        assert_eq!(
            fs::read(updated.executable_path(&root)).unwrap(),
            replacement
        );
        assert_user_state(&root, &entry.id, timestamp);
    }
}

#[test]
fn prepared_reimport_uses_the_slot_written_after_preparation() {
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("game.exe");
    let bytes = arm_exe(&exe);
    let root = temp.path().join("library");
    let mut library = Library::open(&root).unwrap();
    let entry = library.import_exe(&exe).unwrap().clone();
    let pending = library.prepare_import(&exe).unwrap();
    assert_eq!(pending.updates().len(), 1);
    let timestamp = write_user_state(&mut library, &entry);
    let updated = library.apply_prepared_import(pending, true).unwrap();
    assert_eq!(updated[0].id, entry.id);
    assert_eq!(fs::read(entry.executable_path(&root)).unwrap(), bytes);
    assert_user_state(&root, &entry.id, timestamp);
}

#[test]
fn failed_catalogue_publication_rolls_back_import_and_allows_retry() {
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("game.exe");
    let original = arm_exe(&exe);
    let root = temp.path().join("library");
    let mut library = Library::open(&root).unwrap();
    let entry = library.import_exe(&exe).unwrap().clone();
    let timestamp = write_user_state(&mut library, &entry);
    let catalogue = fs::read(root.join("library.json")).unwrap();
    let directory = root.join(entry.relative_dir());
    let manifest = fs::read(directory.join("game.json")).unwrap();

    let mut replacement = original.clone();
    replacement.push(0x42);
    fs::write(&exe, &replacement).unwrap();
    let pending = library.prepare_import(&exe).unwrap();
    let next = pending.entries[0].clone();
    let staged = pending.staging.path().join(next.relative_dir());
    let result = library.publish_staged_imports_with(
        pending.staging,
        vec![(next, staged, Some(entry.clone()))],
        None,
        |_, _| {
            assert_eq!(fs::read(entry.executable_path(&root)).unwrap(), replacement);
            Err(io::Error::other("simulated catalogue publication failure").into())
        },
    );
    assert!(matches!(result, Err(LibraryError::Io(_))));
    assert_eq!(fs::read(directory.join("game.json")).unwrap(), manifest);
    assert_eq!(fs::read(root.join("library.json")).unwrap(), catalogue);
    assert_eq!(fs::read(entry.executable_path(&root)).unwrap(), original);
    assert_eq!(library.get(&entry.id).unwrap().display_name, NAME);
    drop(library);
    let mut library = reopen_twice(&root, &entry, timestamp, &catalogue);

    let pending = library.prepare_import(&exe).unwrap();
    library.apply_prepared_import(pending, true).unwrap();
    assert_eq!(fs::read(entry.executable_path(&root)).unwrap(), replacement);
    assert_user_state(&root, &entry.id, timestamp);
}

#[test]
fn profile_settings_do_not_republish_a_stale_catalogue() {
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("game.exe");
    arm_exe(&exe);
    let root = temp.path().join("library");
    let mut standard = Library::open(&root).unwrap();
    let id = standard.import_exe(&exe).unwrap().id.clone();
    let mut deck = Library::open_with_profile(&root, LauncherProfile::SteamDeck).unwrap();

    standard.rename_game(&id, NAME).unwrap();
    let catalogue = fs::read(root.join("library.json")).unwrap();
    deck.config_mut().fullscreen = true;
    deck.save_config().unwrap();
    deck.save().unwrap();
    assert_eq!(fs::read(root.join("library.json")).unwrap(), catalogue);
    let reopened = Library::open_with_profile(&root, LauncherProfile::SteamDeck).unwrap();
    assert!(reopened.config().fullscreen);
    assert_eq!(reopened.get(&id).unwrap().display_name, NAME);

    deck.get_mut(&id).unwrap().display_name = "stale name".into();
    assert!(matches!(deck.save(), Err(LibraryError::CatalogueChanged)));
    assert_eq!(fs::read(root.join("library.json")).unwrap(), catalogue);
}

#[test]
fn concurrent_catalogue_edits_conflict_before_touching_manifests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let mut library = Library::open(&root).unwrap();
    for name in ["first", "second"] {
        let exe = temp.path().join(format!("{name}.exe"));
        arm_exe(&exe);
        library.import_exe(exe).unwrap();
    }

    let start = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let writers = ["first", "second"].map(|id| {
            let start = &start;
            let mut handle = library.clone();
            scope.spawn(move || {
                start.wait();
                handle.rename_game(id, NAME)
            })
        });
        writers.map(|writer| writer.join().unwrap())
    });
    let [first, second] = results;
    let retry_id = match (first, second) {
        (Ok(()), Err(LibraryError::CatalogueChanged)) => "second",
        (Err(LibraryError::CatalogueChanged), Ok(())) => "first",
        results => panic!("expected one published edit and one conflict, got {results:?}"),
    };
    let mut reopened = Library::open(&root).unwrap();
    for entry in reopened.games() {
        let manifest: GameEntry = serde_json::from_slice(
            &fs::read(root.join(entry.relative_dir()).join("game.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest.display_name, entry.display_name);
        assert_eq!(entry.display_name == NAME, entry.id != retry_id);
    }
    reopened.rename_game(retry_id, NAME).unwrap();
    assert!(Library::open(&root)
        .unwrap()
        .games()
        .iter()
        .all(|game| game.display_name == NAME));
}

#[test]
fn damaged_catalogue_is_retained_and_config_save_does_not_replace_it() {
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("game.exe");
    arm_exe(&exe);
    let root = temp.path().join("library");
    let mut library = Library::open(&root).unwrap();
    let entry = library.import_exe(&exe).unwrap().clone();
    let catalogue = root.join("library.json");
    let damaged = b"{ incomplete";
    fs::write(&catalogue, damaged).unwrap();

    assert!(matches!(
        Library::open(&root),
        Err(LibraryError::InvalidCatalogue { .. })
    ));
    library.config_mut().fullscreen = true;
    library.save_config().unwrap();
    assert!(matches!(
        library.rename_game(&entry.id, NAME),
        Err(LibraryError::InvalidCatalogue { .. })
    ));
    assert_eq!(fs::read(catalogue).unwrap(), damaged);
    assert!(entry.executable_path(&root).is_file());
}

#[test]
fn replacing_a_damaged_catalogue_from_backup_keeps_the_lock_out_of_the_archive() {
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("game.exe");
    arm_exe(&exe);
    let root = temp.path().join("library");
    let mut library = Library::open(&root).unwrap();
    let entry = library.import_exe(&exe).unwrap().clone();
    let timestamp = write_user_state(&mut library, &entry);
    let archive = temp.path().join("backup.zip");
    backup::save(&root, &archive).unwrap();

    let mut zip = zip::ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
    assert!(zip.by_name(CATALOGUE_LOCK_FILE).is_err());
    drop(zip);
    fs::write(root.join("library.json"), b"{ incomplete").unwrap();
    assert!(Library::open(&root).is_err());

    backup::restore(&root, &archive, backup::RestoreMode::Replace).unwrap();
    assert_user_state(&root, &entry.id, timestamp);
}

#[test]
fn reimport_retains_an_explicit_launch_choice_while_it_exists() {
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("game.exe");
    let bytes = arm_exe(&exe);
    let zip = temp.path().join("game.zip");
    let write_archive = |include_alternate: bool| {
        let mut archive = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        archive
            .start_file("game.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(&bytes).unwrap();
        archive.write_all(&[0x42]).unwrap();
        if include_alternate {
            archive
                .start_file("alternate.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(&bytes).unwrap();
        }
        archive.finish().unwrap();
    };
    write_archive(true);
    let root = temp.path().join("library");
    let mut library = Library::open(&root).unwrap();
    let id = library.import_zip(&zip).unwrap().id.clone();
    let alternate = Path::new("extracted/alternate.exe");
    library.switch_launch_executable(&id, alternate).unwrap();

    let updated = library.import_zip(&zip).unwrap();
    assert_eq!(updated.executable, alternate);
    assert!(updated.settings.import_executable_selected);

    write_archive(false);
    let updated = library.import_zip(&zip).unwrap();
    assert_eq!(updated.executable, Path::new("extracted/game.exe"));
    assert!(!updated.settings.import_executable_selected);
}

#[test]
fn same_profile_merges_disjoint_changes_and_rejects_divergent_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = Library::open(dir.path()).unwrap();
    let mut second = first.clone();
    first.config_mut().fullscreen = true;
    first.config_mut().frame_rate_limit = FrameRateLimit::Fps30;
    first.save_config().unwrap();
    second.config_mut().gpu_renderer = false;
    second.save_config().unwrap();

    second.config_mut().frame_rate_limit = FrameRateLimit::Fps20;
    second.config_mut().log_unimplemented_apis = true;
    assert!(matches!(
        second.save_config(),
        Err(LibraryError::ConfigChanged(key)) if key == "frame_rate_limit"
    ));

    let saved = Library::open(dir.path()).unwrap();
    assert!(saved.config().fullscreen);
    assert!(!saved.config().gpu_renderer);
    assert_eq!(saved.config().frame_rate_limit, FrameRateLimit::Fps30);
    assert_eq!(
        saved.config().log_unimplemented_apis,
        LauncherConfig::default().log_unimplemented_apis
    );
}

#[test]
fn frontend_config_edits_use_the_original_view_even_across_handles() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = Library::open(dir.path()).unwrap();
    let original = serde_json::to_value(first.config()).unwrap();
    let mut draft = first.config().clone();
    draft.fullscreen = true;
    first.config_mut().gpu_renderer = false;
    first.save_config().unwrap();

    let fresh = Library::open(dir.path()).unwrap();
    fresh.save_config_changes(&original, &draft).unwrap();
    let saved = Library::open(dir.path()).unwrap();
    assert!(saved.config().fullscreen);
    assert!(!saved.config().gpu_renderer);
}

#[test]
fn public_mutation_updates_the_catalogue_and_game_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("game.exe");
    arm_exe(&exe);
    let root = dir.path().join("library");
    let mut library = Library::open(&root).unwrap();
    let entry = library.import_exe(exe).unwrap().clone();
    let timestamp = write_user_state(&mut library, &entry);
    let edited = library.get_mut(&entry.id).unwrap();
    edited.settings.rotation = RotationPref::Cw90;
    edited.display_name = "Temporary name".into();
    library.save().unwrap();
    let manifest = root.join(entry.relative_dir()).join("game.json");
    let disk: GameEntry = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
    assert_eq!(disk.display_name, "Temporary name");
    library.get_mut(&entry.id).unwrap().display_name = NAME.into();
    library.save().unwrap();
    assert_user_state(&root, &entry.id, timestamp);
}

#[test]
fn interrupted_publication_restores_installation_and_metadata_on_open() {
    const CHILD: &str = "POCKETHLE_TEST_INTERRUPTED_CATALOGUE";
    if let Some(value) = std::env::var_os(CHILD) {
        let root = PathBuf::from(value);
        let source = root.parent().unwrap().join("game.exe");
        let mut library = Library::open(&root).unwrap();
        let pending = library.prepare_import(&source).unwrap();
        let new = pending.entries()[0].clone();
        let previous = library.get(&new.id).unwrap().clone();
        let staged = pending.staging.path().join(new.relative_dir());
        let _ = library.publish_staged_imports_with(
            pending.staging,
            vec![(new, staged, Some(previous))],
            None,
            |library, next| {
                library.write_catalogue(next).unwrap();
                // Simulate process termination after replacing the catalogue
                // and before the commit marker is removed.
                std::process::exit(83);
            },
        );
        panic!("child did not reach the interruption point");
    }

    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("game.exe");
    let original = arm_exe(&exe);
    let root = dir.path().join("library");
    let mut library = Library::open(&root).unwrap();
    let entry = library.import_exe(&exe).unwrap().clone();
    let timestamp = write_user_state(&mut library, &entry);
    let original_catalogue = fs::read(root.join("library.json")).unwrap();
    let mut replacement = original.clone();
    replacement.push(42);
    fs::write(&exe, &replacement).unwrap();

    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "persistence_tests::interrupted_publication_restores_installation_and_metadata_on_open",
        ])
        .env(CHILD, &root)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(83));
    assert_eq!(fs::read(entry.executable_path(&root)).unwrap(), replacement);
    drop(library);
    let mut library = reopen_twice(&root, &entry, timestamp, &original_catalogue);
    assert_eq!(fs::read(entry.executable_path(&root)).unwrap(), original);
    let pending = library.prepare_import(&exe).unwrap();
    library.apply_prepared_import(pending, true).unwrap();
    assert_eq!(fs::read(entry.executable_path(&root)).unwrap(), replacement);
    assert_user_state(&root, &entry.id, timestamp);
}

#[test]
fn mixed_collection_recovers_at_every_move_boundary_and_retries() {
    // One replacement (backup + install) and one new installation. Stop
    // before any rename, between each pair, and just before catalogue write.
    for completed in 0..=3 {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let mut library = Library::open(&root).unwrap();
        let original = tests::update_fixture(temp.path(), b"old");
        let old = library.import_zip(original).unwrap().clone();
        let archive = tests::collection_fixture(temp.path());
        let pending = library.prepare_import(&archive).unwrap();
        let timestamp = write_user_state(&mut library, &old);
        let catalogue = fs::read(root.join("library.json")).unwrap();
        let manifest = root.join(old.relative_dir()).join("game.json");
        let before = fs::read(&manifest).unwrap();
        let new = pending
            .entries()
            .iter()
            .find(|e| e.id != old.id)
            .unwrap()
            .clone();
        let stage = pending.staging.path();
        let mut moves = Vec::new();
        for (index, entry) in pending.entries().iter().enumerate() {
            if entry.id == old.id {
                moves.push((
                    root.join(old.relative_dir()),
                    stage.join(format!("backup-{index}")),
                ));
            }
            moves.push((
                stage.join(entry.relative_dir()),
                root.join(entry.relative_dir()),
            ));
        }
        assert_eq!(moves.len(), 3);
        {
            let _lock = library.lock_current_catalogue().unwrap();
            let undo =
                transaction::Undo::new(&root, Some(stage), &moves, &[root.join("library.json")])
                    .unwrap();
            undo.begin(&root).unwrap();
            let _ = pending.staging.keep();
            for (from, to) in moves.iter().take(completed) {
                fs::rename(from, to).unwrap();
            }
        }
        drop(library);
        assert!(root.join(transaction::JOURNAL).is_file());
        let mut library = reopen_twice(&root, &old, timestamp, &catalogue);
        assert_eq!(fs::read(&manifest).unwrap(), before);
        assert_eq!(
            fs::read(old.extracted_dir(&root).join("data.bin")).unwrap(),
            b"old"
        );
        assert!(!root.join(new.relative_dir()).try_exists().unwrap());

        let retry = library.prepare_import(&archive).unwrap();
        assert_eq!(retry.updates().len(), 1);
        assert_eq!(retry.updates()[0].id, old.id);
        library.apply_prepared_import(retry, true).unwrap();
        let installed = assert_user_state(&root, &old.id, timestamp);
        assert_eq!(installed.games().len(), 2);
        for (id, payload) in [
            (&old.id, b"new".as_slice()),
            (&new.id, b"colors".as_slice()),
        ] {
            let game = installed.get(id).unwrap();
            assert_eq!(
                fs::read(game.extracted_dir(&root).join("data.bin")).unwrap(),
                payload
            );
        }
        assert!(!root.join(transaction::JOURNAL).try_exists().unwrap());
    }
}

#[test]
fn recovery_after_only_the_backup_move_restores_a_removed_game() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("game.exe");
    arm_exe(&exe);
    let root = dir.path().join("library");
    let mut library = Library::open(&root).unwrap();
    let entry = library.import_exe(exe).unwrap().clone();
    let timestamp = write_user_state(&mut library, &entry);

    let staging = tempfile::Builder::new()
        .prefix(".remove-game-")
        .tempdir_in(root.join("games"))
        .unwrap();
    let original = root.join(entry.relative_dir());
    let saved = staging.path().join("backup-removed");
    let undo = transaction::Undo::new(
        &root,
        Some(staging.path()),
        &[(original.clone(), saved.clone())],
        &[root.join("library.json")],
    )
    .unwrap();
    undo.begin(&root).unwrap();
    let staging = staging.keep();
    fs::rename(&original, &saved).unwrap();
    assert!(!original.exists());
    assert_user_state(&root, &entry.id, timestamp);
    assert!(!staging.exists());
    assert_user_state(&root, &entry.id, timestamp);
}
