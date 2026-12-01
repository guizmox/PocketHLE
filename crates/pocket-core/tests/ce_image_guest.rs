#![cfg(feature = "unicorn")]
use anyhow::Context as _;
use pocket_core::{
    ce_image::WindowsCeImage,
    kernel::{FrameAction, FrameHook, KernelState},
    Emulator,
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
struct Boot {
    until: Instant,
    window: bool,
    checkpoint: Option<Result<Vec<u8>, String>>,
}
impl FrameHook for Boot {
    fn on_frame(&mut self, state: &mut KernelState) -> FrameAction {
        self.window |= !state.window_rects.is_empty();
        if self.checkpoint.is_some() {
            FrameAction::Stop
        } else {
            FrameAction::Continue
        }
    }
    fn checkpoint_requested(&mut self) -> bool {
        Instant::now() >= self.until && self.checkpoint.is_none()
    }
    fn on_checkpoint(
        &mut self,
        cpu: &mut dyn pocket_core::cpu::Cpu,
        process: &mut pocket_core::kernel::Process,
        point: pocket_core::kernel::ResumePoint,
    ) {
        self.checkpoint = Some(
            (|| {
                let saved = pocket_core::SessionSnapshot::capture(cpu, process, point)?;
                let mut bytes = Vec::new();
                saved.write(&mut bytes)?;
                Ok::<_, anyhow::Error>(bytes)
            })()
            .map_err(|error| format!("{error:#}")),
        );
    }
}
#[test]
#[ignore = "requires an original extracted ARM CE6 filesystem in POCKETHLE_CE_IMAGE"]
fn original_explorer_starts_with_a_fresh_device() -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::var("POCKETHLE_CE_IMAGE")?);
    let image = Arc::new(WindowsCeImage::load(&root, (6, 0, 0))?);
    let data = tempfile::tempdir()?;
    let mut emu = Emulator::with_unicorn_cpu()?;
    if let Some(path) = std::env::var_os("POCKETHLE_CE_TRACE") {
        emu.set_trace_sink(Box::new(std::io::BufWriter::new(std::fs::File::create(
            path,
        )?)));
    }
    emu.set_windows_ce_image(image.clone())?;
    emu.load_pe(root.join("Windows/explorer.exe"))?;
    emu.set_screen_size(640, 480);
    emu.set_module_path("\\Windows\\explorer.exe");
    emu.set_default_dir("\\Windows\\");
    emu.set_synthetic_message_budget(0);
    emu.max_slices = 0;
    image.configure_device(&mut emu.process_mut().unwrap().state, data.path())?;
    let mut boot = Boot {
        until: Instant::now() + Duration::from_secs(10),
        window: false,
        checkpoint: None,
    };
    let result = emu.run_with_hook(&mut boot);
    let s = &mut emu.process_mut().unwrap().state;
    eprintln!(
        "exit={:?} windows={:?}",
        s.process_exit_code, s.window_classes
    );
    if let Some(path) = std::env::var_os("POCKETHLE_CE_FRAME") {
        std::fs::write(
            path,
            s.presentation_framebuffer()
                .map_err(anyhow::Error::msg)?
                .snapshot_presentation_ppm(),
        )?;
    }
    result?;
    anyhow::ensure!(
        boot.window && s.process_exit_code.is_none(),
        "Original Explorer did not remain running"
    );
    anyhow::ensure!(
        s.shell_registration.desktop.is_some() && s.shell_registration.taskbar.is_some(),
        "Explorer did not register its desktop and taskbar"
    );
    let bytes = boot
        .checkpoint
        .take()
        .context("CE snapshot was not captured")?
        .map_err(anyhow::Error::msg)?;
    drop(emu);
    let mut emu = Emulator::with_unicorn_cpu()?;
    emu.set_windows_ce_image(image.clone())?;
    emu.load_pe(root.join("Windows/explorer.exe"))?;
    image.configure_device(&mut emu.process_mut().unwrap().state, data.path())?;
    let restored = emu.restore_snapshot(pocket_core::SessionSnapshot::read(bytes.as_slice())?)?;
    let until = Instant::now() + Duration::from_secs(2);
    emu.run_restored(restored, &mut |_state: &mut KernelState| {
        if Instant::now() >= until {
            FrameAction::Stop
        } else {
            FrameAction::Continue
        }
    })?;
    anyhow::ensure!(
        emu.process().unwrap().state.process_exit_code.is_none(),
        "Restored Explorer exited"
    );
    Ok(())
}
