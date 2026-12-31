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
    assert!(extract(&bytes, &mut budget, &mut out).is_err());
    assert!(out.is_empty());
    let mut budget = padded.len() + cab.len();
    extract(&bytes, &mut budget, &mut out).unwrap();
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
