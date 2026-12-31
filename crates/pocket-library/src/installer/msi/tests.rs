use super::*;
use crate::installer;
use crate::tests::{write_stub_pe, write_test_cab};
use crate::{ImportReview, Library, LibraryError};
use std::fs;
use std::io::Write;
use std::path::Path;

fn package(streams: &[(&str, &[u8])]) -> Vec<u8> {
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.set_storage_clsid("/", "000c1084-0000-0000-c000-000000000046".parse().unwrap())
        .unwrap();
    for (name, data) in streams {
        file.create_stream(name).unwrap().write_all(data).unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

fn mobile(root: &Path, name: &str) -> Vec<u8> {
    let exe = root.join("game.exe");
    write_stub_pe(&exe, pocket_pe::machine::ARM, 0x0102);
    let xml = format!(
        r#"<wap-provisioningdoc><parm name="AppName" value="{name}" /></wap-provisioningdoc>"#
    );
    let cab = root.join("mobile.cab");
    write_test_cab(
        &cab,
        &[
            ("_setup.xml", xml.as_bytes()),
            ("game.exe", &fs::read(exe).unwrap()),
        ],
    );
    fs::read(cab).unwrap()
}

#[test]
fn cabinet_stream_uses_the_same_identity_as_a_direct_import() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cab = mobile(root, "Racer");
    let path = root.join("renamed.bin");
    fs::write(
        &path,
        package(&[("Data", &cab), ("Duplicate", &cab), ("Other", b"unrelated")]),
    )
    .unwrap();
    let mut library = Library::open(root.join("library")).unwrap();
    let pending = library.prepare_import(path).unwrap();
    assert_eq!(pending.next_review(), ImportReview::Ready);
    assert!(library.games().is_empty());
    let games = library.apply_prepared_import(pending, false).unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].display_name, "Racer");
    let again = library.prepare_import(root.join("mobile.cab")).unwrap();
    assert_eq!(again.updates()[0].id, games[0].id);
}

#[test]
fn file_keys_and_named_cabinets_share_the_same_review() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let alpha = mobile(root, "Alpha");
    let beta = mobile(root, "Beta");
    let wrapper = root.join("wrapper.cab");
    write_test_cab(
        &wrapper,
        &[
            ("Readme", b"notes"),
            ("alpha.cab", &alpha),
            ("_B123", &beta),
        ],
    );
    let path = root.join("bundle.MSI");
    fs::write(&path, package(&[("Disk1", &fs::read(wrapper).unwrap())])).unwrap();
    let mut library = Library::open(root.join("library")).unwrap();
    let mut pending = library.prepare_import(&path).unwrap();
    assert_eq!(pending.next_review(), ImportReview::Cabinet);
    assert_eq!(pending.cabinet_choices().len(), 2);
    let index = pending
        .cabinet_choices()
        .iter()
        .find(|c| c.name == "_B123")
        .unwrap()
        .index;
    pending.choose_cabinet(index).unwrap();
    assert!(library.games().is_empty());
    let games = library.apply_prepared_import(pending, false).unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].display_name, "Beta");
}

#[test]
fn unrelated_compound_document_cannot_publish_a_cabinet() {
    let dir = tempfile::tempdir().unwrap();
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_stream("Data")
        .unwrap()
        .write_all(&mobile(dir.path(), "Unrelated"))
        .unwrap();
    file.flush().unwrap();
    let data = file.into_inner().into_inner();
    assert!(installer::extract(&data)
        .unwrap_err()
        .contains("not a Windows Installer"));
}

#[test]
fn malformed_or_empty_packages_leave_the_library_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = Library::open(root.join("library")).unwrap();
    let path = root.join("game.msi");
    let cab = mobile(root, "Valid");
    for bytes in [
        b"not an installer".to_vec(),
        installer::COMPOUND_MAGIC.to_vec(),
        package(&[("External", b"external.cab")]),
        package(&[("\u{4840}Table", &cab)]),
        package(&[("A", &cab), ("B", b"MSCF")]),
    ] {
        fs::write(&path, bytes).unwrap();
        assert!(matches!(
            library.prepare_import(&path),
            Err(LibraryError::InvalidInstaller { .. })
        ));
        assert!(library.games().is_empty());
        assert_eq!(
            fs::read_dir(library.root().join("games")).unwrap().count(),
            0
        );
    }
}

#[test]
fn read_limits_apply_before_copying_and_short_reads_fail() {
    let mut budget = 36;
    assert!(read_cabinet(&b"data"[..], u64::MAX, &mut budget)
        .unwrap()
        .is_none());
    assert!(read_cabinet(&b"MSCF"[..], 37, &mut budget).is_err());
    assert_eq!(budget, 36);
    assert!(read_cabinet(&b"MSCF"[..], 36, &mut budget).is_err());
    let mut data = [0; 36];
    data[..4].copy_from_slice(b"MSCF");
    let mut budget = 36;
    assert_eq!(
        read_cabinet(data.as_slice(), 36, &mut budget)
            .unwrap()
            .unwrap(),
        data
    );
    assert_eq!(budget, 0);
}

#[test]
fn stream_labels_decode_packed_pairs_and_single_characters() {
    assert_eq!(stream_name("\u{414a}\u{483f}"), "Ab_");
    assert_eq!(stream_name("Data1.cab"), "Data1.cab");
}

fn single_component() -> (Vec<u8>, usize) {
    let dir = tempfile::tempdir().unwrap();
    let wrapper = dir.path().join("wrapper.cab");
    write_test_cab(&wrapper, &[("File", b"data")]);
    let bytes = fs::read(wrapper).unwrap();
    // CFHEADER.coffFiles points to the first CFFILE (size, folder offset).
    let first = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
    (bytes, first)
}

#[test]
fn component_scan_accounts_for_the_actual_folder_offset_before_opening() {
    let (mut bytes, first) = single_component();
    let offset = installer::LIMIT as u32 + 1;
    bytes[first + 4..first + 8].copy_from_slice(&offset.to_le_bytes());
    let mut archive = cab::Cabinet::new(Cursor::new(bytes.as_slice())).unwrap();
    let mut budget = installer::LIMIT;
    assert_eq!(
        component_cabinets(&mut archive, &mut budget).unwrap_err(),
        "MSI cabinet scan exceeds size limit"
    );
    assert_eq!(budget, installer::LIMIT);
}

#[test]
fn cabinet_seeks_accept_eof_and_reject_offsets_past_the_folder() {
    let (mut bytes, first) = single_component();
    bytes[first..first + 4].copy_from_slice(&0u32.to_le_bytes());
    for offset in [4u32, 5] {
        bytes[first + 4..first + 8].copy_from_slice(&offset.to_le_bytes());
        let mut archive = cab::Cabinet::new(Cursor::new(bytes.as_slice())).unwrap();
        let result = archive.read_file("File");
        if offset == 4 {
            assert!(result.is_ok());
        } else {
            assert_eq!(
                result.err().unwrap().kind(),
                std::io::ErrorKind::InvalidData
            );
        }
    }
}

#[test]
fn stored_block_length_is_checked_even_without_a_checksum() {
    let (mut bytes, _) = single_component();
    // This fixture has a 36-byte CFHEADER and a single CFFOLDER.
    let block = u32::from_le_bytes(bytes[36..40].try_into().unwrap()) as usize;
    bytes[block..block + 4].fill(0);
    bytes[block + 6..block + 8].copy_from_slice(&5u16.to_le_bytes());
    let mut archive = cab::Cabinet::new(Cursor::new(bytes.as_slice())).unwrap();
    let error = archive.read_file("File").err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn over_limit_components_abort_instead_of_returning_partial_choices() {
    let dir = tempfile::tempdir().unwrap();
    let wrapper = dir.path().join("wrapper.cab");
    let names: Vec<_> = (0..=MAX_COMPONENTS).map(|i| format!("File{i}")).collect();
    let members: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), b"data".as_slice()))
        .collect();
    write_test_cab(&wrapper, &members);
    let bytes = fs::read(wrapper).unwrap();
    // Ordinary desktop cabinets do not use the MSI component scanner.
    assert_eq!(installer::extract(&bytes).unwrap().unwrap()[0].bytes, bytes);
    let data = package(&[("Data1", &bytes)]);
    assert!(installer::extract(&data)
        .unwrap_err()
        .contains("Too many MSI cabinet components"));
}

#[test]
fn large_streams_use_the_shared_decoding_budget() {
    let dir = tempfile::tempdir().unwrap();
    let cab = mobile(dir.path(), "Sample");
    let mut padded = cab.clone();
    padded.resize(8192, 0);
    let bytes = package(&[("Payload", &padded)]);
    let mut out = Vec::new();
    let mut budget = padded.len() + cab.len() - 1;
    assert!(extract(&bytes, 0, "package", &mut budget, &mut out).is_err());
    assert!(out.is_empty());
    let mut budget = padded.len() + cab.len();
    extract(&bytes, 0, "package", &mut budget, &mut out).unwrap();
    assert_eq!(budget, 0);
    assert_eq!(out[0].bytes, cab);
}

#[test]
fn duplicate_component_keys_do_not_hide_a_second_member() {
    let dir = tempfile::tempdir().unwrap();
    let wrapper = dir.path().join("wrapper.cab");
    write_test_cab(&wrapper, &[("File1", b"first"), ("File1", b"second")]);
    let data = package(&[("Data1", &fs::read(wrapper).unwrap())]);
    assert!(installer::extract(&data)
        .unwrap_err()
        .contains("Duplicate MSI component key"));
}

fn zipped(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, data) in entries {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn nested_variants_require_a_choice_and_cancel_preserves_saves() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let alpha = mobile(root, "Alpha");
    let beta = mobile(root, "Beta");
    let gamma = mobile(root, "Gamma");
    let inner = zipped(&[("setup.msi", &package(&[("Data", &gamma)]))]);
    let path = root.join("bundle.zip");
    fs::write(
        &path,
        zipped(&[
            ("one/game.cab", &alpha),
            ("two/game.cab", &beta),
            ("renamed.bin", &alpha),
            ("nested.zip", &inner),
            ("notes.txt", b"Distribution"),
        ]),
    )
    .unwrap();
    let mut library = Library::open(root.join("library")).unwrap();
    assert!(library.import_zip_entries(&path).is_err());
    assert!(library.games().is_empty());
    let mut pending = library.prepare_import(&path).unwrap();
    assert_eq!(pending.next_review(), ImportReview::Cabinet);
    assert_eq!(pending.cabinet_choices().len(), 3);
    assert!(pending
        .cabinet_choices()
        .iter()
        .any(|c| c.name == "nested.zip/setup.msi/Data"));
    let first = &pending.cabinet_choices()[0];
    let failed_index = first.index;
    fs::remove_file(&first.path).unwrap();
    assert!(pending.choose_cabinet(failed_index).is_err());
    assert_eq!(pending.next_review(), ImportReview::Cabinet);
    assert!(pending.entries().is_empty());
    let beta_index = pending
        .cabinet_choices()
        .iter()
        .find(|c| c.name == "two/game.cab")
        .unwrap()
        .index;
    pending.choose_cabinet(beta_index).unwrap();
    let games = library.apply_prepared_import(pending, false).unwrap();
    assert_eq!(games[0].display_name, "Beta");
    let saves = games[0].save_dir(library.root());
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("progress"), b"keep").unwrap();
    let mut update = library.prepare_import(&path).unwrap();
    update.choose_cabinet(beta_index).unwrap();
    assert_eq!(update.next_review(), ImportReview::Update);
    drop(update);
    assert_eq!(fs::read(saves.join("progress")).unwrap(), b"keep");
    assert_eq!(
        fs::read_dir(library.root().join("games")).unwrap().count(),
        1
    );
}

#[test]
fn rar_recognizes_an_extensionless_msi_and_ignores_a_document() {
    use rars::{rar15_40, ArchiveVersion, FeatureSet};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let data = package(&[("Data", &mobile(root, "Racer"))]);
    let doc = cfb::CompoundFile::create(Cursor::new(Vec::new()))
        .unwrap()
        .into_inner()
        .into_inner();
    let files = [
        (b"setup.bin".as_slice(), data),
        (b"readme.doc".as_slice(), doc),
    ];
    let entries: Vec<_> = files
        .iter()
        .map(|(name, data)| rar15_40::StoredEntry {
            name,
            data,
            file_time: 0,
            file_attr: 0x20,
            host_os: 3,
            password: None,
            file_comment: None,
        })
        .collect();
    let bytes = rar15_40::write_stored_archive(
        &entries,
        rar15_40::WriterOptions::new(ArchiveVersion::Rar15, FeatureSet::store_only()),
    )
    .unwrap();
    let source = root.join("bundle.rar");
    fs::write(&source, bytes).unwrap();
    let mut library = Library::open(root.join("library")).unwrap();
    assert_eq!(library.import_rar(&source).unwrap().display_name, "Racer");
}

#[test]
fn malformed_siblings_and_excess_depth_abort_the_entire_import() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = Library::open(root.join("library")).unwrap();
    let alpha = mobile(root, "Alpha");
    let mut nested = package(&[("Data", &alpha)]);
    for _ in 1..installer::DEPTH {
        nested = zipped(&[("next.zip", &nested)]);
    }
    let path = root.join("bundle.zip");
    for (bad, expected) in [
        (package(&[("Other", b"none")]), "no embedded"),
        (nested, "nesting limit"),
        (b"MSCF".to_vec(), "Truncated cabinet"),
        (b"PK\x03\x04".to_vec(), "Invalid nested ZIP"),
        (
            zipped(&[("broken.msi", b"invalid")]),
            "Invalid Windows Installer signature",
        ),
    ] {
        fs::write(&path, zipped(&[("good.bin", &alpha), ("late.bin", &bad)])).unwrap();
        let err = library.prepare_import(&path).err().unwrap();
        assert!(err.to_string().contains(expected), "{err}");
        assert_eq!(
            fs::read_dir(library.root().join("games")).unwrap().count(),
            0
        );
    }
}

#[test]
fn portable_game_takes_priority_over_unrelated_cabinets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let exe = root.join("game.exe");
    write_stub_pe(&exe, pocket_pe::machine::ARM, 0x0102);
    let path = root.join("portable.zip");
    fs::write(
        &path,
        zipped(&[("data.cab", b"MSCF"), ("game.exe", &fs::read(exe).unwrap())]),
    )
    .unwrap();
    let library = Library::open(root.join("library")).unwrap();
    let pending = library.prepare_import(path).unwrap();
    assert!(pending.cabinet_choices().is_empty());
    assert!(pending.entries()[0].executable.ends_with("game.exe"));
}
