//! Native CLI setup and execution. Keep CE launch routing in cmd_run.
use super::*;
use pocket_core::kernel::InputEvent;
use std::path::Path;

pub(super) struct CeLaunch {
    pub(super) image: std::sync::Arc<pocket_core::ce_image::WindowsCeImage>,
    guest_path: String,
}

impl CeLaunch {
    pub(super) fn prepare(
        emu: &mut Emulator,
        ce: &CeOptions,
        path: &Path,
        rom_dir: Option<&Path>,
        module_path: Option<&str>,
    ) -> Result<Option<Self>> {
        let Some(root) = ce.ce_root.as_ref() else {
            return Ok(None);
        };
        anyhow::ensure!(
                rom_dir.is_none() && module_path.is_none(),
                "CE images use their own filesystem and module path; --rom-dir/--module-path cannot override it"
            );
        let version = ce.ce_version.context("Choose --ce-version")?.version();
        let image =
            std::sync::Arc::new(pocket_core::ce_image::WindowsCeImage::load(root, version)?);
        let executable = path.canonicalize()?;
        anyhow::ensure!(
            pocket_core::cab::plain_path_below(&image.filesystem, &executable, false),
            "CE executable must be inside the selected filesystem"
        );

        // Derive the guest path from the same executable validated above.
        let relative = executable.strip_prefix(&image.filesystem)?;
        let guest = format!("\\{}", relative.to_string_lossy().replace('/', "\\"));
        emu.set_windows_ce_image(image.clone())?;

        Ok(Some(Self {
            image,
            guest_path: guest,
        }))
    }
    pub(super) fn configure(&self, emu: &mut Emulator, ce: &CeOptions) -> Result<()> {
        let data = ce.ce_data.as_deref().context("Choose --ce-data")?;
        self.image.configure_device(
            &mut emu.process_mut().context("CE process missing")?.state,
            data,
        )?;

        emu.set_module_path(&self.guest_path);
        let directory = self
            .guest_path
            .rsplit_once('\\')
            .map(|(d, _)| format!("{d}\\"))
            .unwrap_or_else(|| "\\".into());
        emu.set_default_dir(&directory);
        emu.set_startup_command_line(ce.app_args.as_deref().unwrap_or(""))?;

        Ok(())
    }
}

pub(super) fn mount_game(
    emu: &mut Emulator,
    launcher: &archive::Launcher,
    path: &Path,
    rom_dir: Option<&Path>,
    rom_prefix: &str,
) {
    if let Some(dir) = rom_dir {
        emu.mount_dir(rom_prefix, dir);
        println!(
            "Mounted host directory {} at guest prefix {:?}",
            dir.display(),
            rom_prefix
        );
    } else if let Some(dir) = launcher.mount_dir.as_deref() {
        emu.mount_dir(rom_prefix, dir);
        println!(
            "Auto-mounted extracted dir {} at guest prefix {:?}",
            dir.display(),
            rom_prefix
        );
    }
    for (prefix, dir) in &launcher.extra_mounts {
        emu.mount_dir(prefix, dir);
        println!(
            "Auto-mounted extracted dir {} at guest prefix {:?}",
            dir.display(),
            prefix
        );
    }
    if let Some(save_prefix) = &launcher.save_prefix {
        let save_dir = pocket_library::save_data::save_dir_for(
            &pocket_library::default_library_root(),
            &archive::save_id(path),
        );
        emu.mount_save_dir(save_prefix, &save_dir);
        println!(
            "Persistent save data: {} -> {save_prefix:?}",
            save_dir.display()
        );
    }
}
pub(super) fn apply_registry(emu: &mut Emulator, launcher: &archive::Launcher) {
    // Replay the installer without overwriting an existing save location.
    for entry in &launcher.registry {
        if entry.name.eq_ignore_ascii_case("SaveDir")
            && emu
                .process()
                .is_some_and(|p| p.state.registry.value(&entry.key, &entry.name).is_some())
        {
            continue;
        }
        let value = if let Some(text) = entry.string.as_deref() {
            pocket_core::kernel::registry::RegistryValue::Sz(text.to_string())
        } else if let Some(number) = entry.dword {
            pocket_core::kernel::registry::RegistryValue::Dword(number)
        } else {
            continue;
        };
        println!(
            "Installed registry value {}\\{} from the cabinet's install script",
            entry.key, entry.name
        );
        emu.set_registry_value(&entry.key, &entry.name, value);
    }
    if let Some((key, dir)) = pocket_library::cab_defaults::missing_save_dir(&launcher.registry) {
        if let Some(process) = emu.process_mut() {
            process.state.registry.apply_cab_save_default(key, dir);
        }
    }
}

type Scheduled = Vec<(u64, InputEvent)>;

/// Keep a press and its release together. For zero hold time stable sorting
/// preserves the original press, move, release order.
fn queue_press<const N: usize>(
    emu: &mut Emulator,
    scheduled: &mut Scheduled,
    frame: Option<u64>,
    hold: u64,
    press: [InputEvent; N],
    release: InputEvent,
    label: std::fmt::Arguments<'_>,
) -> Result<()> {
    if let Some(start) = frame {
        let end = start
            .checked_add(hold)
            .context("input release frame exceeds u64")?;
        scheduled.extend(press.into_iter().map(|event| (start, event)));
        scheduled.push((end, release));
        println!("Scheduled synthetic {label} for frame {start}");
    } else {
        if let Some(process) = emu.process_mut() {
            process.state.pending_input.extend(press);
            process.state.pending_input.push_back(release);
        }
        println!("Queued synthetic {label}");
    }
    Ok(())
}

pub(super) fn schedule(
    emu: &mut Emulator,
    (fb_w, fb_h): (u32, u32),
    taps: &[String],
    keys: &[String],
    hold_frames: u64,
) -> Result<Scheduled> {
    let mut scheduled = Scheduled::new();
    for tap in taps {
        let (at_frame, body) = split_frame_prefix(tap);
        let (x, y) = body
            .split_once(',')
            .with_context(|| format!("invalid --tap {tap:?}; expected [FRAME:]X,Y"))?;
        let x = x
            .trim()
            .parse::<u16>()
            .with_context(|| format!("invalid tap x in {tap:?}"))?;
        let y = y
            .trim()
            .parse::<u16>()
            .with_context(|| format!("invalid tap y in {tap:?}"))?;
        if u32::from(x) >= fb_w || u32::from(y) >= fb_h {
            anyhow::bail!("tap {tap:?} is outside the {fb_w}x{fb_h} framebuffer");
        }
        let down = InputEvent::PointerDown { x, y };
        let move_while_pressed = InputEvent::PointerMove { x, y };
        let up = InputEvent::PointerUp { x, y };
        queue_press(
            emu,
            &mut scheduled,
            at_frame,
            hold_frames,
            [down, move_while_pressed],
            up,
            format_args!("tap at ({x},{y})"),
        )?;
    }
    for key in keys {
        let (at_frame, body) = split_frame_prefix(key);
        let vk = parse_virtual_key(body)
            .with_context(|| format!("invalid --key {key:?}; use enter, arrows, a/b/c, or 0xNN"))?;
        let down = InputEvent::KeyDown { vk };
        let up = InputEvent::KeyUp { vk };
        queue_press(
            emu,
            &mut scheduled,
            at_frame,
            hold_frames,
            [down],
            up,
            format_args!("key {body} (VK 0x{vk:02x})"),
        )?;
    }
    scheduled.sort_by_key(|(f, _)| *f);
    Ok(scheduled)
}

fn parse_patch(spec: &str) -> Result<(u32, Vec<u8>)> {
    let (addr_str, hex_str) = spec
        .split_once('=')
        .with_context(|| format!("invalid --patch spec {spec:?}; expected ADDR=HEX"))?;
    let addr_str = addr_str.trim_start_matches("0x");
    let addr = u32::from_str_radix(addr_str, 16)
        .with_context(|| format!("invalid hex address in --patch {spec:?}"))?;
    let hex_str = hex_str.trim_start_matches("0x");
    if hex_str.len() % 2 != 0 {
        anyhow::bail!("invalid --patch hex bytes (odd length) in {spec:?}");
    }
    let mut bytes = Vec::with_capacity(hex_str.len() / 2);
    for chunk in hex_str.as_bytes().chunks(2) {
        let s = std::str::from_utf8(chunk).context("non-ASCII --patch byte")?;
        bytes.push(
            u8::from_str_radix(s, 16)
                .with_context(|| format!("invalid hex byte {s:?} in --patch {spec:?}"))?,
        );
    }
    Ok((addr, bytes))
}

pub(super) fn configure_diagnostics(
    emu: &mut Emulator,
    patches: &[String],
    watches: &[String],
) -> Result<()> {
    if let Ok(position) = std::env::var("POCKETHLE_GPS_POSITION") {
        let (lat, lon) = position
            .split_once(',')
            .context("POCKETHLE_GPS_POSITION expects latitude,longitude")?;
        let service = emu
            .process()
            .context("loaded process")?
            .state
            .vfs
            .gps_service();
        service
            .set_fixed_position(Some((lat.parse()?, lon.parse()?)))
            .map_err(|e| anyhow::anyhow!("GPS position error {e}"))?;
        service.set_allowed(true);
    }
    for spec in patches {
        let (addr, bytes) = parse_patch(spec)?;
        emu.write_guest_memory(addr, &bytes)
            .with_context(|| format!("applying --patch {spec:?}"))?;
        println!("Patched {} bytes at guest VA 0x{:08x}", bytes.len(), addr);
    }
    install_register_traces(emu)?;
    for spec in watches {
        let s = spec.trim_start_matches("0x");
        let va = u32::from_str_radix(s, 16)
            .with_context(|| format!("invalid hex VA in --watch {spec:?}"))?;
        emu.add_code_hook(va)
            .with_context(|| format!("installing --watch breakpoint at 0x{va:08x}"))?;
        println!("Installed watch breakpoint at guest VA 0x{:08x}", va);
    }
    Ok(())
}

pub(super) fn run_native(
    mut emu: Emulator,
    children: children::Setup,
    scheduled: Scheduled,
    display: bool,
    max_frames: u64,
    dump_frames_to: Option<&Path>,
    dump_frame_stride: u64,
) -> Result<()> {
    let mut hooks: Vec<Box<dyn pocket_core::kernel::FrameHook + Send>> = Vec::new();
    if let Some(path) = std::env::var_os("POCKETHLE_INPUT_FILE") {
        hooks.push(Box::new(LiveInputHook {
            source: live_input::CommandFile::new(PathBuf::from(path)),
            scheduled: ScheduledInputHook::new(Vec::new()),
        }));
    }
    if !scheduled.is_empty() {
        // Ahead of the frame dumper so an input scheduled for frame N
        // is queued before the guest renders past it.
        hooks.push(Box::new(ScheduledInputHook::new(scheduled)));
    }
    if max_frames > 0 && dump_frames_to.is_none() {
        // `--max-frames` used to be honoured only by the frame dumper,
        // so capping a run meant also paying for a PPM write per
        // frame — 2.6 ms of it at 800x480, which is most of a frame
        // budget and makes the cap useless for measuring anything.
        hooks.push(Box::new(FrameLimitHook::new(max_frames)));
    }
    if let Some(dir) = dump_frames_to {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("creating frame dump dir {}", dir.display()))?;
        hooks.push(Box::new(DumpFrameHook::new(
            dir.to_path_buf(),
            max_frames,
            dump_frame_stride,
        )));
        println!("Dumping framebuffer snapshots to {}", dir.display());
    }
    #[cfg(feature = "display")]
    let screen = children.screen;
    let mut hook = children::ProcessHook::root(children, MultiHook { hooks });
    if display {
        #[cfg(feature = "display")]
        {
            hook.set_display(display_window::DisplayHook::new(screen.0, screen.1)?);
            println!("Display window opened (close it to exit emulator).");
        }
        #[cfg(not(feature = "display"))]
        {
            anyhow::bail!(
                "--display requires building pockethle with `--features display` (minifb)."
            );
        }
    }

    emu.start_audio();
    let run_result = emu.run_with_hook(&mut hook);
    emu.stop_audio();
    if run_result.is_err() {
        hook.request_stop();
    }
    let diagnostics = write_diagnostics(&mut emu);
    drop(emu);
    let children = hook.finish();
    run_result?;
    children?;
    diagnostics?;
    println!("Emulator exited cleanly.");
    Ok(())
}

fn write_diagnostics(emu: &mut Emulator) -> Result<()> {
    if let Ok(spec) = std::env::var("POCKETHLE_DUMP_MEMORY") {
        let mut parts = spec.splitn(3, ':');
        let address = parts.next().unwrap_or("").trim_start_matches("0x");
        let size = parts.next().unwrap_or("").trim_start_matches("0x");
        let path = parts.next().unwrap_or("");
        match (
            u32::from_str_radix(address, 16),
            u32::from_str_radix(size, 16),
        ) {
            (Ok(address), Ok(size)) if !path.is_empty() && size <= 16 * 1024 * 1024 => {
                match emu.read_guest_memory(address, size) {
                    Ok(bytes) => {
                        std::fs::write(path, bytes).with_context(|| {
                            format!("writing diagnostic memory snapshot {path:?}")
                        })?;
                    }
                    Err(e) => eprintln!("warn: diagnostic memory snapshot failed: {e}"),
                }
            }
            _ => eprintln!(
                "warn: POCKETHLE_DUMP_MEMORY expects HEX_VA:HEX_SIZE:PATH (at most 16 MiB)"
            ),
        }
    }

    if let Some(p) = emu.process_mut() {
        let ppm = p
            .state
            .presentation_framebuffer()
            .map_err(anyhow::Error::msg)?
            .snapshot_presentation_ppm();
        let final_path = std::env::temp_dir().join("pockethle-final.ppm");
        if let Err(e) = std::fs::write(&final_path, &ppm) {
            eprintln!("warn: could not write {} ({e})", final_path.display());
        } else {
            println!(
                "Final framebuffer snapshot written to {} ({} bytes, frame_counter={})",
                final_path.display(),
                ppm.len(),
                p.state.framebuffer.frame_counter,
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patch_bytes_keep_leading_zeroes_and_reject_malformed_input() {
        assert_eq!(parse_patch("0x10=0x00AF").unwrap(), (16, vec![0, 175]));
        for bad in ["12=abc", "10=0é1", "0xgg=00", "1234", "1=zz"] {
            assert!(parse_patch(bad).is_err());
        }
    }
    #[test]
    fn equal_frame_inputs_preserve_press_order() {
        let mut emu = Emulator::with_stub_cpu();
        let events = schedule(
            &mut emu,
            (100, 100),
            &["3:1,2".into()],
            &["3:enter".into()],
            0,
        )
        .unwrap();
        assert!(matches!(
            events.as_slice(),
            [
                (3, InputEvent::PointerDown { .. }),
                (3, InputEvent::PointerMove { .. }),
                (3, InputEvent::PointerUp { .. }),
                (3, InputEvent::KeyDown { .. }),
                (3, InputEvent::KeyUp { .. })
            ]
        ));
    }
    #[test]
    fn overflowing_release_does_not_wrap_to_frame_zero() {
        let mut emu = Emulator::with_stub_cpu();
        assert!(schedule(&mut emu, (10, 10), &[], &[format!("{}:enter", u64::MAX)], 1).is_err());
    }
}
