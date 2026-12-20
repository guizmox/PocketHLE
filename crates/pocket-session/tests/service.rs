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
        let base = PathBuf::from(std::env::var("POCKETHLE_TEST_IMAGES")?);
        let root = base.join(format!("ce{version}")).canonicalize()?;
        let tmp = std::env::temp_dir().join(format!("sync-{}-{version}", std::process::id()));
        std::fs::create_dir(&tmp)?;
        let image = Arc::new(WindowsCeImage::load(
            &root,
            (version, if version == 4 { 20 } else { 0 }, 0),
        )?);
        let mut emu = Emulator::with_unicorn_cpu()?;
        emu.set_windows_ce_image(image.clone())?;
        emu.set_screen_size(640, 480);
        emu.load_pe(root.join("Windows/explorer.exe"))?;
        let state = &mut emu.process_mut().unwrap().state;
        image.configure_device(state, &tmp)?;
        let env = Environment::new(image.clone());
        let focus = Arc::new(AtomicU32::new(1));
        let dock = Dock::default();
        let lease = dock.attach(env.attach_services(
            Device::capture(state, Some(image)).with_library(&tmp, "device"),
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
            if !enabled && start.elapsed().as_millis() > 600 {
                enabled = true;
                dock.update(Some(Command::Enable));
            }
            env.drain(1, s, &focus).unwrap();
            env.publish(1, s, &focus, |frame| {
                rendered |= focus.load(Ordering::Acquire) != 1 && frame.image == [640, 480];
                Ok(())
            })
            .unwrap();
            if focus.load(Ordering::Acquire) != 1 {
                visible.get_or_insert_with(Instant::now);
            }
            if let Some(since) = visible {
                let status = dock.status();
                if !sent && status.connected && !status.busy {
                    dock.update(Some(Command::Send(upload.clone(), r"\sample.txt".into())));
                    sent = true;
                }
                // These ROM fixtures use the same centered dialog in 640x480.
                // A transfer changes the dock message, so a new merge is observable.
                if sent && !requested && !status.busy && since.elapsed().as_secs() >= 6 {
                    assert_eq!(status.message, "Transferred 14 bytes");
                    requested = true;
                    click(264, 309);
                }
                if requested && status.message.ends_with("0 conflicts") {
                    synced = true;
                }
                if synced && !clicked && since.elapsed().as_secs() >= 10 {
                    clicked = true;
                    click(360, 307);
                }
                if clicked && !status.connected && focus.load(Ordering::Acquire) == 1 {
                    return FrameAction::Stop;
                }
            }
            if start.elapsed().as_secs() > 22 {
                FrameAction::Stop
            } else {
                FrameAction::Continue
            }
        })?;
        let status = dock.status();
        assert!(
            rendered && clicked && !status.connected && focus.load(Ordering::Acquire) == 1,
            "CE{version} sync={synced}, {}",
            status.message
        );
        drop(lease);
        std::fs::remove_dir_all(tmp)?;
    }
    Ok(())
}
