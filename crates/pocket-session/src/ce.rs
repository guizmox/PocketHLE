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
) -> Result<()> {
    let rom_data_start = if game.is_gizmondo_shell() {
        crate::gizmondo_profile::rom_data_start(game, root)?
    } else {
        None
    };
    emu.load_pe_with_rom_layout(executable, rom_data_start)?;
    Ok(())
}

use pocket_core::{
    ce_desktop::{ComposedFrame, Desktop, ProcessFrame},
    kernel::{InputEvent, KernelState},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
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
            cached.get_or_insert_with(Environment::default);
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

use pocket_core::kernel::keyboard_hook::{DesktopInput, TIMEOUT};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;

struct PendingKey {
    event: InputEvent,
    focus: u32,
    response: Receiver<bool>,
    deadline: Instant,
}

#[derive(Clone)]
pub struct Environment {
    image: Option<Arc<WindowsCeImage>>,
    display: Arc<Mutex<Display>>,
    desktop_owner: Arc<AtomicU32>,
    overlay: Arc<AtomicBool>,
    keyboard: DesktopInput,
}
#[derive(Default)]
struct Display {
    desktop: Desktop,
    stamps: HashMap<u32, FrameStamp>,
    tasks: Taskbar,
    pending_keys: VecDeque<PendingKey>,
    posted_text: VecDeque<(u32, char)>,
}
impl Display {
    fn deliver_keys(&mut self, keyboard: &DesktopInput, foreground: &AtomicU32) {
        while let Some(key) = self.pending_keys.front() {
            let consumed = match key.response.try_recv() {
                Ok(consumed) => consumed,
                Err(TryRecvError::Disconnected) => false,
                Err(TryRecvError::Empty) if Instant::now() >= key.deadline => false,
                Err(TryRecvError::Empty) => break,
            };
            let key = self.pending_keys.pop_front().unwrap();
            if !consumed {
                self.desktop.queue_keyboard(key.event, key.focus);
            }
        }
        for event in keyboard.take_injected() {
            if let InputEvent::Text { character } = event {
                if self.posted_text.len() < 256 {
                    self.posted_text
                        .push_back((foreground.load(Ordering::Acquire), character));
                }
            } else {
                self.desktop
                    .queue(event, foreground.load(Ordering::Acquire));
                foreground.store(self.desktop.focused_process(), Ordering::Release);
            }
        }
    }
}

struct FrameStamp {
    source: (u64, u64, u64),
    checked_at: std::time::Instant,
}
impl Default for Environment {
    fn default() -> Self {
        Self::with_image(None)
    }
}
impl Environment {
    pub fn new(image: Arc<WindowsCeImage>) -> Self {
        Self::with_image(Some(image))
    }

    fn with_image(image: Option<Arc<WindowsCeImage>>) -> Self {
        Self {
            image,
            display: Arc::new(Mutex::new(Display::default())),
            overlay: Arc::default(),
            desktop_owner: Arc::new(AtomicU32::new(0)),
            keyboard: DesktopInput::default(),
        }
    }

    fn standalone(&self) -> bool {
        self.image.is_none() && self.desktop_owner.load(Ordering::Acquire) == 0
    }

    /// Direct presentation only needs the compositor while a service is visible
    /// or after a native desktop takes ownership of the display.
    pub fn active_for(&self, pid: u32, state: &KernelState) -> bool {
        if !self.standalone() {
            self.keyboard.set_active(true);
            return true;
        }
        if !state.window_rects.keys().any(|&hwnd| {
            state.is_shell_desktop_window(hwnd) && state.window_tree_visible(hwnd, |_| false)
        }) {
            return pid == 1 && self.overlay.load(Ordering::Acquire);
        }
        let _ = self
            .desktop_owner
            .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire);
        self.keyboard.set_active(true);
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
        d.deliver_keys(&self.keyboard, foreground);
        for event in input.drain(..) {
            let focus = foreground.load(Ordering::Acquire);
            if let Some((vk, down)) = event.key_edge() {
                let deadline = Instant::now() + TIMEOUT;
                if let Some(response) = self.keyboard.request(vk, down, deadline) {
                    d.pending_keys.push_back(PendingKey {
                        event,
                        focus,
                        response,
                        deadline,
                    });
                    continue;
                }
            }
            d.desktop.queue(event, focus);
            foreground.store(d.desktop.focused_process(), Ordering::Release);
        }
        Ok(())
    }
    pub fn drain(&self, pid: u32, state: &mut KernelState, foreground: &AtomicU32) -> Result<()> {
        let mut d = self
            .display
            .lock()
            .map_err(|_| anyhow::anyhow!("CE display unavailable"))?;
        d.deliver_keys(&self.keyboard, foreground);
        d.desktop.drain(pid, &mut state.pending_input);
        d.posted_text.retain(|&(owner, character)| {
            if owner != pid {
                return true;
            }
            pocket_core::winceapi::coredll::post_desktop_character(state, character);
            false
        });
        Ok(())
    }
    /// Keep composition and mailbox publication ordered across process workers.
    /// The host callback only replaces its latest CPU frame; it must not block.
    /// Publishing can return focus to the parent. Decide the next action
    /// afterwards, even when composition produced no new pixels.
    pub fn present_frame(
        &self,
        pid: u32,
        state: &mut KernelState,
        foreground: &AtomicU32,
        stop: bool,
        error: &mut Option<String>,
        send: impl FnOnce(ComposedFrame),
    ) -> pocket_core::kernel::FrameAction {
        if let Err(e) = self.publish(pid, state, foreground, |frame| {
            send(frame);
            Ok(())
        }) {
            return crate::presentation::fail(state, error, e.to_string());
        }
        crate::presentation::next_action(state, stop, foreground.load(Ordering::Acquire) == pid)
    }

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
        let backdrop = pid == 1 && self.standalone();
        let returning = backdrop && !d.stamps.keys().any(|&owner| is_service(owner));
        if returning {
            // Bypass coalescing for the last frame before direct presentation.
            d.stamps.remove(&pid);
        }
        Self::stage(&mut d, pid, state, foreground, backdrop)?;
        d.desktop.activate(foreground.load(Ordering::Acquire));
        if let Some(frame) = d.desktop.compose().map_err(anyhow::Error::msg)? {
            publish(frame)?;
        }
        // Publish the uncovered frame even if the application has stopped drawing.
        if returning {
            *d = Display::default();
            self.overlay.store(false, Ordering::Release);
        }
        Ok(())
    }
    fn stage(
        d: &mut Display,
        pid: u32,
        state: &mut KernelState,
        foreground: &AtomicU32,
        backdrop: bool,
    ) -> Result<()> {
        let now = std::time::Instant::now();
        // Coalesce intermediate GDI updates before reading CPU pixels. All
        // hosts share this policy, including unfocused CE child processes.
        if d.stamps.get(&pid).is_none_or(|stamp| {
            now.saturating_duration_since(stamp.checked_at) >= std::time::Duration::from_millis(16)
        }) {
            let raise = (!backdrop && !is_service(pid))
                .then(|| d.tasks.synchronize(pid, state, foreground))
                .flatten();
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
                let frame = if backdrop {
                    frame.into_backdrop()
                } else {
                    frame
                };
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
        Ok(())
    }

    /// Service workers do not own a frontend input receiver. The root
    /// keeps pumping host events while the desktop routes them to the view.
    pub fn pumps_input(&self, pid: u32, focus: u32) -> bool {
        pid == focus || (pid == 1 && is_service(focus))
    }

    #[cfg(feature = "snapshots")]
    pub fn attach_services(
        &self,
        device: pocket_core::activesync::Device,
        foreground: Arc<AtomicU32>,
    ) -> pocket_core::activesync::Device {
        let env = self.clone();
        let next = AtomicU32::new(u32::MAX);
        device.with_views(move || {
            let pid = next.fetch_sub(1, Ordering::Relaxed);
            let env = env.clone();
            let foreground = foreground.clone();
            let mut lease = None;
            Box::new(move |state| {
                // A suspended root cannot pump events for a foreground child.
                let focus = foreground.load(Ordering::Acquire);
                if (env.standalone() && focus != 1 && !is_service(focus))
                    || !has_visible_window(state)
                {
                    lease = None;
                    return Ok(());
                }
                let first = lease.is_none();
                if first {
                    lease = Some(env.lease(pid, foreground.clone()));
                    env.bind_keyboard(pid, state);
                }
                env.drain(pid, state, &foreground)?;
                let mut d = env
                    .display
                    .lock()
                    .map_err(|_| anyhow::anyhow!("CE display unavailable"))?;
                Self::stage(&mut d, pid, state, &foreground, false)?;
                if first {
                    if env.standalone() {
                        env.overlay.store(true, Ordering::Release);
                    }
                    foreground.store(pid, Ordering::Release);
                    d.desktop.activate(pid);
                }
                Ok(())
            })
        })
    }

    pub fn bind_keyboard(&self, pid: u32, state: &mut KernelState) {
        if state.window_aux.keyboard_hook.is_some() && !self.keyboard.register(pid) {
            state.window_aux.keyboard_hook = None;
        }
        state.window_aux.desktop_input = Some((pid, self.keyboard.clone()));
    }

    pub fn lease(&self, pid: u32, foreground: Arc<AtomicU32>) -> ViewLease {
        ViewLease {
            display: self.display.clone(),
            pid,
            foreground,
            desktop_owner: self.desktop_owner.clone(),
            overlay: self.overlay.clone(),
            keyboard: self.keyboard.clone(),
        }
    }
}
// Separate compositor IDs from CE's normal, ascending process IDs.
fn is_service(pid: u32) -> bool {
    pid & 0x8000_0000 != 0
}

#[cfg(feature = "snapshots")]
fn has_visible_window(state: &KernelState) -> bool {
    state
        .controls
        .panel_handles()
        .any(|h| state.controls.panel(h).is_some_and(|p| p.visible))
        || state.window_rects.keys().any(|&h| {
            state.window_tree_visible(h, |_| false)
                && state
                    .native_window_screen_rect(h)
                    .is_some_and(|(x, y, w, h)| {
                        w > 0
                            && h > 0
                            && x.saturating_add(w) > 0
                            && y.saturating_add(h) > 0
                            && x < state.framebuffer.width as i32
                            && y < state.framebuffer.height as i32
                    })
        })
}

/// Derived presentation/input storage ends with its process on every exit path.
pub struct ViewLease {
    display: Arc<Mutex<Display>>,
    pid: u32,
    foreground: Arc<AtomicU32>,
    desktop_owner: Arc<AtomicU32>,
    overlay: Arc<AtomicBool>,
    keyboard: DesktopInput,
}
impl Drop for ViewLease {
    fn drop(&mut self) {
        self.keyboard.remove(self.pid);
        if let Ok(mut d) = self.display.lock() {
            if self
                .desktop_owner
                .compare_exchange(self.pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                *d = Display::default();
                self.keyboard.set_active(false);
                return;
            }
            d.tasks.remove_process(self.pid);
            d.posted_text.retain(|&(pid, _)| pid != self.pid);
            if d.stamps.remove(&self.pid).is_none() {
                return;
            }
            let direct = self.overlay.load(Ordering::Acquire)
                && self.desktop_owner.load(Ordering::Acquire) == 0;
            d.desktop.remove(self.pid, 0);
            if direct && d.desktop.focused_process() == 0 {
                d.desktop.activate(1);
            }
            let _ = self.foreground.compare_exchange(
                self.pid,
                d.desktop.focused_process(),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }
}
