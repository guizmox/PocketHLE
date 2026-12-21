#![cfg(feature = "unicorn")]
use pocket_core::{
    activesync::{Command, Device, Dock},
    ce_image::WindowsCeImage,
    Emulator,
};
use std::{path::PathBuf, sync::Arc};

#[test]
#[ignore = "Requires extracted CE4 and CE6 ROMs under POCKETHLE_TEST_IMAGES"]
fn native_rapi_file_roundtrip() -> anyhow::Result<()> {
    let library = tempfile::tempdir()?;
    let mut ids = Vec::new();
    for version in [4, 6] {
        let root = PathBuf::from(std::env::var("POCKETHLE_TEST_IMAGES")?)
            .join(format!("ce{version}"))
            .canonicalize()?;
        let image = Arc::new(WindowsCeImage::load(
            &root,
            (version, if version == 4 { 20 } else { 0 }, 0),
        )?);
        let mut emu = Emulator::with_unicorn_cpu()?;
        emu.set_windows_ce_image(image.clone())?;
        emu.load_pe(root.join("Windows/explorer.exe"))?;
        let tmp = tempfile::tempdir()?;
        let state = &mut emu.process_mut().unwrap().state;
        image.configure_device(state, tmp.path())?;

        let mut client = Device::capture(state, Some(image.clone())).connect()?;
        let path = r"\transfer.bin";
        let bytes = vec![42; 40001];

        client.create(path, &bytes)?;
        assert!(client.create(path, b"duplicate").is_err());
        assert!(client.read(path, 1024).is_err());
        assert_eq!(client.read(path, bytes.len())?, bytes);
        drop(client);
        if version == 4 {
            let flash = tmp.path().join("flash");
            std::fs::create_dir_all(&flash)?;
            state.vfs.mount_save_dir(r"\Flash Disk", &flash);
            let mut shell = Device::capture(state, None).connect()?;
            shell.create(r"\Flash Disk\sample.bin", &bytes)?;
            assert_eq!(std::fs::read(flash.join("sample.bin"))?, bytes);
        }
        let dock = Dock::default();
        let lease = dock.attach(
            Device::capture(state, Some(image))
                .with_library(library.path(), &format!("ce{version}")),
        )?;
        if version == 4 {
            let file = library.path().join("input.vcf");
            std::fs::write(
                &file,
                "BEGIN:VCARD\nUID:one\nFN:Alice\nTEL:123\nEND:VCARD\n",
            )?;
            assert!(run(&dock, Command::Import(file)).starts_with("Imported"));
        }
        let expected = usize::from(version == 4);
        for _ in 0..2 {
            let msg = run(&dock, Command::Enable);
            assert!(
                msg.ends_with(&format!("{expected} records · 0 conflicts")),
                "CE{version} {msg}"
            );
            assert_eq!(state.cedb.snapshot()?.records.len(), expected);
            assert_eq!(run(&dock, Command::Disable), "Disconnected");
        }
        let id = state
            .registry
            .value(
                r"HKLM\Software\Microsoft\Windows CE Services\Partners\P1",
                "PId",
            )
            .unwrap();
        assert!(!ids.contains(&id));
        ids.push(id);
        drop(lease);
        println!("CE{version} native read/write and pairing passed");
    }
    Ok(())
}

fn load_shell(overlay: &std::path::Path) -> anyhow::Result<Emulator> {
    let root = PathBuf::from(std::env::var("POCKETHLE_TEST_IMAGES")?)
        .join("gtshell")
        .canonicalize()?;
    let mut emu = Emulator::with_unicorn_cpu()?;
    emu.set_gizmondo_platform_identity();
    emu.load_pe(root.join("Flash Disk2/GTShell.exe"))?;
    let state = &mut emu.process_mut().unwrap().state;
    for folder in ["Windows", "Flash Disk", "Flash Disk2"] {
        let upper = overlay.join(folder);
        std::fs::create_dir_all(&upper)?;
        let guest = format!("\\{folder}");
        state
            .vfs
            .mount_read_only_filesystem(&guest, root.join(folder));
        state.vfs.mount_filesystem(&guest, upper);
    }
    state.cedb.path = Some(overlay.join("contacts.json"));
    Ok(emu)
}

#[test]
#[ignore = "Requires GTShell and Windows/rapisrv.exe under POCKETHLE_TEST_IMAGES/gtshell"]
fn shell_file_channel() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut emu = load_shell(tmp.path())?;
    let state = &mut emu.process_mut().unwrap().state;
    let dock = Dock::default();
    let root = tmp.path().join("sync");
    std::fs::write(&root, b"not a directory")?;
    let lease = dock.attach(Device::capture(state, None).with_library(tmp.path(), "shell"))?;
    let run = |cmd| run(&dock, cmd);
    assert!(run(Command::Enable).starts_with("Transfer error:"));
    assert!(!dock.status().connected && !dock.active());
    assert_eq!(dock.status().partner, None);
    std::fs::remove_file(root)?;
    let guest = r"\Flash Disk\transfer.dat";
    let input = tmp.path().join("input");
    let output = tmp.path().join("output");
    let data: Vec<_> = (0..=255u8).cycle().take(40001).collect();
    std::fs::write(&input, &data)?;
    let msg = run(Command::Enable);
    assert!(msg.starts_with("Connected"), "{msg}");
    let first_sync = dock.status().counts.last_sync_ms;
    assert!(first_sync.is_some());
    assert!(dock.active());
    assert!(tmp.path().join("sync").is_dir());
    assert_eq!(dock.status().profile.as_deref(), Some("shell"));
    assert!(dock.status().partner.is_some());
    assert!(dock.list("/../").is_err());
    assert!(dock
        .list("/")?
        .iter()
        .any(|(name, _, dir)| *dir && name.eq_ignore_ascii_case("Windows")));
    assert_eq!(
        run(Command::Send(input, guest.into())),
        "Transferred 40001 bytes"
    );
    assert_eq!(run(Command::Disable), "Disconnected");
    assert_eq!(dock.status().counts.last_sync_ms, first_sync);
    assert!(!dock.active());
    assert!(dock.list("/").is_err());
    assert_eq!(dock.status().counts.remote, [Some(0); 4]);
    let msg = run(Command::Enable);
    assert!(msg.starts_with("Connected"), "{msg}");
    assert_eq!(
        run(Command::Receive(output.clone(), guest.into())),
        "Transferred 40001 bytes"
    );
    assert_eq!(std::fs::read(output)?, data);
    for (name,data) in [
        ("test.vcf","BEGIN:VCARD\nVERSION:3.0\nUID:1\nFN:Alice\nTEL:123\nEND:VCARD\n"),
        ("test.ics","BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:2\nDTSTART:20261221T130000Z\nDTEND:20261221T140000Z\nSUMMARY:Dinner\nEND:VEVENT\nBEGIN:VTODO\nUID:3\nSUMMARY:Call\nEND:VTODO\nEND:VCALENDAR\n"),
        ("test.eml","From: user@example.org\nMessage-ID: <4>\n\nTest"),
    ]{
        let file=tmp.path().join(name);
        std::fs::write(&file,data)?;
        assert_eq!(dock.update_for_profile("shell", Command::Import(file)), "Working…");
        let msg = wait_for_dock(&dock);
        assert!(msg.ends_with("0 conflicts"), "{msg}");
    }
    assert_eq!(dock.status().counts.local, Some([1; 4]));
    assert_eq!(dock.status().counts.remote, [Some(1); 4]);
    assert!(dock
        .list("/Flash Disk")?
        .iter()
        .any(|(name, size, dir)| !dir
            && name.eq_ignore_ascii_case("transfer.dat")
            && *size == 40001));
    use pocket_core::kernel::cedb::GIVEN_NAME;
    state.cedb.update(|db| {
        assert_eq!(db.records.len(), 1);
        db.records
            .values_mut()
            .next()?
            .insert(GIVEN_NAME, "Bob".encode_utf16().collect());
        Some(())
    })?;
    let msg = run(Command::Sync);
    assert!(msg.contains("4 records · 0 conflicts"), "{msg}");
    let out = tmp.path().join("out.vcf");
    assert_eq!(run(Command::Export(out.clone())), "Exported 1 items");
    assert!(std::fs::read_to_string(out)?.contains("FN:Bob"));
    use pocket_core::kernel::cedb::generic::Value;
    state
        .cedb
        .generic
        .update(&mut state.vfs, [0; 16], |v| {
            for (name, prop, value) in [
                (
                    "Appointments Database",
                    0x37001f,
                    Value::Text("Lunch".encode_utf16().collect()),
                ),
                ("Tasks Database", 0x410f0002, Value::I16(1)),
                (
                    r"\PMAILDB",
                    0xa001f,
                    Value::Text("Client edit".encode_utf16().collect()),
                ),
            ] {
                let db = v.databases.values_mut().find(|d| d.name == name).unwrap();
                let row = db
                    .records
                    .values_mut()
                    .find(|r| r.contains_key(&prop))
                    .unwrap();
                row.insert(prop, value);
            }
            Ok(())
        })
        .unwrap();
    let msg = run(Command::Sync);
    assert!(msg.ends_with("0 conflicts"), "{msg}");
    let out = tmp.path().join("out.ics");
    assert_eq!(run(Command::Export(out.clone())), "Exported 2 items");
    let cal = std::fs::read_to_string(out)?;
    assert!(
        cal.contains("SUMMARY:Lunch") && cal.contains("STATUS:COMPLETED"),
        "{cal}"
    );
    let out = tmp.path().join("out.eml");
    assert_eq!(run(Command::Export(out.clone())), "Exported 1 items");
    assert!(std::fs::read_to_string(out)?.contains("Client edit"));
    let archive = tmp.path().join("library.zip");
    assert_eq!(
        run(Command::Export(archive.clone())),
        "Exported 4 items and library database"
    );
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?)?;
    assert_eq!(zip.len(), 5);
    for (folder, expected) in [
        ("Contacts/", "FN:Bob"),
        ("Calendar/", "SUMMARY:Lunch"),
        ("Tasks/", "STATUS:COMPLETED"),
        ("Inbox/", "Client edit"),
    ] {
        let index = zip
            .file_names()
            .position(|name| name.is_ok_and(|s| s.starts_with(folder)))
            .unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut zip.by_index(index)?, &mut text)?;
        assert!(text.contains(expected));
    }
    drop(zip);
    state.cedb.update(|db| {
        db.records
            .values_mut()
            .next()?
            .insert(GIVEN_NAME, "Claire".encode_utf16().collect());
        Some(())
    })?;
    let file = tmp.path().join("edit.vcf");
    std::fs::write(&file, "BEGIN:VCARD\nUID:1\nFN:David\nTEL:123\nEND:VCARD\n")?;
    let result = run(Command::Import(file));
    assert!(result.ends_with("1 conflicts"), "{result}");
    assert_eq!(
        state.cedb.snapshot()?.records.values().next().unwrap()[&GIVEN_NAME],
        "Claire".encode_utf16().collect::<Vec<_>>()
    );
    state
        .cedb
        .generic
        .update(&mut state.vfs, [0; 16], |volume| {
            for name in ["Appointments Database", "Tasks Database"] {
                let db = volume
                    .databases
                    .values_mut()
                    .find(|db| db.name == name)
                    .unwrap();
                assert_eq!(db.records.len(), 1);
                db.records.clear();
            }
            Ok(())
        })
        .unwrap();
    let last_sync = dock.status().counts.last_sync_ms;
    assert!(run(Command::Sync).ends_with("1 conflicts"));
    assert_eq!(dock.status().counts.last_sync_ms, last_sync);
    assert_eq!(dock.status().counts.local, Some([1, 0, 0, 1]));
    assert_eq!(
        dock.status().counts.remote,
        [Some(1), Some(0), Some(0), Some(1)]
    );
    drop(lease);
    assert!(!dock.active());
    assert!(dock.list("/").is_err());
    assert_eq!(dock.status().counts.remote, [None; 4]);
    // A second instance of the same ROM has its own VFS and no shared records.
    let overlay = tempfile::tempdir()?;
    let mut second = load_shell(overlay.path())?;
    let second_state = &mut second.process_mut().unwrap().state;
    let other =
        dock.attach(Device::capture(second_state, None).with_library(tmp.path(), "other"))?;
    let stale = Command::Import(tmp.path().join("test.vcf"));
    assert!(dock
        .update_for_profile("shell", stale)
        .contains("image changed"));
    let export = tmp.path().join("other.vcf");
    assert!(run(Command::Export(export.clone())).contains("No matching records"));
    assert!(!export.exists());
    assert_eq!(dock.status().counts.local, Some([0; 4]));
    assert_eq!(dock.status().counts.last_sync_ms, None);
    let msg = run(Command::Enable);
    assert!(msg.ends_with("0 records · 0 conflicts"), "{msg}");
    assert_eq!(dock.status().counts.remote, [Some(0); 4]);
    let card = overlay.path().join("second.vcf");
    std::fs::write(&card, "BEGIN:VCARD\nUID:1\nFN:Other\nTEL:456\nEND:VCARD\n")?;
    assert!(run(Command::Import(card)).ends_with("1 records · 0 conflicts"));
    drop(other);
    let _restored = dock.attach(
        Device::capture(state, None)
            .after_restore(true)
            .with_library(tmp.path(), "shell"),
    )?;
    assert!(run(Command::Enable).starts_with("Connected after restore"));
    assert_eq!(dock.status().counts.last_sync_ms, last_sync);
    let original = tmp.path().join("original.vcf");
    assert_eq!(run(Command::Export(original.clone())), "Exported 1 items");
    let contact = std::fs::read_to_string(original)?;
    assert!(contact.contains("FN:David") && !contact.contains("FN:Other"));
    assert_eq!(run(Command::Disable), "Disconnected");
    Ok(())
}
fn run(dock: &Dock, cmd: Command) -> String {
    dock.update(Some(cmd));
    wait_for_dock(dock)
}

fn wait_for_dock(dock: &Dock) -> String {
    let mut status = dock.update(None);
    let start = std::time::Instant::now();
    while status == "Working…" {
        assert!(start.elapsed().as_secs() < 15);
        std::thread::sleep(std::time::Duration::from_millis(5));
        status = dock.update(None);
    }
    status
}

#[test]
#[ignore = "Requires CE 2.11 under POCKETHLE_TEST_IMAGES/ce2"]
fn legacy_rapi_roundtrip() -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::var("POCKETHLE_TEST_IMAGES")?)
        .join("ce2")
        .canonicalize()?;
    let image = Arc::new(WindowsCeImage::load(&root, (2, 11, 0))?);
    let mut emu = Emulator::with_unicorn_cpu()?;
    emu.set_windows_ce_image(image.clone())?;
    emu.load_pe(root.join("Windows/explorer.exe"))?;
    let tmp = tempfile::tempdir()?;
    let state = &mut emu.process_mut().unwrap().state;
    image.configure_device(state, tmp.path())?;
    let dock = Dock::default();
    let library = tempfile::tempdir()?;
    let _lease = dock.attach(
        Device::capture(state, Some(image))
            .with_library(library.path(), "legacy")
            .with_views(|| Box::new(|_| Ok(()))),
    )?;
    let msg = run(&dock, Command::Enable);
    assert!(dock.status().connected, "{msg}");
    assert!(dock.status().partner.is_some());
    let from = library.path().join("input.bin");
    let to = library.path().join("output.bin");
    let bytes = vec![42; 40001];
    std::fs::write(&from, &bytes)?;
    let path = r"\transfer.bin";
    assert_eq!(
        run(&dock, Command::Send(from, path.into())),
        "Transferred 40001 bytes"
    );
    assert_eq!(
        run(&dock, Command::Receive(to.clone(), path.into())),
        "Transferred 40001 bytes"
    );
    assert_eq!(std::fs::read(to)?, bytes);
    assert_eq!(run(&dock, Command::Disable), "Disconnected");
    Ok(())
}

#[test]
#[ignore = "Requires GTShell and Windows/rapisrv.exe under POCKETHLE_TEST_IMAGES/gtshell"]
fn contacts_survive_late_guest_changes_and_restart() -> anyhow::Result<()> {
    use pocket_core::kernel::cedb::{GIVEN_NAME, MOBILE_NUMBER, SORT_NAME};
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("batch.vcf");
    let cards = (1..=3)
        .map(|i| {
            format!("BEGIN:VCARD\nVERSION:3.0\nFN:Local {i}\nTEL;TYPE=CELL:123{i}\nEND:VCARD\n")
        })
        .collect::<String>();
    std::fs::write(&input, &cards)?;
    let dock = Dock::default();
    let last_sync;
    {
        let mut emu = load_shell(tmp.path())?;
        let state = &mut emu.process_mut().unwrap().state;
        let _lease = dock.attach(Device::capture(state, None).with_library(tmp.path(), "shell"))?;
        let stale = Command::ImportVcards(cards.clone());
        assert!(dock
            .update_for_profile("previous", stale)
            .contains("image changed"));
        let first = cards.split_inclusive("END:VCARD").next().unwrap();
        assert_eq!(
            dock.update_for_profile("shell", Command::ImportVcards(first.to_owned())),
            "Working…"
        );
        assert!(wait_for_dock(&dock).starts_with("Imported 1 locally"));
        assert_eq!(dock.status().counts.local, Some([1, 0, 0, 0]));
        assert!(state.cedb.snapshot()?.records.is_empty());
        assert!(run(&dock, Command::Enable).starts_with("Connected"));
        assert_eq!(state.cedb.snapshot()?.records.len(), 1);
        let malformed = format!("{cards}BEGIN:VCARD\nFN:Incomplete");
        assert!(run(&dock, Command::ImportVcards(malformed)).contains("incomplete"));
        assert_eq!(dock.status().counts.local, Some([1, 0, 0, 0]));
        assert_eq!(state.cedb.snapshot()?.records.len(), 1);
        // The same contacts from memory and a file must share identities.
        for command in [
            Command::ImportVcards(cards.clone()),
            Command::Import(input),
            Command::ImportVcards(cards),
        ] {
            let msg = run(&dock, command);
            assert!(msg.ends_with("3 records · 0 conflicts"), "{msg}");
            assert_eq!(state.cedb.snapshot()?.records.len(), 3);
            assert_eq!(dock.status().counts.remote[0], Some(3));
        }
        last_sync = dock.status().counts.last_sync_ms;
        state.cedb.update(|db| {
            db.next_oid += 1;
            let name: Vec<_> = "Guest".encode_utf16().collect();
            db.records.insert(
                db.next_oid,
                [
                    (GIVEN_NAME, name.clone()),
                    (SORT_NAME, name),
                    (MOBILE_NUMBER, "456".encode_utf16().collect()),
                ]
                .into(),
            );
            Some(())
        })?;
        let start = std::time::Instant::now();
        while dock.status().counts.remote[0] != Some(4) {
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(dock.status().counts.local, Some([3, 0, 0, 0]));
        assert_eq!(dock.status().counts.last_sync_ms, last_sync);
    }
    let mut emu = load_shell(tmp.path())?;
    let state = &mut emu.process_mut().unwrap().state;
    let _lease = dock.attach(
        Device::capture(state, None)
            .with_library(tmp.path(), "shell")
            .after_restore(true),
    )?;
    assert!(run(&dock, Command::Enable).starts_with("Connected after restore"));
    let counts = dock.status().counts;
    assert_eq!(counts.local, Some([3, 0, 0, 0]));
    assert_eq!(counts.remote[0], Some(4));
    assert_eq!(counts.last_sync_ms, last_sync);
    for _ in 0..2 {
        let msg = run(&dock, Command::Sync);
        assert!(msg.ends_with("4 records · 0 conflicts"), "{msg}");
        assert_eq!(dock.status().counts.local, Some([4, 0, 0, 0]));
        assert_eq!(dock.status().counts.remote[0], Some(4));
    }
    let out = tmp.path().join("all.vcf");
    assert_eq!(run(&dock, Command::Export(out.clone())), "Exported 4 items");
    assert!(std::fs::read_to_string(out)?.contains("FN:Guest"));
    Ok(())
}

#[test]
#[ignore = "Requires GTShell and Windows/rapisrv.exe under POCKETHLE_TEST_IMAGES/gtshell"]
fn interrupted_exchange_keeps_committed_contacts_and_retries_failed_reads() -> anyhow::Result<()> {
    use pocket_core::kernel::cedb::GIVEN_NAME;
    let tmp = tempfile::tempdir()?;
    let mut emu = load_shell(tmp.path())?;
    let state = &mut emu.process_mut().unwrap().state;
    let dock = Dock::default();
    let _lease = dock.attach(Device::capture(state, None).with_library(tmp.path(), "device"))?;
    let run = |cmd| run(&dock, cmd);
    assert!(run(Command::Enable).starts_with("Connected"));
    let last = dock.status().counts.last_sync_ms;
    state.cedb.update(|db| {
        db.next_oid = 2;
        db.records
            .insert(2, [(GIVEN_NAME, "Device".encode_utf16().collect())].into());
        Some(())
    })?;
    let volume = tmp.path().join("Windows/PocketHLE-System.cedb.json");
    std::fs::write(&volume, b"invalid")?;
    let status = run(Command::Sync);
    assert!(status.contains("CE object store error"), "{status}");
    assert!(dock.status().connected);
    let counts = dock.status().counts;
    assert_eq!(counts.last_sync_ms, last);
    assert_eq!(counts.local, Some([1, 0, 0, 0]));
    assert_eq!(counts.remote, [Some(1), None, None, None]);
    std::fs::remove_file(volume)?;
    let status = run(Command::Sync);
    assert!(status.ends_with("1 records · 0 conflicts"), "{status}");
    let path = tmp.path().join("contacts.json");
    let bytes = std::fs::read(&path)?;
    std::fs::write(&path, b"invalid")?;
    assert!(run(Command::Sync).contains("error"));
    assert_eq!(
        dock.status().counts.remote,
        [None, Some(0), Some(0), Some(0)]
    );
    std::fs::write(path, bytes)?;
    let start = std::time::Instant::now();
    while dock.status().counts.remote[0] != Some(1) {
        assert!(start.elapsed().as_secs() < 5);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

#[test]
#[ignore = "Requires the GTShell ROM under POCKETHLE_TEST_IMAGES/gtshell"]
fn missing_library_reuses_the_guest_partnership() -> anyhow::Result<()> {
    use pocket_core::kernel::{
        cedb::{GIVEN_NAME, MOBILE_NUMBER},
        registry::RegistryValue::{Dword, Sz},
    };
    let tmp = tempfile::tempdir()?;
    let mut emu = load_shell(tmp.path())?;
    let state = &mut emu.process_mut().unwrap().state;
    state.cedb.update(|db| {
        for n in 1..=8 {
            let oid = db.alloc_oid()?;
            db.records.insert(
                oid,
                [
                    (GIVEN_NAME, format!("Contact {n}").encode_utf16().collect()),
                    (MOBILE_NUMBER, format!("123{n}").encode_utf16().collect()),
                ]
                .into(),
            );
        }
        Some(())
    })?;
    let original = state.cedb.snapshot()?.records;
    let dock = Dock::default();
    let _lease = dock.attach(Device::capture(state, None).with_library(tmp.path(), "shell"))?;
    let enable = || {
        let msg = run(&dock, Command::Enable);
        assert!(msg.ends_with("8 records · 0 conflicts"), "{msg}");
        assert_eq!(dock.status().counts.local, Some([8, 0, 0, 0]));
        dock.status().partner.unwrap()
    };
    let first = enable();
    assert_eq!(run(&dock, Command::Disable), "Disconnected");
    let other = r"HKLM\Software\Microsoft\Windows CE Services\Partners\P2";
    let other_id = if first == 42 { 43 } else { 42 };
    assert!(state.registry.create_key(other));
    assert!(state.registry.set_value(other, "PId", Dword(other_id)));
    assert!(state
        .registry
        .set_value(other, "PName", Sz("Other PC".into())));
    for _ in 0..2 {
        std::fs::remove_dir_all(tmp.path().join("sync"))?;
        assert_eq!(enable(), first);
        assert_eq!(run(&dock, Command::Disable), "Disconnected");
        assert_eq!(state.registry.value(other, "PId"), Some(Dword(other_id)));
        assert_eq!(
            state.registry.value(other, "PName"),
            Some(Sz("Other PC".into()))
        );
        assert_eq!(state.cedb.snapshot()?.records, original);
    }
    // Older builds could leave two PocketHLE slots after a host reset.
    let partners = r"HKLM\Software\Microsoft\Windows CE Services\Partners";
    assert!(state
        .registry
        .set_value(other, "PName", Sz("PocketHLE".into())));
    assert!(state.registry.set_value(partners, "PCur", Dword(2)));
    std::fs::remove_dir_all(tmp.path().join("sync"))?;
    assert_eq!(enable(), other_id);
    assert_eq!(dock.status().counts.remote[0], Some(8));
    assert_eq!(state.cedb.snapshot()?.records, original);
    Ok(())
}
