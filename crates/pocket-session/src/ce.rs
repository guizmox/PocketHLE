//! One image/device adapter for Desktop, Android and CLI; no alternate runner.
mod taskbar;
use taskbar::Taskbar;

use anyhow::{Context, Result};
use pocket_core::{ce_image::WindowsCeImage, Emulator};
use pocket_library::GameEntry;
use std::{path::Path, sync::Arc};

pub fn load_executable(
    emu: &mut Emulator,
    game: &GameEntry,
    root: &Path,
    executable: &Path,
    executable_heap: bool,
) -> Result<()> {
    let rom_data_start = if game.is_gizmondo_shell() {
        crate::gizmondo_profile::rom_data_start(game, root)?
    } else {
        None
    };
    emu.load_pe_with_rom_layout(executable, executable_heap, rom_data_start)?;
    Ok(())
}

use pocket_core::{
    ce_desktop::{ComposedFrame, Desktop, ProcessFrame},
    kernel::{InputEvent, KernelState},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU32, Ordering},
        Mutex,
    },
};

pub fn prepare(
    emu: &mut Emulator,
    game: &GameEntry,
    root: &Path,
    cached: &mut Option<Environment>,
) -> Result<Option<Arc<WindowsCeImage>>> {
    if !game.is_windows_ce() {
        if game.is_gizmondo_shell() {
            cached.get_or_insert_with(|| Environment::with_image(None));
        }
        return Ok(None);
    }
    validate_device_paths(game, root)?;
    let profile = game
        .settings
        .windows_ce
        .context("Choose a Windows CE profile")?;
    let filesystem = game.extracted_dir(root).canonicalize()?;
    if cached.is_none() {
        let image = Arc::new(WindowsCeImage::load(&filesystem, profile.version())?);
        *cached = Some(Environment::new(image));
    }
    let image = cached
        .as_ref()
        .context("CE environment was not prepared")?
        .image
        .as_ref()
        .context("CE environment has no image")?
        .clone();
    anyhow::ensure!(
        image.filesystem == filesystem && image.version == profile.version(),
        "CE process cannot inherit another image's environment"
    );
    emu.set_windows_ce_image(image.clone())?;
    Ok(Some(image))
}

/// Validate the owned catalogue tree before any loader, registry or filesystem write.
/// Children must use the same image and device; their guest path is resolved by VFS.
fn validate_device_paths(game: &GameEntry, root: &Path) -> Result<()> {
    let directory = root.join(game.relative_dir());
    anyhow::ensure!(
        game.id != "."
            && game.id != ".."
            && !game.id.is_empty()
            && game
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "Invalid CE environment ID"
    );
    anyhow::ensure!(
        pocket_core::cab::plain_path_below(root, &directory, true),
        "CE environment directory cannot escape the library"
    );
    let extracted = game.extracted_dir(root);
    anyhow::ensure!(
        pocket_core::cab::plain_path_below(&directory, &extracted, true),
        "CE source directory cannot be a link"
    );
    let data = game.save_dir(root);
    if data.symlink_metadata().is_ok() {
        anyhow::ensure!(
            pocket_core::cab::plain_path_below(&directory, &data, true),
            "CE device data cannot be shared through a link"
        );
    }
    let executable = game.launch_path(root);
    anyhow::ensure!(
        pocket_core::cab::plain_path_below(&extracted, &executable, false)
            || pocket_core::cab::plain_path_below(&data.join("fs"), &executable, false),
        "CE executable must belong to its image or private overlay"
    );
    Ok(())
}

/// The private image overlay is the only persistent root for this device.
pub fn configure(
    image: &WindowsCeImage,
    state: &mut pocket_core::kernel::KernelState,
    game: &GameEntry,
    root: &Path,
) -> Result<()> {
    validate_device_paths(game, root)?;
    image.configure_device(state, &game.save_dir(root))?;
    let paths = game
        .guest_launch_paths(root)
        .context("Invalid Windows CE executable path")?;
    state.module_path = paths.module_path;
    state.vfs.set_default_dir(&paths.working_dir);
    Ok(())
}

#[derive(Clone)]
pub struct Environment {
    image: Option<Arc<WindowsCeImage>>,
    display: Arc<Mutex<Display>>,
    desktop_owner: Arc<AtomicU32>,
}
#[derive(Default)]
struct Display {
    desktop: Desktop,
    stamps: HashMap<u32, FrameStamp>,
    tasks: Taskbar,
}
struct FrameStamp {
    source: (u64, u64, u64),
    checked_at: std::time::Instant,
}
impl Environment {
    pub fn new(image: Arc<WindowsCeImage>) -> Self {
        Self::with_image(Some(image))
    }

    fn with_image(image: Option<Arc<WindowsCeImage>>) -> Self {
        Self {
            image,
            display: Arc::new(Mutex::new(Display::default())),
            desktop_owner: Arc::new(AtomicU32::new(0)),
        }
    }

    /// An HLE session retains direct presentation until a native Windows CE
    /// desktop appears. Its windows then share one display with its peers.
    pub fn active_for(&self, pid: u32, state: &KernelState) -> bool {
        if self.image.is_some() || self.desktop_owner.load(Ordering::Acquire) != 0 {
            return true;
        }
        if !state.window_rects.keys().any(|&hwnd| {
            state.is_shell_desktop_window(hwnd) && state.window_tree_visible(hwnd, |_| false)
        }) {
            return false;
        }
        let _ = self
            .desktop_owner
            .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire);
        true
    }

    pub fn input(&self, input: &mut VecDeque<InputEvent>, foreground: &AtomicU32) -> Result<()> {
        let mut d = self
            .display
            .lock()
            .map_err(|_| anyhow::anyhow!("CE display unavailable"))?;
        anyhow::ensure!(
            d.desktop.pending_inputs().saturating_add(input.len()) <= 16384,
            "CE input queue exceeded its limit"
        );
        d.desktop.activate(foreground.load(Ordering::Acquire));
        for event in input.drain(..) {
            d.desktop.queue(event, foreground.load(Ordering::Acquire));
            foreground.store(d.desktop.focused_process(), Ordering::Release);
        }
        Ok(())
    }
    pub fn drain(&self, pid: u32, pending: &mut VecDeque<InputEvent>) -> Result<()> {
        let mut d = self
            .display
            .lock()
            .map_err(|_| anyhow::anyhow!("CE display unavailable"))?;
        d.desktop.drain(pid, pending);
        Ok(())
    }
    /// Keep composition and mailbox publication ordered across process workers.
    /// The host callback only replaces its latest CPU frame; it must not block.
    pub fn publish(
        &self,
        pid: u32,
        state: &mut KernelState,
        foreground: &AtomicU32,
        publish: impl FnOnce(ComposedFrame) -> Result<()>,
    ) -> Result<()> {
        let mut d = self
            .display
            .lock()
            .map_err(|_| anyhow::anyhow!("CE display unavailable"))?;
        let now = std::time::Instant::now();
        // Coalesce intermediate GDI updates before reading CPU pixels. All
        // hosts share this policy, including unfocused CE child processes.
        if d.stamps.get(&pid).is_none_or(|stamp| {
            now.saturating_duration_since(stamp.checked_at) >= std::time::Duration::from_millis(16)
        }) {
            let raise = d.tasks.synchronize(pid, state, foreground);
            let stamp = (
                state.framebuffer.frame_counter,
                state.framebuffer.presentation_stats.completed(),
                state
                    .presentation_overlay_stamp()
                    .map_err(anyhow::Error::msg)?,
            );
            if d.stamps
                .get(&pid)
                .is_none_or(|previous| previous.source != stamp)
            {
                let frame = ProcessFrame::capture(state).map_err(anyhow::Error::msg)?;
                d.desktop.publish(pid, frame).map_err(anyhow::Error::msg)?;
            }
            if let Some(hwnd) = raise {
                d.desktop.raise_window(pid, hwnd);
            }
            d.stamps.insert(
                pid,
                FrameStamp {
                    source: stamp,
                    checked_at: now,
                },
            );
        }
        d.desktop.activate(foreground.load(Ordering::Acquire));
        if let Some(frame) = d.desktop.compose().map_err(anyhow::Error::msg)? {
            publish(frame)?;
        }
        Ok(())
    }
    pub fn lease(&self, pid: u32, foreground: Arc<AtomicU32>) -> ViewLease {
        ViewLease {
            display: self.display.clone(),
            pid,
            foreground,
            desktop_owner: self.desktop_owner.clone(),
        }
    }
}
/// Derived presentation/input storage ends with its process on every exit path.
pub struct ViewLease {
    display: Arc<Mutex<Display>>,
    pid: u32,
    foreground: Arc<AtomicU32>,
    desktop_owner: Arc<AtomicU32>,
}
impl Drop for ViewLease {
    fn drop(&mut self) {
        if let Ok(mut d) = self.display.lock() {
            if self
                .desktop_owner
                .compare_exchange(self.pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                *d = Display::default();
                return;
            }
            d.tasks.remove_process(self.pid);
            if d.stamps.remove(&self.pid).is_none() {
                return;
            }
            d.desktop.remove(self.pid, 0);
            let _ = self.foreground.compare_exchange(
                self.pid,
                d.desktop.focused_process(),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }
}
