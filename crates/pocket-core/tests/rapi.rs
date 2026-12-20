#![cfg(feature = "unicorn")]
use pocket_core::{activesync::Device, ce_image::WindowsCeImage, Emulator};
use std::{path::PathBuf, sync::Arc};

#[test]
#[ignore = "Requires extracted CE4 and CE6 ROMs under POCKETHLE_TEST_IMAGES"]
fn native_rapi_file_roundtrip() -> anyhow::Result<()> {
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

        let mut client = Device::capture(state, Some(image)).connect()?;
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
        println!("CE{version} native read/write passed");
    }
    Ok(())
}

#[test]
#[ignore = "Requires GTShell and Windows/rapisrv.exe under POCKETHLE_TEST_IMAGES/gtshell"]
fn shell_file_channel() -> anyhow::Result<()> {
    use pocket_core::activesync::{Command, Dock};
    let root = PathBuf::from(std::env::var("POCKETHLE_TEST_IMAGES")?)
        .join("gtshell")
        .canonicalize()?;
    let tmp = tempfile::tempdir()?;
    let mut emu = Emulator::with_unicorn_cpu()?;
    emu.set_gizmondo_platform_identity();
    emu.load_pe(root.join("Flash Disk2/GTShell.exe"))?;
    let state = &mut emu.process_mut().unwrap().state;
    for folder in ["Windows", "Flash Disk", "Flash Disk2"] {
        let upper = tmp.path().join(folder);
        std::fs::create_dir(&upper)?;
        let guest = format!("\\{folder}");
        state
            .vfs
            .mount_read_only_filesystem(&guest, root.join(folder));
        state.vfs.mount_filesystem(&guest, upper);
    }
    let dock = Dock::default();
    let lease = dock.attach(Device::capture(state, None))?;
    let run = |cmd| {
        let mut status = dock.update(Some(cmd));
        let start = std::time::Instant::now();
        while status == "Working…" {
            assert!(start.elapsed().as_secs() < 15);
            std::thread::sleep(std::time::Duration::from_millis(5));
            status = dock.update(None);
        }
        status
    };
    let guest = r"\Flash Disk\transfer.dat";
    let input = tmp.path().join("input");
    let output = tmp.path().join("output");
    let data: Vec<_> = (0..=255u8).cycle().take(40001).collect();
    std::fs::write(&input, &data)?;
    assert_eq!(run(Command::Enable), "RAPI file channel ready");
    assert!(dock.active());
    assert_eq!(
        run(Command::Send(input, guest.into())),
        "Transferred 40001 bytes"
    );
    assert_eq!(run(Command::Disable), "Disconnected");
    assert!(!dock.active());
    assert_eq!(run(Command::Enable), "RAPI file channel ready");
    assert_eq!(
        run(Command::Receive(output.clone(), guest.into())),
        "Transferred 40001 bytes"
    );
    assert_eq!(std::fs::read(output)?, data);
    drop(lease);
    assert!(!dock.active());
    Ok(())
}
