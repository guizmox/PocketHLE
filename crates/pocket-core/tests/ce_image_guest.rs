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
    open_start: bool,
    start_pressed: Option<Instant>,
    start_released: bool,
    menu_ready: bool,
    started: Instant,
    cascade: bool,
    cascade_requested: bool,
}
impl FrameHook for Boot {
    fn on_frame(&mut self, state: &mut KernelState) -> FrameAction {
        if self.checkpoint.is_some() {
            return FrameAction::Stop;
        }
        self.window |= !state.window_rects.is_empty();
        if self.open_start && state.shell_registration.taskbar.is_some() {
            match self.start_pressed {
                None if Instant::now() + Duration::from_secs(2) >= self.until => {
                    state
                        .pending_input
                        .push_back(pocket_core::kernel::InputEvent::PointerDown { x: 10, y: 470 });
                    let now = Instant::now();
                    self.start_pressed = Some(now);
                    self.until = now + Duration::from_secs(4);
                }
                Some(at) if !self.start_released && at.elapsed() >= Duration::from_millis(150) => {
                    state
                        .pending_input
                        .push_back(pocket_core::kernel::InputEvent::PointerUp { x: 10, y: 470 });
                    self.start_released = true;
                }
                _ => {}
            }
        }
        if self.open_start
            && self
                .start_pressed
                .is_some_and(|at| at.elapsed() < Duration::from_secs(60))
            && (!state.pending_input.is_empty()
                || state
                    .gdi
                    .shell_menus
                    .tracking
                    .as_ref()
                    .is_some_and(|t| t.callback || t.drawing.paints.iter().any(|p| !p.ready)))
        {
            self.until = Instant::now() + Duration::from_secs(2);
        }
        if self.cascade
            && !self.cascade_requested
            && self.start_released
            && state.pending_input.is_empty()
            && state
                .gdi
                .shell_menus
                .tracking
                .as_ref()
                .is_some_and(|t| !t.callback && t.drawing.paints.iter().all(|p| p.ready))
        {
            let layouts = state.gdi.shell_menus.popup_layouts(
                state.framebuffer.width as i32,
                state.framebuffer.height as i32,
                &state.menu_items,
            );
            if let Some(layout) = layouts.first() {
                if let Some((_, r)) = layout.rows.iter().find(|(row, _)| {
                    state
                        .menu_items
                        .get(&layout.menu)
                        .and_then(|v| v.get(*row))
                        .is_some_and(|i| i.submenu != 0)
                }) {
                    state
                        .pending_input
                        .push_back(pocket_core::kernel::InputEvent::PointerMove {
                            x: ((r[0] + r[2]) / 2) as u16,
                            y: ((r[1] + r[3]) / 2) as u16,
                        });
                    self.cascade_requested = true;
                    self.until = Instant::now() + Duration::from_secs(4);
                }
            }
        }
        self.menu_ready = self.start_released
            && state.pending_input.is_empty()
            && state
                .gdi
                .shell_menus
                .tracking
                .as_ref()
                .is_some_and(|t| !t.callback && t.drawing.paints.iter().all(|p| p.ready));
        if self.checkpoint.is_some() {
            FrameAction::Stop
        } else {
            FrameAction::Continue
        }
    }
    fn checkpoint_requested(&mut self) -> bool {
        self.checkpoint.is_none()
            && if self.open_start {
                (self.menu_ready && Instant::now() >= self.until)
                    || self.started.elapsed() > Duration::from_secs(60)
            } else {
                Instant::now() >= self.until
            }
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
#[ignore = "Requires extracted CE4 and CE6 ROMs under POCKETHLE_TEST_IMAGES"]
fn image_socket_and_bluetooth_ordinals() -> anyhow::Result<()> {
    let base = PathBuf::from(std::env::var("POCKETHLE_TEST_IMAGES")?);
    let sdk = WindowsCeImage::load(&base.join("ce4"), (4, 20, 0))?;
    for dll in ["ws2.dll", "btd.dll"] {
        assert!(!sdk.ordinals.contains_key(dll));
    }
    let root = base.join("ce6").canonicalize()?;
    let image = WindowsCeImage::load(&root, (6, 0, 0))?;
    let ws = &image.ordinals["ws2.dll"];
    assert_eq!(ws[&71], "listen");
    assert_eq!(ws[&74], "recv");
    let bt = &image.ordinals["btd.dll"];
    assert_eq!(bt[&27], "BthAuthenticate");
    assert_eq!(bt[&29], "COM_Close");
    let mut emu = Emulator::with_unicorn_cpu()?;
    emu.set_windows_ce_image(Arc::new(image))?;
    // This executable statically imports WSAControl, which is not an HLE export.
    emu.load_pe(root.join("Windows/ipconfig.exe"))?;
    let exports = &emu.process().unwrap().state.dynamic_exports[&pocket_kernel::WS2_MODULE_HANDLE];
    for name in ["listen", "#71", "ord:74", "recv", "#82"] {
        assert!(exports.contains_key(name), "{name}");
    }
    for name in [
        "WSAControl",
        "#11",
        "WSANSPIoctl",
        "#26",
        "in6addr_any",
        "#66",
    ] {
        assert!(!exports.contains_key(name), "{name}");
    }
    Ok(())
}

fn load_ce6_app(
    emu: &mut Emulator,
    image: &Arc<WindowsCeImage>,
    root: &std::path::Path,
    exe: &str,
) -> anyhow::Result<tempfile::TempDir> {
    let data = tempfile::tempdir()?;
    emu.set_windows_ce_image(image.clone())?;
    emu.load_pe(root.join("Windows").join(exe))?;
    emu.set_screen_size(640, 480);
    emu.set_module_path(&format!(r"\Windows\{exe}"));
    emu.set_default_dir("\\Windows\\");
    emu.set_synthetic_message_budget(0);
    emu.max_slices = 0;
    image.configure_device(&mut emu.process_mut().unwrap().state, data.path())?;
    Ok(data)
}

#[test]
#[ignore = "requires CE6 pword.exe and ceplayer.exe in POCKETHLE_CE_IMAGE"]
fn original_ce6_applications_initialize() -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::var("POCKETHLE_CE_IMAGE")?);
    let image = Arc::new(WindowsCeImage::load(&root, (6, 0, 0))?);
    for exe in ["pword.exe", "ceplayer.exe"] {
        let mut emu = Emulator::with_unicorn_cpu()?;
        let _data = load_ce6_app(&mut emu, &image, &root, exe)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut ready = false;
        emu.run_with_hook(&mut |state: &mut KernelState| {
            // A title bar alone does not mean the editor or player initialized.
            ready = if exe == "pword.exe" {
                state
                    .window_classes
                    .values()
                    .any(|class| class == "RICHEDIT20W")
            } else {
                state
                    .window_titles
                    .values()
                    .any(|title| title == "DShowMsgWindow")
            };
            if ready || Instant::now() >= deadline {
                FrameAction::Stop
            } else {
                FrameAction::Continue
            }
        })?;
        anyhow::ensure!(ready, "{exe} failed to initialize");
    }
    Ok(())
}

#[test]
#[ignore = "requires an original extracted ARM CE6 filesystem in POCKETHLE_CE_IMAGE"]
fn original_explorer_starts_with_a_fresh_device() -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::var("POCKETHLE_CE_IMAGE")?);
    let image = Arc::new(WindowsCeImage::load(&root, (6, 0, 0))?);
    let mut emu = Emulator::with_unicorn_cpu()?;
    if let Some(path) = std::env::var_os("POCKETHLE_CE_TRACE") {
        emu.set_trace_sink(Box::new(std::io::BufWriter::new(std::fs::File::create(
            path,
        )?)));
    }
    let data = load_ce6_app(&mut emu, &image, &root, "explorer.exe")?;
    let mut boot = Boot {
        until: Instant::now() + Duration::from_secs(10),
        window: false,
        checkpoint: None,
        open_start: std::env::var_os("POCKETHLE_CE_OPEN_START").is_some(),
        start_pressed: None,
        start_released: false,
        menu_ready: false,
        started: Instant::now(),
        cascade: std::env::var_os("POCKETHLE_CE_CASCADE").is_some(),
        cascade_requested: false,
    };
    let result = emu.run_with_hook(&mut boot);
    let s = &mut emu.process_mut().unwrap().state;
    if let Some(path) = std::env::var_os("POCKETHLE_CE_FRAME") {
        std::fs::write(
            path,
            s.presentation_framebuffer()
                .map_err(anyhow::Error::msg)?
                .snapshot_presentation_ppm(),
        )?;
    }
    result?;
    // The single-process image and the shared desktop must expose the same
    // pixels before any child applications are launched. This catches missing
    // desktop layers that a direct framebuffer-only boot test cannot see.
    let mut pixels = Vec::new();
    s.presentation_framebuffer()
        .map_err(anyhow::Error::msg)?
        .snapshot_presentation_rgba8888_into(&mut pixels);
    let frame = pocket_core::ce_desktop::ProcessFrame::capture(s).map_err(anyhow::Error::msg)?;
    let layers = frame.layers.clone();
    let mut desktop = pocket_core::ce_desktop::Desktop::default();
    desktop.publish(1, frame).map_err(anyhow::Error::msg)?;
    let composed = desktop
        .compose()
        .map_err(anyhow::Error::msg)?
        .context("No CE desktop frame")?;
    anyhow::ensure!(
        pixels == composed.rgba,
        "CE composition lost native pixels; layers: {layers:?}"
    );
    if boot.open_start {
        anyhow::ensure!(
            boot.start_released && s.pending_input.is_empty(),
            "Start button input was not delivered"
        );
        anyhow::ensure!(
            s.gdi.shell_menus.tracking.is_some(),
            "Start menu did not open"
        );
    }
    anyhow::ensure!(
        boot.window && s.process_exit_code.is_none(),
        "Original Explorer did not remain running"
    );
    anyhow::ensure!(
        s.shell_registration.desktop.is_some() && s.shell_registration.taskbar.is_some(),
        "Explorer did not register its desktop and taskbar"
    );
    if boot.cascade {
        anyhow::ensure!(
            boot.cascade_requested
                && s.gdi
                    .shell_menus
                    .popup_layouts(
                        s.framebuffer.width as i32,
                        s.framebuffer.height as i32,
                        &s.menu_items
                    )
                    .len()
                    > 1,
            "Native Start submenu did not open"
        );
    }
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
