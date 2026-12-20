#![cfg(feature = "snapshots")]
use pocket_core::{
    activesync::{Command, Device, Dock},
    ce_image::WindowsCeImage,
    kernel::{FrameAction, InputEvent, KernelState},
    Emulator,
};
use pocket_session::ce::Environment;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Instant,
};

#[test]
#[ignore = "Requires CE3, CE4 and CE6 ROMs under POCKETHLE_TEST_IMAGES"]
fn native_sync_and_disconnect_from_explorer() -> anyhow::Result<()> {
    for version in [3, 4, 6] {
        exercise(Some(version))?;
    }
    Ok(())
}

#[test]
#[ignore = "Requires a GTShell filesystem under POCKETHLE_TEST_IMAGES"]
fn native_sync_over_direct_presentation() -> anyhow::Result<()> {
    exercise(None)
}

fn exercise(version: Option<u32>) -> anyhow::Result<()> {
    let base = PathBuf::from(std::env::var("POCKETHLE_TEST_IMAGES")?);
    let name = version.map_or_else(|| "gtshell".into(), |v| format!("ce{v}"));
    let root = base.join(&name).canonicalize()?;
    let tmp = std::env::temp_dir().join(format!("sync-{}-{name}", std::process::id()));
    std::fs::create_dir(&tmp)?;
    let mut emu = Emulator::with_unicorn_cpu()?;
    let (env, image, size, destination) = if let Some(version) = version {
        let image = Arc::new(WindowsCeImage::load(
            &root,
            (version, if version == 4 { 20 } else { 0 }, 0),
        )?);

        emu.set_windows_ce_image(image.clone())?;
        emu.set_screen_size(640, 480);
        emu.load_pe(root.join("Windows/explorer.exe"))?;
        let state = &mut emu.process_mut().unwrap().state;
        image.configure_device(state, &tmp)?;
        (
            Environment::new(image.clone()),
            Some(image),
            [640, 480],
            r"\sample.txt",
        )
    } else {
        emu.set_gizmondo_platform_identity();
        emu.set_screen_size(320, 240);
        emu.load_pe(root.join("Flash Disk2/GTShell.exe"))?;
        emu.set_module_path(r"\Flash Disk2\GTShell.exe");
        emu.set_default_dir(r"\Flash Disk2\");
        let state = &mut emu.process_mut().unwrap().state;
        for folder in ["Windows", "Flash Disk", "Flash Disk2", "SD Card"] {
            let upper = tmp.join(folder);
            std::fs::create_dir(&upper)?;
            let guest = format!("\\{folder}");
            if root.join(folder).exists() {
                state
                    .vfs
                    .mount_read_only_filesystem(&guest, root.join(folder));
            }
            state.vfs.mount_filesystem(&guest, upper);
        }
        state.cedb.path = Some(tmp.join("contacts.json"));
        (
            Environment::default(),
            None,
            [320, 240],
            r"\Flash Disk\sample.txt",
        )
    };
    let state = &mut emu.process_mut().unwrap().state;
    let direct = image.is_none();
    assert_eq!(env.active_for(1, state), !direct);
    let focus = Arc::new(AtomicU32::new(1));
    let dock = Dock::default();
    let lease = dock.attach(env.attach_services(
        Device::capture(state, image).with_library(&tmp, "device"),
        focus.clone(),
    ))?;
    let start = Instant::now();
    let mut enabled = false;
    let mut visible = None;
    let mut sent = false;
    let mut requested = false;
    let mut synced = false;
    let mut clicked = false;
    let mut rendered = false;
    let mut uncovered = false;
    let click = |x, y| {
        env.input(
            &mut [
                InputEvent::PointerDown { x, y },
                InputEvent::PointerUp { x, y },
            ]
            .into(),
            &focus,
        )
        .unwrap();
    };
    let upload = tmp.join("sample.txt");
    std::fs::write(&upload, b"local transfer")?;
    emu.max_slices = 0;
    emu.set_synthetic_message_budget(0);
    emu.run_with_hook(&mut |s: &mut KernelState| {
        if !enabled && start.elapsed().as_millis() > if direct { 3800 } else { 600 } {
            enabled = true;
            dock.update(Some(Command::Enable));
        }
        if start.elapsed().as_secs() > 25 {
            return FrameAction::Stop;
        }
        if !env.active_for(1, s) {
            if clicked && !dock.status().connected {
                return FrameAction::Stop;
            }
            return FrameAction::Continue;
        }
        env.drain(1, s, &focus).unwrap();
        env.publish(1, s, &focus, |frame| {
            rendered |= focus.load(Ordering::Acquire) != 1 && frame.image == size;
            uncovered |= clicked && focus.load(Ordering::Acquire) == 1 && frame.image == size;
            Ok(())
        })
        .unwrap();
        if focus.load(Ordering::Acquire) != 1 {
            visible.get_or_insert_with(Instant::now);
        }
        if let Some(since) = visible {
            let status = dock.status();
            if !sent && status.connected && !status.busy {
                dock.update(Some(Command::Send(upload.clone(), destination.into())));
                sent = true;
            }
            // The English ROM dialogs use the same button offsets from the center.
            // A transfer changes the dock message, so a new merge is observable.
            if sent && !requested && !status.busy && since.elapsed().as_secs() >= 6 {
                assert!(s.dock_link.get().unwrap().connected());
                assert_eq!(status.message, "Transferred 14 bytes");
                if direct {
                    use pocket_core::kernel::cedb::{GIVEN_NAME, MOBILE_NUMBER, SORT_NAME};
                    // Create a device-only contact after the initial exchange.
                    s.cedb
                        .update(|db| {
                            db.next_oid = db.next_oid.max(1) + 1;
                            let name: Vec<_> = "Guest contact".encode_utf16().collect();
                            db.records.insert(
                                db.next_oid,
                                [
                                    (GIVEN_NAME, name.clone()),
                                    (SORT_NAME, name),
                                    (MOBILE_NUMBER, "12345".encode_utf16().collect()),
                                ]
                                .into(),
                            );
                            Some(())
                        })
                        .unwrap();
                }
                requested = true;
                click((size[0] / 2 - 56) as u16, (size[1] / 2 + 69) as u16);
            }
            if requested && status.message.ends_with("0 conflicts") {
                synced = true;
            }
            if synced && !clicked && since.elapsed().as_secs() >= 10 {
                clicked = true;
                click((size[0] / 2 + 40) as u16, (size[1] / 2 + 67) as u16);
            }
            if clicked && !status.connected && focus.load(Ordering::Acquire) == 1 {
                return FrameAction::Stop;
            }
        }
        FrameAction::Continue
    })?;
    let status = dock.status();
    let state = &emu.process().unwrap().state;
    assert!(!state.dock_link.get().unwrap().connected());
    if direct {
        assert!(uncovered && !env.active_for(1, state));
    }
    assert!(
        rendered && clicked && !status.connected && focus.load(Ordering::Acquire) == 1,
        "{name} sync={synced}, {}",
        status.message
    );
    if direct {
        assert_eq!(status.counts.local, Some([1, 0, 0, 0]));
        let output = tmp.join("contacts.vcf");
        dock.update(Some(Command::Export(output.clone())));
        let start = Instant::now();
        while dock.status().busy {
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let card = std::fs::read_to_string(output)?;
        assert!(card.contains("FN:Guest contact") && card.contains("TEL;TYPE=CELL:12345"));
    }
    drop(lease);
    std::fs::remove_dir_all(tmp)?;
    Ok(())
}
