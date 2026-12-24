//! Session-based emulator runner exposed to the Android JNI layer.
//!
//! A worker owns the emulator, streams snapshots and accepts input. The UI
//! never waits for the complete guest run before receiving its first frame.
//!
//! 1. Kotlin calls [`start_with_presentation`] with the library root and game id. We
//!    spawn a worker thread that owns the [`Emulator`] and runs it
//!    with a [`FrameHook`]. The worker shares a [`SessionState`]
//!    with the UI thread:
//!      * a `Mutex<Option<FrameSnapshot>>` slot holding the most
//!        recent framebuffer — the Kotlin polling loop drains it
//!        with [`poll_frame`];
//!      * an [`InputCommand`] channel — Kotlin pushes touches,
//!        D-pad presses and the "stop" signal with [`send_input`] /
//!        [`request_stop`].
//! 2. When Kotlin's [`finish`] runs (Back button or
//!    `onDestroy`), we set `should_stop`, join the worker thread
//!    and return a textual summary that the UI shows in its status
//!    panel.
//!
//! Sessions are owned by Kotlin via a `jlong` handle. The handle is
//! a `Box::into_raw`'d pointer to a [`Session`]; [`finish`]
//! reconstructs the box and drops it. The pointer is opaque to
//! Kotlin and, crucially, the JNI methods bounds-check it against
//! `null` and the dispatch refuses to operate on a freed session
//! (we set the in-flight `running` flag to `false` once the worker
//! exits, which lets the polling loop on the UI thread notice the
//! session ended and stop calling back in).

use pocket_core::child_jobs::{self, ChildJob};
use pocket_core::kernel::{
    handles::HandleTable, memory_division::MemoryDivision, ProcessHandleContext,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context;
use pocket_core::kernel::{FrameAction, FrameHook, InputEvent, KernelState};
use pocket_core::winceapi::{self, SystemMediaCommand, SystemMediaInput, SystemMediaStatus};
use pocket_core::Emulator;
use pocket_library::{is_gizmondo_game, CpuBackendPref, GameEntry, Library};

#[cfg(feature = "unicorn")]
#[path = "runner_snapshots.rs"]
mod snapshots;

const FRAME_PUSH_INTERVAL: Duration = Duration::from_millis(16);

fn presentation_phase(last: Option<Instant>, now: Instant) -> Option<Instant> {
    pocket_session::pacing::presentation_phase(last, now, Some(FRAME_PUSH_INTERVAL))
}

/// Snapshot of the guest framebuffer plus the dimensions Kotlin
/// needs to paint it onto a `SurfaceView`.
#[derive(Debug, Clone)]
pub struct FrameSnapshot {
    pub presentation_stats: pocket_core::kernel::framebuffer::PresentationStats,
    pub width: u32,
    pub height: u32,
    pub texture_width: u32,
    pub texture_height: u32,
    /// Transport pixels: packed RGB565 when rgb565 is true, RGBA otherwise.
    pub rgba: Vec<u8>,
    pub rgb565: bool,
    pub shared: Option<pocket_core::winceapi::gles::SharedFrame>,
    pub backlight: u32,
}

impl FrameSnapshot {
    pub(crate) fn from_framebuffer(fb: &pocket_core::kernel::Framebuffer) -> Self {
        Self::from_framebuffer_into(fb, &mut Vec::new())
    }

    fn from_framebuffer_into(fb: &pocket_core::kernel::Framebuffer, scratch: &mut Vec<u8>) -> Self {
        let rgb565 = if let Some(pixels) = fb.presentation_rgb565_unadjusted() {
            scratch.clear();
            scratch.extend_from_slice(pixels);
            true
        } else {
            fb.snapshot_presentation_rgba8888_into(scratch);
            false
        };
        Self {
            presentation_stats: fb.presentation_stats.clone(),
            width: fb.width,
            height: fb.height,
            texture_width: fb.presentation_size().0,
            texture_height: fb.presentation_size().1,
            rgba: std::mem::take(scratch),
            rgb565,
            shared: None,
            backlight: fb.backlight_level(),
        }
    }
}

/// Kotlin → emulator command. Mirrors `pocket_desktop::runner::InputCommand`.
#[derive(Debug, Clone, Copy)]
pub enum InputCommand {
    SystemMedia(SystemMediaCommand),
    Input(InputEvent),
    Stop,
    Snapshot { restore: bool },
}

/// Shared between the worker thread and the UI thread for the
/// lifetime of one game session.
pub(crate) struct SessionState {
    #[cfg(feature = "unicorn")]
    dock: pocket_core::activesync::Dock,
    #[cfg(feature = "unicorn")]
    sync_listing: Mutex<Option<std::sync::mpsc::Receiver<String>>>,
    visual: pocket_session::visual::VisualState,
    user_stop: Arc<AtomicBool>,
    session_error: Arc<Mutex<Option<String>>>,
    restore_requested: AtomicBool,
    #[cfg(feature = "unicorn")]
    preparation: Mutex<Option<pocket_session::snapshot::Preparation>>,
    #[cfg(feature = "unicorn")]
    prepared_restore: Mutex<Option<pocket_session::snapshot::PreparedRestore>>,
    sync_gate: Mutex<()>,
    snapshot_busy: AtomicBool,
    snapshot_replies: Mutex<Option<Receiver<Result<u64, String>>>>,
    snapshot_notices: Mutex<std::collections::VecDeque<String>>,
    restore_notice: Mutex<Option<u64>>,
    presentation: Option<Arc<crate::graphics::Presentation>>,
    system_media: Mutex<Option<SystemMediaStatus>>,
    stop_all: Arc<AtomicBool>,
    /// Latest framebuffer the guest produced. The polling loop on
    /// the UI thread drains this slot and paints it; a write
    /// overwrites whatever was there because the UI only ever
    /// cares about the newest frame.
    latest_frame: Mutex<Option<FrameSnapshot>>,
    presentation_stats: Mutex<Option<pocket_core::kernel::framebuffer::PresentationStats>>,
    gps_notice: Mutex<Option<(f64, f64)>>,
    dependency_notices: Mutex<std::collections::VecDeque<String>>,
    /// `true` while the worker thread is still running. Flipped to
    /// `false` exactly once, just before the worker returns.
    running: Mutex<bool>,
    /// Final summary string. Populated by the worker right before
    /// it exits; read by [`finish`] after the join.
    summary: Mutex<Option<String>>,
    /// Pull handle on the guest's mixed PCM, published by the worker
    /// once the emulator exists. Android has no cpal device, so the
    /// Kotlin side drains this from an `AudioTrack` feeder thread
    /// instead of the kernel pushing to a host stream.
    audio: Mutex<Option<pocket_core::kernel::AudioTap>>,
}

impl SessionState {
    #[cfg(feature = "unicorn")]
    fn reject_snapshot(&self, restore: bool, reason: &str) {
        self.snapshot_notices
            .lock()
            .unwrap()
            .push_back(snapshot_failure(restore, reason.into()));
        self.snapshot_busy.store(false, Ordering::Release);
    }
    fn new() -> Self {
        Self {
            user_stop: Arc::new(AtomicBool::new(false)),
            session_error: Arc::new(Mutex::new(None)),
            restore_requested: AtomicBool::new(false),
            #[cfg(feature = "unicorn")]
            preparation: Default::default(),
            #[cfg(feature = "unicorn")]
            prepared_restore: Default::default(),
            sync_gate: Mutex::new(()),
            snapshot_busy: AtomicBool::new(false),
            snapshot_replies: Mutex::new(None),
            snapshot_notices: Mutex::new(Default::default()),
            restore_notice: Mutex::new(None),
            presentation: None,
            stop_all: Arc::new(AtomicBool::new(false)),
            latest_frame: Mutex::new(None),
            #[cfg(feature = "unicorn")]
            dock: Default::default(),
            #[cfg(feature = "unicorn")]
            sync_listing: Default::default(),
            visual: Default::default(),
            system_media: Mutex::new(None),
            presentation_stats: Mutex::new(None),
            gps_notice: Mutex::new(None),
            dependency_notices: Mutex::new(Default::default()),
            running: Mutex::new(true),
            summary: Mutex::new(None),
            audio: Mutex::new(None),
        }
    }
}

/// Owned by Kotlin via a `Box::into_raw`'d pointer.
pub struct Session {
    state: Arc<SessionState>,
    input_tx: Sender<InputCommand>,
    worker: Option<JoinHandle<()>>,
}

impl Session {
    pub(crate) fn presentation(&self) -> Option<Arc<crate::graphics::Presentation>> {
        self.state.presentation.clone()
    }
    pub fn wait_cursor(&self) -> bool {
        self.state.visual.waiting()
    }
    pub fn system_media(&self) -> Option<SystemMediaStatus> {
        self.state.system_media.lock().ok()?.clone()
    }

    pub fn poll_dependency_notice(&self) -> Option<String> {
        self.state.dependency_notices.lock().ok()?.pop_front()
    }
    pub fn poll_gps_notice(&self) -> Option<(f64, f64)> {
        self.state.gps_notice.lock().ok()?.take()
    }
    /// Move the latest framebuffer out of the shared slot.
    pub fn poll_frame(&self) -> Option<FrameSnapshot> {
        self.state
            .latest_frame
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    /// Copy up to `dst.len()` interleaved 16-bit samples out of the
    /// guest's mixer queue.
    pub fn poll_audio(&self, dst: &mut [i16]) -> usize {
        let guard = match self.state.audio.lock() {
            Ok(g) => g,
            Err(_) => return 0,
        };
        guard.as_ref().map_or(0, |tap| tap.drain_into(dst))
    }

    /// `(sample_rate, channels)` the guest opened its output with.
    pub fn audio_format(&self) -> Option<(u32, u16)> {
        let guard = self.state.audio.lock().ok()?;
        let tap = guard.as_ref()?;
        if !tap.format_ready() {
            return None;
        }
        let fmt = tap.guest_format();
        Some((fmt.sample_rate, fmt.channels))
    }

    pub fn send_input(&self, cmd: InputCommand) {
        // The receiver only goes away after the worker exits, in
        // which case we don't care about the input anymore.
        let _ = self.input_tx.send(cmd);
    }

    pub fn request_stop(&self) {
        self.state.user_stop.store(true, Ordering::Release);
        self.state.stop_all.store(true, Ordering::Release);
        self.send_input(InputCommand::Stop);
    }

    #[cfg(feature = "unicorn")]
    pub fn active_sync(&self, action: &str, local: String, remote: String) -> String {
        use pocket_core::activesync::Command;
        let _gate = self
            .state
            .sync_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.state.snapshot_busy.load(Ordering::Acquire) {
            return "Snapshot in progress".into();
        }
        let dock = &self.state.dock;
        if action == "status" {
            return serde_json::to_string(&dock.status()).unwrap_or_default();
        }
        if matches!(action, "list" | "pollList") {
            // No JNI handles leave the UI thread. Only the VFS view is shared.
            let mut slot = self
                .state
                .sync_listing
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if action == "list" {
                let (tx, rx) = std::sync::mpsc::channel();
                let dock = dock.clone();
                let worker = std::thread::Builder::new()
                    .name("Device browser".into())
                    .spawn(move || {
                        let result = match dock.list(&remote) {
                            Ok(rows) => serde_json::to_string(&rows).unwrap_or_default(),
                            Err(e) => e.to_string(),
                        };
                        let _ = tx.send(result);
                    });
                if let Err(e) = worker {
                    return e.to_string();
                }
                *slot = Some(rx);
            }
            return match slot.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(rows)) => {
                    *slot = None;
                    rows
                }
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) => String::new(),
                _ => "Folder unavailable".into(),
            };
        }
        if action == "importVcards" {
            return dock.update_for_profile(&remote, Command::ImportVcards(local));
        }
        let command = match action {
            "enable" => Some(Command::Enable),
            "disable" => Some(Command::Disable),
            "sync" => Some(Command::Sync),
            "import" => Some(Command::Import(local.into())),
            "export" => Some(Command::Export(local.into())),
            "send" => Some(Command::Send(local.into(), remote)),
            "receive" => Some(Command::Receive(local.into(), remote)),
            _ => None,
        };
        self.state.dock.update(command)
    }

    pub fn request_snapshot(&self, restore: bool) -> bool {
        let _gate = self
            .state
            .sync_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        #[cfg(feature = "unicorn")]
        if self.state.dock.active() {
            return false;
        }
        if !cfg!(feature = "unicorn")
            || !self.is_running()
            || self
                .state
                .snapshot_busy
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return false;
        }
        if self
            .input_tx
            .send(InputCommand::Snapshot { restore })
            .is_err()
        {
            self.state.snapshot_busy.store(false, Ordering::Release);
            return false;
        }
        true
    }
    pub fn poll_snapshot_notice(&self) -> Option<String> {
        #[cfg(feature = "unicorn")]
        {
            let result = self
                .state
                .preparation
                .lock()
                .ok()?
                .as_ref()
                .and_then(|receiver| match receiver.try_recv() {
                    Ok(result) => Some(result),
                    Err(TryRecvError::Disconnected) => {
                        Some(Err("Snapshot verification was interrupted".into()))
                    }
                    Err(TryRecvError::Empty) => None,
                });
            if let Some(result) = result {
                self.state.preparation.lock().ok()?.take();
                match result {
                    Ok(Some(prepared)) => {
                        *self.state.prepared_restore.lock().ok()? = Some(prepared);
                        self.state.restore_requested.store(true, Ordering::Release);
                        self.state.stop_all.store(true, Ordering::Release);
                    }
                    Ok(None) => {
                        self.state.snapshot_busy.store(false, Ordering::Release);
                        return Some(serde_json::json!({"action":"missing"}).to_string());
                    }
                    Err(error) => {
                        self.state.snapshot_busy.store(false, Ordering::Release);
                        return Some(snapshot_failure(true, error));
                    }
                }
            }
        }
        let result =
            self.state
                .snapshot_replies
                .lock()
                .ok()?
                .as_ref()
                .and_then(|reply| match reply.try_recv() {
                    Ok(value) => Some(value),
                    Err(TryRecvError::Disconnected) => {
                        Some(Err("Snapshot capture was interrupted".into()))
                    }
                    Err(TryRecvError::Empty) => None,
                });
        if let Some(result) = result {
            self.state.snapshot_replies.lock().ok()?.take();
            self.state.snapshot_busy.store(false, Ordering::Release);
            return Some(match result {
                Ok(timestamp) => {
                    serde_json::json!({"action":"saved", "timestamp":timestamp}).to_string()
                }
                Err(error) => snapshot_failure(false, error),
            });
        }
        self.state.snapshot_notices.lock().ok()?.pop_front()
    }
    pub fn published_image_ips(&self) -> Option<f32> {
        self.state.presentation_stats.lock().ok()?.as_ref()?.ips()
    }

    pub fn is_running(&self) -> bool {
        self.state.running.lock().map(|g| *g).unwrap_or(false)
    }

    /// Join the worker thread (with a stop signal already sent) and
    /// return the textual summary captured while it was running.
    pub fn finish(mut self) -> String {
        // Belt-and-braces: ask the worker to stop in case the
        // caller forgot to.
        self.request_stop();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.state
            .summary
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| "(no summary captured)".to_string())
    }
}

/// Spawn the worker thread that drives one game and returns its session handle.
pub(crate) fn start_with_presentation(
    library_root: PathBuf,
    game_id: String,
    presentation: Option<Arc<crate::graphics::Presentation>>,
) -> anyhow::Result<Session> {
    let lib = Library::open(&library_root).context("Library::open")?;
    let mut entry = lib
        .get(&game_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("unknown game id {game_id}"))?;

    if entry
        .settings
        .effective_direct_keyboard(entry.is_windows_ce())
        && !is_gizmondo_game(&entry, &library_root)
    {
        entry.settings.apply_direct_keyboard_controls();
    }
    let mut state = SessionState::new();
    state.presentation = presentation;
    let state = Arc::new(state);
    let (input_tx, input_rx) = channel::<InputCommand>();

    let state_for_worker = Arc::clone(&state);
    let worker = std::thread::Builder::new()
        .name(format!("pockethle-emu-{game_id}"))
        .spawn(move || {
            let summary =
                run_game_to_completion(&library_root, &entry, &state_for_worker, input_rx);
            if let Ok(mut slot) = state_for_worker.summary.lock() {
                *slot = Some(summary);
            }
            if let Ok(mut running) = state_for_worker.running.lock() {
                *running = false;
            }
        })
        .context("spawn pockethle worker thread")?;

    Ok(Session {
        state,
        input_tx,
        worker: Some(worker),
    })
}

/// Runs the emulator from start to finish, returning a summary
/// suitable for the UI's status panel. Streams framebuffers and
/// drains UI input via [`SessionHook`].
fn run_game_to_completion(
    library_root: &std::path::Path,
    entry: &GameEntry,
    state: &Arc<SessionState>,
    input_rx: Receiver<InputCommand>,
) -> String {
    #[cfg(feature = "unicorn")]
    let mut card_root = entry.gizmondo_storage_card_root(library_root);
    #[cfg(not(feature = "unicorn"))]
    let card_root = entry.gizmondo_storage_card_root(library_root);
    if is_gizmondo_game(entry, library_root)
        && entry.settings.storage_card_dir.is_some()
        && !card_root.is_dir()
    {
        let reason = format!("SD Card folder does not exist: {}", card_root.display());
        let diagnostic =
            pocket_library::session_diagnostic::startup_failure(reason.clone(), Vec::new());
        return serde_json::json!({"summary": reason, "diagnostic": diagnostic}).to_string();
    }
    #[cfg(feature = "unicorn")]
    let mut receiver = input_rx;
    #[cfg(not(feature = "unicorn"))]
    let receiver = input_rx;
    #[cfg(feature = "unicorn")]
    let mut selected = entry.clone();
    #[cfg(not(feature = "unicorn"))]
    let selected = entry.clone();
    #[cfg(feature = "unicorn")]
    let mut saved = None;
    loop {
        let mut hook = SessionHook::new(Arc::clone(state), receiver);
        #[cfg(feature = "unicorn")]
        {
            if let Some(prepared) = saved.take() {
                let prepared: pocket_session::snapshot::PreparedRestore = prepared;
                let target = prepared.install(&mut hook.snapshots);
                selected = target.context.game;
                card_root = target.context.card;
                selected.executable =
                    selected.child_executable_reference(library_root, &target.executable);
                *state.restore_notice.lock().unwrap() = Some(target.timestamp);
            }
        }
        #[cfg(feature = "unicorn")]
        let guest = hook.snapshots.program_path().map(str::to_owned);
        #[cfg(not(feature = "unicorn"))]
        let guest: Option<String> = None;
        let ((summary, code), log) = pocket_library::session_diagnostic::capture(|| {
            run_process(
                library_root,
                &selected,
                &card_root,
                guest.as_deref(),
                None,
                None,
                None,
                &mut hook,
            )
        });
        #[cfg(feature = "unicorn")]
        if state.restore_requested.swap(false, Ordering::AcqRel)
            && !state.user_stop.load(Ordering::Acquire)
        {
            let next = state
                .prepared_restore
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| "Missing validated snapshot".to_owned());
            match next {
                Ok(prepared) => {
                    // All old CPU/native jobs have joined before resetting stop or
                    // reusing the persistent Android presentation root.
                    saved = Some(prepared);
                    receiver = hook.take_input_receiver();
                    state.latest_frame.lock().unwrap().take();
                    state.presentation_stats.lock().unwrap().take();
                    state.audio.lock().unwrap().take();
                    state.session_error.lock().unwrap().take();
                    state.stop_all.store(false, Ordering::Release);
                    continue;
                }
                Err(error) => {
                    let diagnostic =
                        pocket_library::session_diagnostic::snapshot_failure(true, error, summary);
                    state.snapshot_busy.store(false, Ordering::Release);
                    return serde_json::json!({"summary":diagnostic.reason, "diagnostic":diagnostic}).to_string();
                }
            }
        }
        let peer_error = state.session_error.lock().unwrap().clone();
        let diagnostic = pocket_library::session_diagnostic::classify(
            state.user_stop.load(Ordering::Acquire),
            hook.started,
            code,
            hook.startup_exit,
            hook.runtime_error.as_deref().or(peer_error.as_deref()),
            &summary,
            log,
        );
        return serde_json::json!({"summary":summary, "diagnostic":diagnostic}).to_string();
    }
}

#[derive(Clone)]
struct LaunchContext {
    #[cfg(feature = "unicorn")]
    config: pocket_library::LauncherConfig,
    library_root: PathBuf,
    entry: GameEntry,
    card_root: PathBuf,
}

impl LaunchContext {
    fn child_executable_reference(
        &self,
        request: &pocket_core::kernel::ProcessLaunch,
    ) -> Result<PathBuf, String> {
        pocket_session::gizmondo_profile::child_executable_reference(
            &self.entry,
            &self.library_root,
            &self.card_root,
            request,
        )
    }
}

struct ProcessStartup {
    ack: Option<Sender<Result<(), u32>>>,
    table: HandleTable,
    command_line: String,
    error: u32,
}
impl Drop for ProcessStartup {
    fn drop(&mut self) {
        if let Some(ack) = self.ack.take() {
            let _ = ack.send(Err(self.error));
        }
    }
}

fn run_process(
    library_root: &std::path::Path,
    entry: &GameEntry,
    card_root: &std::path::Path,
    guest_path: Option<&str>,
    inherited_ram: Option<MemoryDivision>,
    handle_context: Option<ProcessHandleContext>,
    startup: Option<ProcessStartup>,
    hook: &mut SessionHook,
) -> (String, u32) {
    let bridge = hook.state.presentation.clone();
    let source = bridge.as_ref().and_then(|p| p.source());
    let enabled = bridge
        .as_ref()
        .map(|p| p.enabled.clone())
        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    let result = pocket_core::winceapi::gles::with_shared_context_source(source, || {
        pocket_core::winceapi::gles::with_shared_frame_export(enabled, || {
            run_process_inner(
                library_root,
                entry,
                card_root,
                guest_path,
                inherited_ram,
                handle_context,
                startup,
                hook,
            )
        })
    });
    #[cfg(feature = "unicorn")]
    if let Some(group) = &hook.snapshots.restore_group {
        group.cancel(format!(
            "process stopped before device restore completed: {}",
            result.0
        ));
    }
    result
}
fn run_process_inner(
    library_root: &std::path::Path,
    entry: &GameEntry,
    card_root: &std::path::Path,
    guest_path: Option<&str>,
    inherited_ram: Option<MemoryDivision>,
    handle_context: Option<ProcessHandleContext>,
    mut startup: Option<ProcessStartup>,
    hook: &mut SessionHook,
) -> (String, u32) {
    let state = Arc::clone(&hook.state);
    let mut summary_lines = vec![
        format!("Application: {}", entry.display_name),
        format!("Backend: {}", entry.settings.cpu_backend.label()),
    ];
    let exe = if guest_path.is_some() {
        entry.executable_path(library_root)
    } else {
        entry.launch_path(library_root)
    };
    let image = pocket_core::pe::load_file(&exe);
    let machine = image
        .as_ref()
        .map(|image| image.machine)
        .unwrap_or(pocket_core::pe::machine::ARM);
    summary_lines.push(format!("Executable: {}", exe.display()));

    let launcher_config = {
        #[cfg(feature = "unicorn")]
        let pinned = hook.snapshots.launch_config.clone();
        #[cfg(not(feature = "unicorn"))]
        let pinned: Option<pocket_library::LauncherConfig> = None;
        let config = pinned.unwrap_or_else(|| {
            pocket_library::Library::open(library_root)
                .map(|l| l.config().clone())
                .unwrap_or_default()
        });
        #[cfg(feature = "unicorn")]
        let config = {
            let mut config = config;
            hook.snapshots.pin_vfp_mode(&mut config);
            config
        };
        config
    };

    if !entry.is_windows_ce() {
        hook.smartphone_keypad =
            entry.settings.pocketpc_phone_softkeys && !is_gizmondo_game(entry, library_root);
        hook.accelerometer_keys.configure(
            entry.settings.accelerometer_arrows,
            (entry.settings.rotation.degrees() / 90) as u8,
        );
        if !is_gizmondo_game(entry, library_root)
            && entry.settings.accelerometer_output == pocket_library::AccelerometerOutput::Stick
        {
            hook.accelerometer_keys.set_aim(
                launcher_config.stylus_stick.clone(),
                (240, 320),
                entry.settings.controls_mode() == pocket_library::stylus_grid::ControlsMode::Zones,
            );
        }
    }
    hook.launch_context = Some(LaunchContext {
        #[cfg(feature = "unicorn")]
        config: launcher_config.clone(),
        library_root: library_root.to_path_buf(),
        entry: entry.clone(),
        card_root: card_root.to_path_buf(),
    });
    // Route IL applications through the managed runtime before selecting a native CPU.
    if let Ok(image) = &image {
        if let Some(runtime) = &image.managed_runtime {
            let screen = entry.settings.screen.resolve_image(Some(image));
            if guest_path.is_none() || hook.has_managed_restore() {
                return run_compact_framework(
                    &exe,
                    entry,
                    library_root,
                    &launcher_config,
                    hook,
                    screen,
                );
            }
            summary_lines.push(format!("Unsupported managed child process ({runtime})."));
            return (summary_lines.join("\n"), 0xc0000135);
        }
    }

    // Same Stub→Unicorn promotion logic as `pocket_desktop::runner`:
    // a user who clicks "Run" wants the real ARM core regardless of
    // what is persisted in their library.json.
    let requested_backend = entry.settings.cpu_backend;
    let mut effective_backend = requested_backend;
    let unicorn = build_unicorn_for_machine(machine, launcher_config.experimental_vfp);
    let mut emu = match requested_backend {
        CpuBackendPref::Unicorn => match unicorn {
            Ok(emu) => emu,
            Err(e) => {
                summary_lines.push(format!("Unicorn unavailable: {e}"));
                return (summary_lines.join("\n"), 0xc0000135);
            }
        },
        CpuBackendPref::Stub => match unicorn {
            Ok(emu) => {
                summary_lines.push(
                    "Saved CPU backend was Stub (trace-only); promoting to \
                     Unicorn so the game can actually execute."
                        .to_string(),
                );
                effective_backend = CpuBackendPref::Unicorn;
                emu
            }
            Err(e) => return (format!("Unicorn unavailable: {e}"), 0xc0000135),
        },
    };
    summary_lines.push(format!("Effective backend: {}", effective_backend.label()));
    emu.set_frame_rate_limit(entry.settings.effective_frame_rate_limit(&launcher_config));
    emu.max_slices = entry.settings.max_slices;
    emu.instruction_budget_per_slice = entry.settings.instructions_per_slice;

    let is_gizmondo = is_gizmondo_game(entry, library_root);
    let ce_image = match pocket_session::ce::prepare(
        &mut emu,
        entry,
        library_root,
        &mut hook.ce_environment,
    ) {
        Ok(image) => image,
        Err(error) => {
            return (
                format!("Cannot initialize Windows CE image: {error:#}"),
                0xc0000135,
            );
        }
    };
    if let Err(e) = pocket_session::ce::load_executable(&mut emu, entry, library_root, &exe) {
        summary_lines.push(format!("load_pe failed: {e:#}"));
        return (summary_lines.join("\n"), 0xc0000135);
    }

    emu.set_pocket_pc_input(!is_gizmondo);
    if is_gizmondo {
        emu.set_gizmondo_platform_identity();
    }
    emu.set_gizmondo_audio_compatibility(is_gizmondo);
    if let Some(process) = emu.process_mut() {
        process.state.accelerometer_to_arrows =
            !entry.is_windows_ce() && entry.settings.accelerometer_arrows.enabled();
        if !is_gizmondo && !entry.is_windows_ce() {
            process.state.virtual_tilt_axes = entry.settings.effective_tilt_axes(&launcher_config);
        }
        process.state.touch_steering.enabled = !is_gizmondo
            && !entry.is_windows_ce()
            && (entry.settings.controls_mode() == pocket_library::stylus_grid::ControlsMode::Zones);
    }
    if !is_gizmondo && !entry.is_windows_ce() {
        let state = Arc::clone(&hook.state);
        emu.configure_pocketpc_dependencies(library_root, move |message| {
            if let Ok(mut notices) = state.dependency_notices.lock() {
                notices.push_back(message);
            }
        });
    }
    if is_gizmondo {
        if let Ok(image) = &image {
            crate::colors_trace::install(&mut emu, image);
        }
    }
    if let Some(context) = handle_context {
        context.table.defer_process_exit();
        if let Err(error) = emu
            .process_mut()
            .unwrap()
            .state
            .attach_handle_context(context)
        {
            if let Some(startup) = startup.as_mut() {
                startup.error = 8;
            }
            summary_lines.push(format!("Cannot inherit process resources: {error}"));
            return (summary_lines.join("\n"), 0xc0000017);
        }
    }
    let ram = inherited_ram.or_else(|| is_gizmondo.then(MemoryDivision::gizmondo_sdk_default));
    if !emu.set_memory_division(ram) {
        if let Some(startup) = startup.as_mut() {
            startup.error = 8;
        }
        summary_lines.push("Insufficient device RAM to load process".to_string());
        return (summary_lines.join("\n"), 0xc0000135);
    }
    if !is_gizmondo && !entry.is_windows_ce() {
        if let Err(error) = emu.configure_pocketpc_storage(library_root) {
            if let Some(startup) = startup.as_mut() {
                startup.error = 29;
            }
            return (format!("Cannot initialize PocketPC storage: {error:#}"), 29);
        }
    }
    if entry.is_gizmondo_shell() {
        if let Err(error) =
            pocket_session::gizmondo_profile::configure(&mut emu, entry, library_root, card_root)
        {
            if let Some(startup) = startup.as_mut() {
                startup.error = 29;
            }
            summary_lines.push(format!("Cannot mount Gizmondo profile: {error:#}"));
            return (summary_lines.join("\n"), 29);
        }
    }

    if !is_gizmondo {
        if let Err(error) = emu.set_pocketpc_processor(&launcher_config.pocketpc_processor) {
            log::warn!("{error}; using default PXA270 identity");
            let _ = emu.set_pocketpc_processor("pxa270");
        }
    }
    let profile = entry.settings.gpu_compatibility_profile;
    let programmable = !is_gizmondo
        && (profile.programmable_gles()
            || image
                .as_ref()
                .is_ok_and(pocket_library::uses_programmable_gles));
    let _pack = pocket_session::graphics_pack::enter(library_root, entry);
    emu.set_gpu_renderer(launcher_config.gpu_renderer);
    emu.set_gizmondo_goforce_driver(is_gizmondo);
    emu.set_programmable_gles(programmable);
    emu.set_goforce_5500_profile(!is_gizmondo && profile.nvidia_combiners());
    emu.set_nv_combiner_allowed(is_gizmondo || profile.nvidia_combiners());
    emu.set_intel2700g_profile(!is_gizmondo && profile.intel_depth_bias());
    emu.set_gles_internal_resolution(launcher_config.gles_internal_resolution);
    emu.set_unimplemented_api_sink(Box::new(
        pocket_core::winceapi::unimplemented_log::UnimplementedLog::new(
            library_root.join("pockethle-unimplemented.log"),
            entry.display_name.clone(),
            exe.display().to_string(),
            Arc::new(std::sync::atomic::AtomicBool::new(
                launcher_config.log_unimplemented_apis,
            )),
        ),
    ));
    log::set_max_level(match launcher_config.verbosity {
        0 => log::LevelFilter::Warn,
        1 => log::LevelFilter::Info,
        2 => log::LevelFilter::Debug,
        _ => log::LevelFilter::Trace,
    });
    use pocket_session::devices::{Devices, SetupError};
    let devices = Devices::new(entry, library_root, &launcher_config, is_gizmondo);
    if let Some(process) = emu.process_mut() {
        hook.colors_random_gps = devices.random_gps_config();
        if let Err(error) = devices.apply(
            &mut process.state,
            ce_image.as_deref(),
            guest_path.is_none(),
        ) {
            let code = match &error {
                SetupError::Gps(_) | SetupError::Identity(_) => 0xc000000d,
                SetupError::Registry(_) | SetupError::Colors(_) => 0xc0000135,
            };
            summary_lines.push(error.to_string());
            return (summary_lines.join("\n"), code);
        }
    }
    if !is_gizmondo {
        if let Err(error) = emu
            .set_pocketpc_identity(
                &entry.settings.pocketpc_owner_name,
                &entry.settings.pocketpc_device_name,
                &entry.settings.pocketpc_device_id,
            )
            .and_then(|_| emu.set_pocketpc_preset_hex(&entry.settings.pocketpc_preset_id))
            .and_then(|_| emu.set_pocketpc_random_seed(&entry.settings.pocketpc_random_seed))
            .and_then(|_| {
                emu.set_pocketpc_oem_identity(
                    &entry.settings.pocketpc_oem_info,
                    &entry.settings.pocketpc_platform_type,
                )
            })
        {
            summary_lines.push(format!("Invalid PocketPC identity: {error}"));
            return (summary_lines.join("\n"), 87);
        }
    }
    for value in &entry.registry {
        let registry_value = if let Some(text) = value.string.as_deref() {
            pocket_core::kernel::registry::RegistryValue::Sz(text.to_string())
        } else if let Some(number) = value.dword {
            pocket_core::kernel::registry::RegistryValue::Dword(number)
        } else {
            continue;
        };
        let saved = emu
            .process()
            .and_then(|p| p.state.registry.value(&value.key, &value.name));
        if saved.is_none() || value.name.eq_ignore_ascii_case("InstallDir") {
            emu.set_registry_value(&value.key, &value.name, registry_value);
        }
    }
    if let Some((key, dir)) = pocket_library::cab_defaults::missing_save_dir(&entry.registry) {
        if let Some(process) = emu.process_mut() {
            process.state.registry.apply_cab_save_default(key, dir);
        }
    }

    // The tap has to be published before the guest runs: the Kotlin
    // feeder thread starts polling as soon as the surface is up.
    if guest_path.is_none() {
        if let Ok(mut slot) = state.audio.lock() {
            *slot = emu.audio_tap();
        }
    }
    emu.start_audio();
    let (screen_width, screen_height) = if is_gizmondo {
        entry.settings.screen.gizmondo_size()
    } else {
        entry.settings.screen.resolve_image(image.as_ref().ok())
    };
    emu.set_screen_size(screen_width, screen_height);
    if !is_gizmondo {
        emu.set_egl_surface_format(entry.settings.egl_surface_format);
    }
    emu.set_pocketpc_gapi_columns(if is_gizmondo {
        (screen_width, screen_height) == (320, 240)
            && image
                .as_ref()
                .ok()
                .is_some_and(pocket_library::analysis::uses_rotated_gizmondo_lcd)
    } else {
        entry.settings.pocketpc_gapi_columns
    });
    if launcher_config.show_ips {
        if let Some(process) = emu.process_mut() {
            process.state.framebuffer.enable_ips();
        }
    }
    summary_lines.push(format!("Screen: {screen_width}x{screen_height}"));
    let extracted = entry.extracted_dir(library_root);

    if !entry.is_windows_ce() && !entry.is_gizmondo_shell() {
        emu.mount_read_only_dir("\\Application\\", &extracted);
        emu.mount_read_only_dir("\\Program Files\\", &extracted);
        emu.mount_read_only_dir("\\Program Files\\Game\\", &extracted);
        if is_gizmondo {
            let flash_disk = entry.gizmondo_flash_dir(library_root);
            emu.mount_save_dir("\\Flash Disk\\", &flash_disk);
            summary_lines.push(format!(
                "Mounted Gizmondo Flash Disk at {}",
                flash_disk.display()
            ));
            emu.mount_read_only_dir("\\SD Card\\", card_root);
            emu.mount_read_only_dir("\\Storage Card\\", card_root);
            if entry.settings.storage_card_dir.is_none() {
                emu.mount_read_only_dir("\\SD Card\\Game\\", &extracted);
                emu.mount_read_only_dir("\\Storage Card\\Game\\", &extracted);
            }
            log::info!("Gizmondo SD Card directory: {}", card_root.display());
            summary_lines.push(format!(
                "Mounted Gizmondo SD-card layout at {}",
                card_root.display()
            ));
        }
        for (prefix, directory) in entry.install_mounts(library_root) {
            emu.mount_read_only_dir(&prefix, directory);
        }
        let origin = if startup.is_some() {
            pocket_library::LaunchOrigin::Child
        } else {
            pocket_library::LaunchOrigin::Library
        };
        if let Some(defaults) = entry.launch_defaults(library_root, origin) {
            let paths = defaults.paths;
            emu.mount_read_only_dir(
                &paths.install_prefix,
                entry.install_mount_dir(library_root, &paths.install_prefix),
            );
            emu.set_module_path(&paths.module_path);
            emu.set_default_dir(&paths.working_dir);
            if let Some(args) = defaults.arguments {
                if let Err(error) = emu.set_startup_command_line(&args) {
                    summary_lines.push(format!("Portable arguments unavailable: {error:#}"));
                }
            }
            let save_dir = entry.save_dir(library_root);
            emu.mount_save_dir(&paths.save_prefix, &save_dir);
            if let Some(alias) = &paths.save_alias {
                emu.mount_save_dir(alias, &save_dir);
                summary_lines.push(format!("CAB writable alias: {alias}"));
            }
            summary_lines.push(format!("Module path: {}", paths.module_path));
            if let Some(process) = emu.process_mut() {
                process.state.cedb.path = Some(save_dir.join("cedb-contacts.json"));
            }
            summary_lines.push(format!(
                "Save data: {} -> {:?}",
                save_dir.display(),
                paths.save_prefix
            ));
        }
        if is_gizmondo {
            for (prefix, directory) in entry.gizmondo_card_save_mounts(library_root) {
                emu.mount_save_dir(&prefix, directory);
            }
        }
        if !is_gizmondo {
            for (prefix, directory) in entry.application_data_mounts(library_root) {
                emu.mount_isolated_save_dir(&prefix, directory);
            }
        }
        if entry.my_documents_uses_separate_directory(library_root) {
            emu.mount_isolated_save_dir(
                r"\My Documents",
                entry.save_dir(library_root).join("my-documents"),
            );
        }
        if !is_gizmondo && entry.source_cab.to_ascii_lowercase().ends_with(".cab") {
            if let Some(install_dir) = entry.install_dir.as_deref() {
                match emu.complete_cab_registry_setup(&extracted, install_dir) {
                    Ok(count) if count != 0 => {
                        summary_lines.push(format!("CAB registry setup completed: {count}"))
                    }
                    Ok(_) => {}
                    Err(error) => {
                        log::warn!("CAB registry setup failed: {error:#}");
                        summary_lines.push(format!("CAB registry setup failed: {error:#}"));
                    }
                }
            }
        }
        // Keep the executable's directory inside the card, as on desktop. Native
        // DLLs use GetModuleFileName to locate their configuration and assets.
    }
    if is_gizmondo && !entry.is_gizmondo_shell() {
        if let Some(guest_exe) = entry.gizmondo_guest_exe_path(library_root) {
            emu.set_module_path(&guest_exe);
            if let Some((directory, _)) = guest_exe.rsplit_once('\\') {
                emu.set_default_dir(&format!("{directory}\\"));
            }
            log::info!("Gizmondo module path: {guest_exe}");
            summary_lines.push(format!("Module path: {guest_exe}"));
        }
    }
    // Match the desktop GUI: a real user is in the loop, so don't
    // auto-fire WM_QUIT after a fixed number of synthetic messages.
    emu.set_synthetic_message_budget(0);

    if let Some(guest_path) = guest_path {
        emu.set_module_path(guest_path);
        if let Some((directory, _)) = guest_path.rsplit_once('\\') {
            emu.set_default_dir(&format!("{directory}\\"));
        }
    }
    let kernel = &mut emu.process_mut().unwrap().state;
    kernel.process_launch_enabled = true;
    hook.pid = kernel.object_handles.process_id();

    if let Some(startup) = startup.as_mut() {
        if let Err(error) = emu.set_startup_command_line(&startup.command_line) {
            startup.error = 8;
            return (
                format!("Cannot initialize child command line: {error:#}"),
                0xc0000017,
            );
        }
        if let Some(ack) = startup.ack.take() {
            let _ = ack.send(Ok(()));
        }
        // Commit PROCESS_INFORMATION before any child instruction can execute.
        while !startup.table.start_allowed() && !hook.stop_all.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        if hook.stop_all.load(Ordering::Acquire) {
            emu.process_mut().unwrap().state.should_stop = true;
        }
    }
    #[cfg(feature = "unicorn")]
    let restored = match hook
        .snapshots
        .restore
        .take()
        .map(|saved| pocket_session::snapshot::restore(hook, &mut emu, saved))
        .transpose()
    {
        Ok(restored) => restored,
        Err(error) => {
            let reason = format!("Cannot restore snapshot: {error:#}");
            if let Some(group) = &hook.snapshots.restore_group {
                group.cancel(reason.clone());
            }
            hook.runtime_error = Some(reason.clone());
            hook.state
                .session_error
                .lock()
                .unwrap()
                .get_or_insert(reason.clone());
            hook.stop_all.store(true, Ordering::Release);
            drop(emu);
            hook.finish_children();
            return (reason, 13);
        }
    };
    #[cfg(feature = "unicorn")]
    {
        hook.pid = emu.process().unwrap().state.object_handles.process_id();
        if let Err(error) = hook.snapshots.register(hook.pid) {
            hook.runtime_error = Some(error.clone());
            drop(emu);
            hook.finish_children();
            return (error, 13);
        }
    }
    #[cfg(feature = "unicorn")]
    let _attachment = if let Some(environment) = hook
        .ce_environment
        .as_ref()
        .filter(|_| guest_path.is_none())
    {
        hook.state
            .dock
            .attach(
                environment.attach_services(
                    pocket_core::activesync::Device::capture(
                        &emu.process().unwrap().state,
                        ce_image.clone(),
                    )
                    .after_restore(restored.is_some())
                    .with_library(&library_root.join(entry.relative_dir()), &entry.id),
                    hook.foreground.clone(),
                ),
            )
            .map_err(|e| log::warn!("ActSync unavailable: {e}"))
            .ok()
    } else {
        None
    };
    let ce_view = hook.ce_environment.as_ref().map(|environment| {
        environment.bind_keyboard(hook.pid, &mut emu.process_mut().unwrap().state);
        environment.lease(hook.pid, hook.foreground.clone())
    });
    hook.started = true;
    #[cfg(feature = "unicorn")]
    let fresh = restored.is_none();
    #[cfg(not(feature = "unicorn"))]
    let fresh = true;
    let watch = fresh
        && !is_gizmondo
        && !entry.is_windows_ce()
        && entry.source_cab.to_ascii_lowercase().ends_with(".cab");
    let history = watch.then(|| {
        pocket_core::winceapi::startup_trace::Capture::start(
            pocket_library::session_diagnostic::STARTUP_DIAGNOSTIC_WINDOW,
        )
    });
    let started_at = std::time::Instant::now();
    #[cfg(feature = "unicorn")]
    let run_result = if let Some(restored) = restored {
        emu.run_restored(restored, hook)
    } else {
        emu.run_with_hook(hook)
    };
    #[cfg(not(feature = "unicorn"))]
    let run_result = emu.run_with_hook(hook);
    let elapsed = started_at.elapsed();
    let early = elapsed < pocket_library::session_diagnostic::STARTUP_DIAGNOSTIC_WINDOW;
    let events = history.map(|h| h.finish()).unwrap_or_default();
    if let Err(error) = &run_result {
        hook.runtime_error = Some(format!("{error:#}"));
    }
    if let Some(error) = &hook.runtime_error {
        hook.state
            .session_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| error.clone());
        hook.stop_all.store(true, Ordering::Release);
    }
    match &run_result {
        Ok(()) => summary_lines.push("Emulator exited cleanly.".to_string()),
        Err(e) => summary_lines.push(format!("Emulator stopped: {e:#}")),
    }
    emu.stop_audio();
    if let Some(process) = emu.process() {
        if let Err(e) = process.state.registry.flush() {
            summary_lines.push(format!("Cannot save device registry: {e}"));
            log::error!("Cannot save device registry: {e}");
        }
    }

    let mut final_image = false;
    // Push one last framebuffer so the UI ends up showing whatever
    // the guest left on screen even if it stopped between frames.
    if let Some(p) = emu.process_mut() {
        match p.state.presentation_framebuffer() {
            Ok(frame)
                if !frame.is_all_black() && hook.foreground.load(Ordering::Acquire) == hook.pid =>
            {
                final_image = true;
                push_frame(&state, FrameSnapshot::from_framebuffer(&frame));
            }
            Err(error) => log::error!("final presentation failed: {error}"),
            _ => {}
        }
    }

    let code = if run_result.is_ok() {
        emu.process()
            .and_then(|p| p.state.process_exit_code)
            .unwrap_or(0)
    } else {
        0xc0000005
    };
    let blank = !hook.saw_non_black && !final_image;
    hook.startup_exit = pocket_library::session_diagnostic::ExitPhase::for_session(
        elapsed,
        watch && !hook.launched_child,
        blank,
    );
    if watch && (early || run_result.is_err()) {
        summary_lines.push(format!(
            "Startup: {} ms, no image: {blank}",
            elapsed.as_millis()
        ));
        summary_lines.extend(events);
    }
    // RAMTEST's orphan waits for its parent while remaining alive itself.
    // Refund private RAM and publish parent completion BEFORE joining children.
    let table = emu.process().map(|p| p.state.object_handles.clone());
    drop(emu);
    drop(ce_view);
    pocket_core::winceapi::gles::deferred_frame::release_reader();
    if let Some(table) = table {
        table.complete_process_exit(code);
    }
    #[cfg(feature = "unicorn")]
    {
        hook.snapshots.participant = None;
    }
    hook.finish_children();
    (summary_lines.join("\n"), code)
}

#[cfg(feature = "unicorn")]
fn build_unicorn_for_machine(machine: u16, experimental_vfp: bool) -> anyhow::Result<Emulator> {
    if matches!(
        machine,
        pocket_core::pe::machine::MIPS_R3000 | pocket_core::pe::machine::MIPS_R4000
    ) {
        Emulator::with_unicorn_cpu_for_arch(pocket_core::cpu::Arch::Mips)
    } else {
        Emulator::with_unicorn_vfp_mode(pocket_core::cpu::Arch::Arm, experimental_vfp)
    }
}

#[cfg(not(feature = "unicorn"))]
fn build_unicorn_for_machine(_machine: u16, _experimental_vfp: bool) -> anyhow::Result<Emulator> {
    Err(anyhow::anyhow!(
        "binary was not compiled with the `unicorn` feature"
    ))
}

fn run_compact_framework(
    exe: &std::path::Path,
    entry: &GameEntry,
    library_root: &std::path::Path,
    config: &pocket_library::LauncherConfig,
    hook: &mut SessionHook,
    size: (u32, u32),
) -> (String, u32) {
    let tilt = entry.settings.effective_tilt_axes(config);
    hook.accelerometer_keys.set_size(size);
    let rx = hook.take_input_receiver();
    let stop_all = Arc::clone(&hook.stop_all);
    let state = Arc::clone(&hook.state);
    let mut presented = false;
    let result = pocket_netcf::host::run(
        exe,
        pocket_netcf::host::Options {
            accelerometer_to_arrows: entry.settings.accelerometer_arrows.enabled(),
            size,
            restore: {
                #[cfg(feature = "unicorn")]
                {
                    hook.snapshots.managed_restore.take()
                }
                #[cfg(not(feature = "unicorn"))]
                {
                    None
                }
            },
            save_root: Some(entry.save_dir(library_root)),
            guest_path: entry
                .guest_launch_paths(library_root)
                .map(|paths| paths.module_path),
            tilt,
            gpu_renderer: config.gpu_renderer,
            gles_internal_resolution: config.gles_internal_resolution,
            frame_rate_limit: entry.settings.effective_frame_rate_limit(config),
        },
        |events, _captures| {
            if stop_all.load(Ordering::Acquire) {
                return if state.restore_requested.load(Ordering::Acquire) {
                    pocket_netcf::host::Poll::Discard
                } else {
                    pocket_netcf::host::Poll::Stop
                };
            }
            loop {
                match rx.try_recv() {
                    Ok(InputCommand::Input(event)) => {
                        if let Some(event) = hook.accelerometer_keys.accept(
                            pocket_session::input::smartphone_keypad(event, hook.smartphone_keypad),
                        ) {
                            events.push(event);
                        }
                    }
                    Ok(InputCommand::Stop) | Err(TryRecvError::Disconnected) => {
                        return pocket_netcf::host::Poll::Stop
                    }
                    Ok(InputCommand::SystemMedia(_)) => {}
                    Ok(InputCommand::Snapshot { restore }) => hook.snapshot_command(restore),
                    Err(TryRecvError::Empty) => break,
                }
            }
            let mut sensor_events = std::collections::VecDeque::new();
            hook.accelerometer_keys.poll(true, &mut sensor_events);
            events.extend(sensor_events);
            #[cfg(feature = "unicorn")]
            pocket_session::snapshot::queue_managed_captures(hook, _captures);
            if state.restore_requested.load(Ordering::Acquire) {
                pocket_netcf::host::Poll::Discard
            } else {
                pocket_netcf::host::Poll::Continue
            }
        },
        |frame| {
            push_frame(&state, FrameSnapshot::from_framebuffer(frame));
            presented = true;
        },
        |audio| {
            if let Ok(mut slot) = state.audio.lock() {
                *slot = Some(audio.tap());
            }
        },
    );
    if let Ok(mut slot) = state.audio.lock() {
        *slot = None;
    }
    // Cold restore reuses the JNI session's original input channel.
    hook.input_rx = Arc::new(Mutex::new(rx));
    hook.started = presented;
    hook.runtime_error = result.as_ref().err().cloned();
    match result {
        Ok(()) => ("Compact Framework session ended.".into(), 0),
        Err(error) => (error, 0xc0000135),
    }
}

pub(crate) fn push_frame(state: &Arc<SessionState>, frame: FrameSnapshot) {
    if let Some(timestamp) = state
        .restore_notice
        .lock()
        .ok()
        .and_then(|mut value| value.take())
    {
        state
            .snapshot_notices
            .lock()
            .unwrap()
            .push_back(serde_json::json!({"action":"restored", "timestamp":timestamp}).to_string());
        state.snapshot_busy.store(false, Ordering::Release);
    }
    if let Ok(mut stats) = state.presentation_stats.lock() {
        *stats = Some(frame.presentation_stats.clone());
    }
    let old = state
        .latest_frame
        .lock()
        .ok()
        .and_then(|mut slot| slot.replace(frame));
    drop(old);
}

/// Bridges the UI thread (Kotlin) and the running emulator on the
/// worker thread.
struct SessionHook {
    #[cfg(feature = "unicorn")]
    snapshots: pocket_session::snapshot::ProcessSnapshots,
    media_input: SystemMediaInput,
    media_commands: Vec<SystemMediaCommand>,
    colors_random_gps: Option<pocket_library::LauncherConfig>,
    geofence_down: bool,
    state: Arc<SessionState>,
    input_rx: Arc<Mutex<Receiver<InputCommand>>>,
    stop_all: Arc<AtomicBool>,
    foreground: Arc<AtomicU32>,
    pid: u32,
    children: Vec<ChildJob<(String, u32)>>,
    launch_context: Option<LaunchContext>,
    smartphone_keypad: bool,
    ce_environment: Option<pocket_session::ce::Environment>,
    accelerometer_keys: pocket_session::input::AccelerometerKeys,
    last_frame: u64,
    last_overlay: u64,
    input_disconnected: bool,
    last_emit_at: Option<Instant>,
    last_shared: Option<bool>,
    scratch: Vec<u8>,
    saw_non_black: bool,
    started: bool,
    startup_exit: pocket_library::session_diagnostic::ExitPhase,
    launched_child: bool,
    runtime_error: Option<String>,
}

fn snapshot_failure(restore: bool, error: String) -> String {
    let diagnostic =
        pocket_library::session_diagnostic::snapshot_failure(restore, error, String::new());
    serde_json::json!({"action":"error", "diagnostic":diagnostic}).to_string()
}

impl SessionHook {
    fn has_managed_restore(&self) -> bool {
        #[cfg(feature = "unicorn")]
        {
            self.snapshots.managed_restore.is_some()
        }
        #[cfg(not(feature = "unicorn"))]
        {
            false
        }
    }
    fn snapshot_command(&mut self, restore: bool) {
        #[cfg(feature = "unicorn")]
        {
            if restore {
                let result = <Self as pocket_session::snapshot::Host>::launch_context(self)
                    .ok_or_else(|| "Missing snapshot launch context".to_owned())
                    .and_then(|mut context| {
                        let library = pocket_library::Library::open(&context.library)
                            .map_err(|e| e.to_string())?;
                        context.config = library.config().clone();
                        context.game = library
                            .get(&context.game.id)
                            .cloned()
                            .ok_or("Snapshot game is no longer in the library")?;
                        context.card = context.game.gizmondo_storage_card_root(&context.library);
                        pocket_session::snapshot::prepare_async(context)
                    });
                match result {
                    Ok(receiver) => *self.state.preparation.lock().unwrap() = Some(receiver),
                    Err(error) => self.state.reject_snapshot(true, &error),
                }
            } else {
                let (reply, receiver) = channel();
                *self.state.snapshot_replies.lock().unwrap() = Some(receiver);
                self.snapshots.requests.push(reply);
            }
        }
        #[cfg(not(feature = "unicorn"))]
        {
            self.state.snapshot_busy.store(false, Ordering::Release);
            self.state
                .snapshot_notices
                .lock()
                .unwrap()
                .push_back(snapshot_failure(
                    restore,
                    "Snapshots require the Unicorn ARM backend".into(),
                ));
        }
    }
    fn queue_input(
        &mut self,
        ev: InputEvent,
        gps: &pocket_core::kernel::gps::Service,
        pending: &mut std::collections::VecDeque<InputEvent>,
    ) {
        match ev {
            InputEvent::KeyDown { vk: 0x73 } => {
                if !self.geofence_down {
                    if let Some(config) = self.colors_random_gps.as_ref() {
                        if let Some(position) = config.simulated_gps_position() {
                            if gps.set_fixed_position(Some(position)).is_ok() {
                                if let Ok(mut slot) = self.state.gps_notice.lock() {
                                    *slot = Some(position);
                                }
                            }
                        }
                    }
                }
                self.geofence_down = true;
            }
            InputEvent::KeyUp { vk: 0x73 } => self.geofence_down = false,
            _ => {}
        }
        // The simulator action supplements, rather than consumes, the hardware key.
        pending.push_back(ev);
    }

    fn run_pending_child(&mut self, state: &mut KernelState) {
        let Some(request) = state.take_process_launch() else {
            return;
        };
        self.launched_child = true;
        #[cfg(feature = "unicorn")]
        if !request.concurrent {
            state.pending_process_launch = Some(request);
            self.snapshots.synchronous_launch = true;
            return;
        }
        let context = self.launch_context.clone();
        let executable_reference = context
            .as_ref()
            .ok_or_else(|| "missing runner context".to_string())
            .and_then(|context| context.child_executable_reference(&request));
        if let Err(reason) = &executable_reference {
            log::warn!(
                "child launch refused: guest={:?}, executable={}, card_root={:?}: {reason}",
                request.guest_path,
                request.executable.display(),
                context.as_ref().map(|context| &context.card_root),
            );
        }
        if request.concurrent {
            let result = if let (Some(context), Ok(executable_reference)) =
                (context, executable_reference)
            {
                let mut child_game = context.entry.clone();
                child_game.executable = executable_reference;
                child_game.settings.screen = child_game
                    .settings
                    .screen
                    .for_child_display(state.framebuffer.width, state.framebuffer.height);
                let handle_context = state.child_handle_context(request.process_handle).unwrap();
                let table = handle_context.table.clone();
                let child_table = table.clone();
                let parent_pid = self.pid;
                let foreground = self.foreground.clone();
                let mut child_hook = self.child_hook();
                let ram = state.memory_division.clone();
                let command_line = request.command_line.clone();
                let guest_path = request.guest_path.clone();
                let (ready_tx, ready_rx) = std::sync::mpsc::channel();
                let startup = ProcessStartup {
                    ack: Some(ready_tx),
                    table: child_table.clone(),
                    command_line,
                    error: 193,
                };
                let spawned = std::thread::Builder::new()
                    .name(format!("pockethle-process-{}", table.process_id()))
                    .spawn(move || {
                        let result = run_process(
                            &context.library_root,
                            &child_game,
                            &context.card_root,
                            Some(&guest_path),
                            ram,
                            Some(handle_context),
                            Some(startup),
                            &mut child_hook,
                        );
                        child_table.complete_process_exit(result.1);
                        if child_table
                            .exit_code(child_table.process_id(), Some(0))
                            .is_none()
                        {
                            child_table.set_exit(Some(0), result.1);
                        }
                        child_table.mark_inactive();
                        let next = child_table.focus_after_exit(parent_pid);
                        let _ = foreground.compare_exchange(
                            child_table.process_id(),
                            next,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                        result
                    });
                match spawned {
                    Ok(thread) => {
                        self.children.push(ChildJob {
                            table: table.clone(),
                            thread,
                        });
                        match ready_rx.recv_timeout(Duration::from_secs(30)) {
                            Ok(Ok(())) => {
                                self.foreground.store(table.process_id(), Ordering::Release);
                                state.reset_foreground_input();
                                self.accelerometer_keys.reset();
                                Ok(request.process_handle)
                            }
                            Ok(Err(error)) => Err(error),
                            Err(_) => {
                                table.terminate_remote_process(table.process_id(), 0xc0000001);
                                table.allow_start();
                                Err(1460)
                            }
                        }
                    }
                    Err(_) => {
                        table.set_exit(None, 0xc0000017);
                        table.mark_inactive();
                        Err(8)
                    }
                }
            } else {
                if let Some(table) = state.object_handles.child(request.process_handle) {
                    table.mark_inactive();
                }
                Err(5)
            };
            if let Some(key) = request.call_key {
                state.process_launch_results.insert(key, result);
            } else if let Ok(handle) = result {
                if let Some(table) = state.object_handles.child(handle) {
                    table.allow_start();
                }
            } else if let Err(error) = result {
                log::warn!(
                    "CeRunAppAtTime: guest launch failed for {:?}: {error}",
                    request.guest_path
                );
            }
            return;
        }
        #[cfg(not(feature = "unicorn"))]
        {
            let mut exit_code = 0xc0000135;
            if let (Some(context), Ok(executable_reference)) = (context, executable_reference) {
                let mut child_game = context.entry.clone();
                child_game.executable = executable_reference;
                child_game.settings.screen = child_game
                    .settings
                    .screen
                    .for_child_display(state.framebuffer.width, state.framebuffer.height);
                state.audio.suspend_output();
                let saved = pocket_core::suspend_host_session();
                let mut child_hook = self.child_hook();
                let child_pid = state
                    .object_handles
                    .child_id(request.process_handle)
                    .unwrap();
                self.foreground.store(child_pid, Ordering::Release);
                log::info!("parent suspended; entering child {}", request.guest_path);
                let (outcome, code) = run_process(
                    &context.library_root,
                    &child_game,
                    &context.card_root,
                    Some(&request.guest_path),
                    state.memory_division.clone(),
                    state.child_handle_context(request.process_handle),
                    None,
                    &mut child_hook,
                );
                exit_code = code;
                self.foreground.store(self.pid, Ordering::Release);
                self.input_disconnected = child_hook.input_disconnected;

                // run_process has dropped its child Emulator and its media first.
                drop(saved);
                state.audio.resume_output();
                log::info!("child finished with code 0x{exit_code:08x}; resuming preserved parent");
                if exit_code != 0 {
                    log::warn!("child outcome: {}", outcome);
                }
                self.last_frame = 0;
                self.last_overlay = 0;
                self.last_emit_at = None;
                self.saw_non_black = false;
                // Repaint the preserved parent frame even if its counter is static.
                state.framebuffer.frame_counter = state.framebuffer.frame_counter.wrapping_add(1);
                state.reset_foreground_input();
                self.accelerometer_keys.reset();
            }
            if let Some(table) = state.object_handles.child(request.process_handle) {
                table.complete_process_exit(exit_code);
                table.set_exit(Some(0), exit_code);
                table.mark_inactive();
            }
            state.sync_transferred_handles();
            if let Some(child) = state.child_processes.get_mut(&request.process_handle) {
                child.exit_code = Some(exit_code);
            }
            for handle in [request.process_handle, request.thread_handle] {
                if let Some(mut event) = state.events.get_mut(&handle) {
                    event.signalled = true;
                }
            }
        }
    }

    fn finish_children(&mut self) {
        child_jobs::finish(&mut self.children, &self.stop_all);
    }

    fn reap_children(&mut self) {
        child_jobs::reap(&mut self.children);
    }

    fn child_hook(&self) -> Self {
        let (_, input_rx) = channel();
        let mut hook = Self::new(Arc::clone(&self.state), input_rx);
        #[cfg(feature = "unicorn")]
        {
            hook.snapshots = self.snapshots.child();
        }
        hook.input_rx = Arc::clone(&self.input_rx);
        hook.stop_all = Arc::clone(&self.stop_all);
        hook.foreground = Arc::clone(&self.foreground);
        hook.ce_environment = self.ce_environment.clone();
        hook
    }
    fn take_input_receiver(&mut self) -> Receiver<InputCommand> {
        let (_, replacement) = channel();
        Arc::try_unwrap(std::mem::replace(
            &mut self.input_rx,
            Arc::new(Mutex::new(replacement)),
        ))
        .ok()
        .expect("managed root owns its input receiver")
        .into_inner()
        .unwrap()
    }

    fn new(state: Arc<SessionState>, input_rx: Receiver<InputCommand>) -> Self {
        Self {
            #[cfg(feature = "unicorn")]
            snapshots: Default::default(),
            colors_random_gps: None,
            geofence_down: false,
            media_input: SystemMediaInput::default(),
            media_commands: Vec::new(),
            stop_all: Arc::clone(&state.stop_all),
            state,
            input_rx: Arc::new(Mutex::new(input_rx)),
            foreground: Arc::new(AtomicU32::new(1)),
            pid: 1,
            children: Vec::new(),
            launch_context: None,
            smartphone_keypad: false,
            ce_environment: None,
            accelerometer_keys: Default::default(),
            last_frame: 0,
            last_overlay: 0,
            input_disconnected: false,
            last_emit_at: None,
            last_shared: None,
            scratch: Vec::new(),
            saw_non_black: false,
            started: false,
            startup_exit: pocket_library::session_diagnostic::ExitPhase::Normal,
            launched_child: false,
            runtime_error: None,
        }
    }
}

impl FrameHook for SessionHook {
    #[cfg(feature = "unicorn")]
    fn checkpoint_requested(&mut self) -> bool {
        self.snapshots.requested(
            self.pid,
            self.foreground.load(Ordering::Acquire) == self.pid,
        )
    }
    #[cfg(feature = "unicorn")]
    fn checkpoint_requires_execution_gate(&self) -> bool {
        false
    }
    #[cfg(feature = "unicorn")]
    fn on_checkpoint(
        &mut self,
        cpu: &mut dyn pocket_core::cpu::Cpu,
        process: &mut pocket_core::kernel::Process,
        point: pocket_core::kernel::ResumePoint,
    ) {
        if self.snapshots.synchronous_launch || process.state.suspended_process_launch.is_some() {
            pocket_session::snapshot::wait_for_child(self, cpu, process, point);
        } else {
            pocket_session::snapshot::capture(self, cpu, process, point, None);
        }
    }
    fn on_frame(&mut self, kernel: &mut KernelState) -> FrameAction {
        let ce_environment = self
            .ce_environment
            .clone()
            .filter(|environment| environment.active_for(self.pid, kernel));

        if self.foreground.load(Ordering::Acquire) == self.pid {
            self.state.visual.set_cursor(kernel.controls.cursor_handle);
        }

        // Drain any pending UI input into the kernel's queue.
        self.reap_children();
        let mut ce_input = std::collections::VecDeque::new();
        let mut stop_requested = self.stop_all.load(Ordering::Acquire);
        let focus = self.foreground.load(Ordering::Acquire);
        let active = ce_environment
            .as_ref()
            .map_or(focus == self.pid, |env| env.pumps_input(self.pid, focus));
        if !self.input_disconnected && active {
            let status = winceapi::system_media_status();
            let media_active = status.is_some();
            let input_rx = Arc::clone(&self.input_rx);
            let input = input_rx.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match input.try_recv() {
                    Ok(InputCommand::Input(ev)) => {
                        if !self
                            .media_input
                            .capture(ev, media_active, &mut self.media_commands)
                        {
                            let ev = pocket_session::input::smartphone_keypad(
                                ev,
                                self.smartphone_keypad,
                            );
                            let Some(ev) = self.accelerometer_keys.accept(ev) else {
                                continue;
                            };
                            if ce_environment.is_some() {
                                ce_input.push_back(ev);
                            } else {
                                self.queue_input(
                                    ev,
                                    &kernel.vfs.gps_service(),
                                    &mut kernel.pending_input,
                                );
                            }
                        }
                    }
                    Ok(InputCommand::SystemMedia(command)) => self.media_commands.push(command),
                    Ok(InputCommand::Stop) => {
                        self.state.user_stop.store(true, Ordering::Release);
                        stop_requested = true;
                    }
                    Ok(InputCommand::Snapshot { restore }) => self.snapshot_command(restore),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.input_disconnected = true;
                        break;
                    }
                }
            }
            drop(input);
            self.accelerometer_keys
                .set_size((kernel.framebuffer.width, kernel.framebuffer.height));
            self.accelerometer_keys.poll(
                !media_active && !stop_requested,
                if ce_environment.is_some() {
                    &mut ce_input
                } else {
                    &mut kernel.pending_input
                },
            );
            let status = if self.media_commands.is_empty() {
                status
            } else {
                for command in self.media_commands.drain(..) {
                    winceapi::system_media_command(kernel, command);
                }
                winceapi::system_media_status()
            };
            if let Ok(mut slot) = self.state.system_media.lock() {
                *slot = status;
            }
        }

        if let Some(environment) = &ce_environment {
            if let Err(error) = environment
                .input(&mut ce_input, &self.foreground)
                .and_then(|_| environment.drain(self.pid, kernel, &self.foreground))
            {
                self.runtime_error = Some(error.to_string());
                kernel.should_stop = true;
                return FrameAction::Stop;
            }
        }
        #[cfg(feature = "unicorn")]
        if self.foreground.load(Ordering::Acquire) == self.pid {
            self.snapshots.request(self.pid, kernel);
        }
        stop_requested |= self.input_disconnected;
        if stop_requested {
            self.stop_all.store(true, Ordering::Release);
        }
        if !stop_requested {
            self.run_pending_child(kernel);
        }
        stop_requested |= self.stop_all.load(Ordering::Acquire);

        // Stream a fresh framebuffer if the guest produced one.
        if self.foreground.load(Ordering::Acquire) == self.pid {
            if let Ok(mut slot) = self.state.audio.lock() {
                *slot = Some(kernel.audio.tap());
            }
        }
        if let Some(environment) = &ce_environment {
            let result = environment.publish(self.pid, kernel, &self.foreground, |frame| {
                push_frame(
                    &self.state,
                    FrameSnapshot {
                        presentation_stats: frame.stats,
                        width: frame.logical[0],
                        height: frame.logical[1],
                        texture_width: frame.image[0],
                        texture_height: frame.image[1],
                        rgba: frame.rgba,
                        rgb565: false,
                        shared: None,
                        backlight: 11, // Composed RGBA already includes device brightness.
                    },
                );
                Ok(())
            });
            if let Err(error) = result {
                self.runtime_error = Some(error.to_string());
                kernel.should_stop = true;
                return FrameAction::Stop;
            }
            return if stop_requested {
                kernel.should_stop = true;
                FrameAction::Stop
            } else if self.foreground.load(Ordering::Acquire) != self.pid {
                FrameAction::ContinueInBackground
            } else {
                FrameAction::Continue
            };
        }
        let overlay = match kernel.presentation_overlay_stamp() {
            Ok(v) => v,
            Err(error) => {
                self.runtime_error = Some(error);
                kernel.should_stop = true;
                return FrameAction::Stop;
            }
        };
        let guest_changed = kernel.framebuffer.frame_counter != self.last_frame;
        let counter = kernel.framebuffer.frame_counter;
        let cpu_refresh = self
            .state
            .presentation
            .as_ref()
            .is_some_and(|p| p.cpu_refresh.load(Ordering::Acquire));
        if self.foreground.load(Ordering::Acquire) == self.pid
            && (counter != self.last_frame || cpu_refresh || overlay != self.last_overlay)
        {
            let now = Instant::now();
            if let Some(phase) = presentation_phase(self.last_emit_at, now) {
                let forced_cpu_refresh = self
                    .state
                    .presentation
                    .as_ref()
                    .is_some_and(|p| p.cpu_refresh.swap(false, Ordering::AcqRel));
                let export = self
                    .state
                    .presentation
                    .as_ref()
                    .is_some_and(|p| p.enabled.load(Ordering::Acquire));
                let shared = if forced_cpu_refresh
                    || !export
                    || kernel.framebuffer.has_system_video()
                    || kernel.requires_cpu_presentation_overlay()
                {
                    None
                } else {
                    pocket_core::winceapi::gles::take_shared_window_frame(&kernel.framebuffer)
                };
                let is_shared = shared.is_some();
                if self.last_shared != Some(is_shared) {
                    log::info!(
                        "PRESENTATION={} (Android)",
                        if is_shared {
                            "GPU_SHARED"
                        } else {
                            "CPU_UPLOAD"
                        }
                    );
                    self.last_shared = Some(is_shared);
                }
                if let Some(shared) = shared {
                    let size = shared.size();
                    self.saw_non_black = true;
                    self.last_frame = counter;
                    self.last_overlay = overlay;
                    self.last_emit_at = Some(phase);
                    push_frame(
                        &self.state,
                        FrameSnapshot {
                            presentation_stats: kernel.framebuffer.presentation_stats.clone(),
                            width: kernel.framebuffer.width,
                            height: kernel.framebuffer.height,
                            texture_width: size.0,
                            texture_height: size.1,
                            rgba: Vec::new(),
                            rgb565: false,
                            backlight: kernel.framebuffer.backlight_level(),
                            shared: Some(shared),
                        },
                    );
                } else {
                    let black = match kernel.framebuffer.cpu() {
                        Ok(frame) => frame.is_all_black(),
                        Err(error) => {
                            log::error!("framebuffer read failed: {error}");
                            self.runtime_error = Some(format!("framebuffer read failed: {error}"));
                            kernel.should_stop = true;
                            return FrameAction::Stop;
                        }
                    };
                    if black
                        && self.saw_non_black
                        && !kernel.framebuffer.has_system_video()
                        && !forced_cpu_refresh
                        && !kernel.requires_cpu_presentation_overlay()
                    {
                        return if stop_requested {
                            kernel.should_stop = true;
                            FrameAction::Stop
                        } else {
                            FrameAction::Continue
                        };
                    }

                    self.saw_non_black = !black;

                    self.last_frame = counter;
                    self.last_overlay = overlay;
                    self.last_emit_at = Some(phase);
                    if !kernel.gx_explicit_present && guest_changed {
                        kernel.framebuffer.observe_ips();
                    }
                    let presentation = match kernel.presentation_framebuffer() {
                        Ok(frame) => frame,
                        Err(error) => {
                            log::error!("presentation read failed: {error}");
                            self.runtime_error = Some(format!("presentation read failed: {error}"));
                            kernel.should_stop = true;
                            return FrameAction::Stop;
                        }
                    };
                    let frame =
                        FrameSnapshot::from_framebuffer_into(&presentation, &mut self.scratch);
                    push_frame(&self.state, frame);
                }
            }
        }

        if stop_requested {
            kernel.should_stop = true;
            FrameAction::Stop
        } else if self.foreground.load(Ordering::Acquire) != self.pid {
            FrameAction::ContinueInBackground
        } else {
            FrameAction::Continue
        }
    }
}

#[cfg(all(test, feature = "arm-diagnostics"))]
#[path = "runner_tests.rs"]
mod tests;

#[cfg(test)]
mod child_card_tests {
    use super::*;

    fn with_shell_and_card(test: impl FnOnce(LaunchContext)) {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pockethle-android-card-{}-{nonce}",
            std::process::id()
        ));
        let mut entry: GameEntry = serde_json::from_value(serde_json::json!({
            "platform": "gizmondo_shell", "id": "shell", "display_name": "Shell",
            "executable": "extracted/Flash Disk2/GTShell.exe", "source_cab": "shell.zip"
        }))
        .unwrap();
        let card = root.join("cards/sd-card");
        let flash2 = entry.extracted_dir(&root).join("Flash Disk2");
        std::fs::create_dir_all(&flash2).unwrap();
        std::fs::create_dir_all(&card).unwrap();
        std::fs::write(card.join("autorun.exe"), b"card game").unwrap();
        std::fs::write(flash2.join("worker.exe"), b"worker").unwrap();
        entry.settings.storage_card_dir = Some("cards/sd-card".into());
        assert_eq!(entry.gizmondo_storage_card_root(&root), card);
        test(LaunchContext {
            #[cfg(feature = "unicorn")]
            config: Default::default(),
            library_root: root.clone(),
            entry,
            card_root: card,
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    fn request(executable: PathBuf, concurrent: bool) -> pocket_core::kernel::ProcessLaunch {
        pocket_core::kernel::ProcessLaunch {
            executable,
            guest_path: "\\SD Card\\autorun.exe".into(),
            process_handle: 1,
            thread_handle: 2,
            concurrent,
            command_line: String::new(),
            creation_flags: 0,
            call_key: Some((0, 0, 0)),
        }
    }

    #[test]
    fn shell_launches_separate_restored_card() {
        with_shell_and_card(|context| {
            for concurrent in [false, true] {
                let mut child = context.entry.clone();
                child.executable = context
                    .child_executable_reference(&request(
                        context.card_root.join("autorun.exe"),
                        concurrent,
                    ))
                    .unwrap();
                assert!(child.executable.is_absolute());
                assert_eq!(
                    std::fs::read(child.executable_path(&context.library_root)).unwrap(),
                    b"card game"
                );
            }
            assert_eq!(
                context
                    .entry
                    .gizmondo_guest_exe_path(&context.library_root)
                    .as_deref(),
                Some("\\Flash Disk2\\GTShell.exe")
            );
        });
    }

    #[test]
    fn foreground_launch_rejects_escape_from_restored_card() {
        with_shell_and_card(|context| {
            let outside = context.library_root.join("cards/sd-card-copy/outside.exe");
            std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
            std::fs::write(&outside, b"outside").unwrap();
            for path in [
                outside,
                context.card_root.join("../sd-card-copy/outside.exe"),
            ] {
                assert!(context
                    .child_executable_reference(&request(path, false))
                    .is_err());
            }
        });
    }

    #[test]
    fn internal_child_preserves_installation_and_saves() {
        with_shell_and_card(|context| {
            let mut child = context.entry.clone();
            child.executable = context
                .child_executable_reference(&request(
                    context
                        .entry
                        .extracted_dir(&context.library_root)
                        .join("Flash Disk2/worker.exe"),
                    true,
                ))
                .unwrap();
            assert_eq!(
                child.executable,
                PathBuf::from("extracted/Flash Disk2/worker.exe")
            );
            assert_eq!(
                child
                    .gizmondo_guest_exe_path(&context.library_root)
                    .as_deref(),
                Some("\\Flash Disk2\\worker.exe")
            );
            assert_eq!(
                child.save_dir(&context.library_root),
                context.entry.save_dir(&context.library_root)
            );
        });
    }

    #[test]
    fn missing_explicit_card_reports_error_before_guest_execution() {
        with_shell_and_card(|mut context| {
            context.entry.settings.storage_card_dir = Some("cards/missing".into());
            let (_, rx) = channel();
            let summary = run_game_to_completion(
                &context.library_root,
                &context.entry,
                &Arc::new(SessionState::new()),
                rx,
            );
            let body: serde_json::Value = serde_json::from_str(&summary).unwrap();
            assert!(body["summary"]
                .as_str()
                .unwrap()
                .starts_with("SD Card folder does not exist:"));
            assert_eq!(
                body["diagnostic"]["title"],
                "Could not start the application"
            );
        });
    }
}

#[cfg(test)]
mod presentation_clock_tests {
    use super::*;

    #[test]
    fn jitter_keeps_phase_and_pause_does_not_create_a_catchup_burst() {
        let base = Instant::now();
        let mut phase = None;
        for ms in [0, 17, 33, 49, 66, 83, 99] {
            phase = Some(presentation_phase(phase, base + Duration::from_millis(ms)).unwrap());
        }
        assert_eq!(phase.unwrap(), base + Duration::from_millis(96));
        assert!(presentation_phase(phase, base + Duration::from_millis(100)).is_none());
        let after_pause = base + Duration::from_millis(1001);
        phase = presentation_phase(phase, after_pause);
        assert!(phase.is_some());
        assert!(presentation_phase(phase, after_pause).is_none());
    }
}

#[cfg(test)]
mod geofence_refresh_tests {
    use super::*;
    use pocket_core::kernel::gps::Service;
    fn coordinates(gps: &Service) -> [u8; 8] {
        gps.open().unwrap().lock().unwrap().packet().unwrap()[21..29]
            .try_into()
            .unwrap()
    }
    #[test]
    fn geofence_adds_one_refresh_per_press_and_preserves_guest_events() {
        let (_, rx) = channel();
        let mut hook = SessionHook::new(Arc::new(SessionState::new()), rx);
        let gps = Service::default();
        gps.set_allowed(true);
        gps.set_fixed_position(Some((12., 34.))).unwrap();
        let original = coordinates(&gps);
        let down = InputEvent::KeyDown { vk: 0x73 };
        let up = InputEvent::KeyUp { vk: 0x73 };
        let mut pending = std::collections::VecDeque::new();
        // Other games and host/manual modes have no random Colors config.
        hook.queue_input(down, &gps, &mut pending);
        hook.queue_input(up, &gps, &mut pending);
        assert_eq!(coordinates(&gps), original);
        let mut config = pocket_library::LauncherConfig::default();
        config.gps_fixed_enabled = true;
        config.gps_fixed_random = true;
        hook.colors_random_gps = Some(config);
        hook.queue_input(down, &gps, &mut pending);
        let refreshed = coordinates(&gps);
        assert_ne!(refreshed, original);
        hook.queue_input(down, &gps, &mut pending);
        assert_eq!(coordinates(&gps), refreshed);
        hook.queue_input(up, &gps, &mut pending);
        assert_eq!(
            pending.into_iter().collect::<Vec<_>>(),
            vec![down, up, down, down, up]
        );
    }
}

#[cfg(test)]
mod internal_resolution_tests {
    use super::FrameSnapshot;
    #[test]
    fn packed_snapshot_freezes_bytes_and_brightness_without_expansion() {
        let mut fb = pocket_core::kernel::Framebuffer::new(3, 1);
        fb.pixels.copy_from_slice(&[0, 248, 224, 7, 31, 0]);
        fb.set_backlight_level(21);
        let frame = FrameSnapshot::from_framebuffer(&fb);
        assert!(frame.rgb565);
        assert_eq!(frame.rgba, [0, 248, 224, 7, 31, 0]);
        assert_eq!(frame.backlight, 21);
        fb.pixels.fill(0);
        fb.set_backlight_level(1);
        assert_eq!(frame.rgba, [0, 248, 224, 7, 31, 0]);
        assert_eq!(frame.backlight, 21);
    }
    #[test]
    fn physical_texture_does_not_change_logical_input_or_zoom_dimensions() {
        let mut fb = pocket_core::kernel::Framebuffer::new(2, 1);
        fb.set_render_presentation(4, 2, vec![255; 4 * 2 * 2]);
        let frame = FrameSnapshot::from_framebuffer(&fb);
        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!((frame.texture_width, frame.texture_height), (4, 2));
        assert_eq!(frame.rgba.len(), 4 * 2 * 4);
        assert!(!frame.rgb565);
        fb.mark_dirty();
        let frame = FrameSnapshot::from_framebuffer(&fb);
        assert_eq!((frame.texture_width, frame.texture_height), (2, 1));
        assert_eq!(frame.rgba.len(), 2 * 1 * 2);
        assert!(frame.rgb565);
    }
}

#[cfg(test)]
mod deferred_read_tests {
    use super::*;
    use pocket_core::kernel::framebuffer::deferred::{CpuPixelSource, MaterializedPixels};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Image {
        reads: AtomicUsize,
        fail: AtomicBool,
    }
    impl CpuPixelSource for Image {
        fn logical_size(&self) -> (u32, u32) {
            (3, 2)
        }
        fn native_size(&self) -> (u32, u32) {
            (3, 2)
        }
        fn materialize(&self) -> Result<MaterializedPixels, String> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            if self.fail.load(Ordering::Relaxed) {
                return Err("test read failure".into());
            }
            Ok(MaterializedPixels {
                logical_size: (3, 2),
                native_size: (3, 2),
                rgb565: vec![0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8],
                native_rgba: None,
            })
        }
    }
    fn process() -> pocket_core::kernel::Process {
        use pocket_core::{
            cpu::stub::StubCpu,
            pe::{LoadedImage, LoadedSection},
        };
        let mut cpu = StubCpu::new();
        let image = LoadedImage {
            source_path: "hook-test".into(),
            machine: pocket_core::pe::machine::ARM,
            subsystem: pocket_core::pe::subsystem::WINDOWS_CE_GUI,
            subsystem_version: (4, 0),
            ce_entry_thumb: None,
            image_base: 0x10000,
            stack_reserve: 0x10000,
            size_of_image: 0x2000,
            entry_point: 0x1000,
            sections: vec![LoadedSection {
                name: ".text".into(),
                virtual_address: 0x1000,
                virtual_size: 0x1000,
                characteristics: 0x60000020,
                data: vec![0; 0x1000],
            }],
            imports: vec![],
            exports: Default::default(),
            resources: vec![],
            managed_runtime: None,
        };
        pocket_core::kernel::Process::map_into(
            image,
            &mut cpu,
            &|_, _| None,
            &pocket_core::kernel::NullDispatcher,
        )
        .unwrap()
    }
    #[test]
    fn cpu_fallback_refreshes_a_static_image_without_new_guest_publication() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let bridge = Arc::new(crate::graphics::Presentation::new());
        let mut state = SessionState::new();
        state.presentation = Some(bridge.clone());
        let state = Arc::new(state);
        let mut hook = SessionHook::new(state.clone(), rx);
        let mut process = process();
        let kernel = &mut process.state;
        kernel.framebuffer.resize(3, 2);
        let source = Arc::new(Image {
            reads: AtomicUsize::new(0),
            fail: AtomicBool::new(false),
        });
        kernel.framebuffer.publish_gpu(source.clone()).unwrap();
        hook.last_frame = kernel.framebuffer.frame_counter;
        let revision = kernel.framebuffer.frame_counter;
        bridge.cpu_refresh.store(true, Ordering::Release);
        assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        assert_eq!(kernel.framebuffer.frame_counter, revision);
        assert!(!bridge.cpu_refresh.load(Ordering::Acquire));
        assert!(state
            .latest_frame
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .shared
            .is_none());
    }
    #[test]
    fn throttled_frames_never_read_gpu_and_due_read_failures_stop_without_stale_pixels() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let state = Arc::new(SessionState::new());
        let mut hook = SessionHook::new(state.clone(), rx);
        let mut process = process();
        let kernel = &mut process.state;
        kernel.framebuffer.resize(3, 2);
        let source = Arc::new(Image {
            reads: AtomicUsize::new(0),
            fail: AtomicBool::new(true),
        });
        kernel.framebuffer.publish_gpu(source.clone()).unwrap();
        hook.last_emit_at = Some(Instant::now() + Duration::from_secs(60));
        assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
        assert_eq!(source.reads.load(Ordering::Relaxed), 0);
        assert!(!kernel.framebuffer.cpu_resident());
        hook.last_emit_at = None;
        assert!(matches!(hook.on_frame(kernel), FrameAction::Stop));
        assert!(kernel.should_stop);
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        assert!(!kernel.framebuffer.cpu_resident());
        kernel.should_stop = false;
        source.fail.store(false, Ordering::Relaxed);
        assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
        assert_eq!(source.reads.load(Ordering::Relaxed), 2);
        assert!(kernel.framebuffer.cpu_resident());
        assert_eq!(
            &state.latest_frame.lock().unwrap().as_ref().unwrap().rgba[..4],
            &[0, 248, 0, 248]
        );
        assert!(state.latest_frame.lock().unwrap().as_ref().unwrap().rgb565);
    }
}

#[cfg(test)]
#[path = "netcf_session_test.rs"]
mod netcf_session_test;

#[cfg(all(test, feature = "unicorn", not(target_os = "android")))]
mod snapshot_integration_tests {
    use super::*;
    fn notice(session: &Session, action: &str, timeout: Duration) -> serde_json::Value {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(raw) = session.poll_snapshot_notice() {
                let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
                assert_eq!(value["action"], action, "{raw}");
                return value;
            }
            assert!(
                session.is_running(),
                "session ended: {:?}",
                session.state.summary.lock().unwrap()
            );
            assert!(Instant::now() < deadline, "timed out waiting for {action}");
            let _ = session.poll_frame();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// An opt-in real-game check. Assets stay outside the repository. The same
    /// public session commands back Kotlin, including cold restore in one handle.
    #[test]
    #[ignore = "requires a supplied game library, native GL and Unicorn"]
    fn real_game_save_restore_reuses_session_and_publishes_saved_timestamp() {
        let _ = env_logger::builder().is_test(true).try_init();
        let root = PathBuf::from(
            std::env::var_os("POCKETHLE_TEST_LIBRARY").expect("POCKETHLE_TEST_LIBRARY"),
        );
        let id = std::env::var("POCKETHLE_TEST_GAME").expect("POCKETHLE_TEST_GAME");
        let session = start_with_presentation(root, id, None).unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut first = false;
        while !first {
            first = session.poll_frame().is_some();
            assert!(
                session.is_running(),
                "{:?}",
                session.state.summary.lock().unwrap()
            );
            assert!(Instant::now() < deadline, "no first frame");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Optional navigation uses ordinary guest keys, never a game patch.
        if let Ok(keys) = std::env::var("POCKETHLE_TEST_KEYS") {
            for key in keys
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| s.parse::<u16>().unwrap())
            {
                session.send_input(InputCommand::Input(InputEvent::KeyDown { vk: key }));
                std::thread::sleep(Duration::from_millis(100));
                session.send_input(InputCommand::Input(InputEvent::KeyUp { vk: key }));
                std::thread::sleep(Duration::from_secs(2));
            }
        }
        let warmup = std::env::var("POCKETHLE_TEST_WARMUP")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(8);
        let until = Instant::now() + Duration::from_secs(warmup);
        while Instant::now() < until {
            let _ = session.poll_frame();
            std::thread::sleep(Duration::from_millis(10));
        }
        for _ in 0..2 {
            let started = Instant::now();
            assert!(session.request_snapshot(false));
            let saved = notice(&session, "saved", Duration::from_secs(120));
            eprintln!(
                "Save: {:?}, timestamp {}",
                started.elapsed(),
                saved["timestamp"]
            );
            std::thread::sleep(Duration::from_millis(500));
            let started = Instant::now();
            assert!(session.request_snapshot(true));
            let restored = notice(&session, "restored", Duration::from_secs(120));
            eprintln!("Restore: {:?}", started.elapsed());
            assert_eq!(saved["timestamp"], restored["timestamp"]);
            assert!(session.is_running());
        }
        session.request_stop();
        let result = session.finish();
        assert!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap()["diagnostic"].is_null(),
            "{result}"
        );
    }
    #[test]
    #[ignore = "requires a supplied game library and native GL"]
    fn bad_snapshot_and_changed_settings_leave_the_live_session_running() {
        let root = PathBuf::from(std::env::var_os("POCKETHLE_TEST_LIBRARY").unwrap());
        let id = std::env::var("POCKETHLE_TEST_GAME").unwrap();
        let library = Library::open(&root).unwrap();
        let game = library.get(&id).unwrap().clone();
        let slot = pocket_library::snapshot_slot::path_for(&root, &game);
        let config_path = root.join("config.json");
        let config = std::fs::read(&config_path).unwrap();
        let session = start_with_presentation(root.clone(), id, None).unwrap();
        fn frames(session: &Session) {
            let _ = session.poll_frame();
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                assert!(
                    session.is_running(),
                    "{:?}",
                    session.state.summary.lock().unwrap()
                );
                if session.poll_frame().is_some() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "live session stopped publishing frames"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        frames(&session);
        assert!(session.request_snapshot(false));
        let saved = notice(&session, "saved", Duration::from_secs(120));
        let bytes = std::fs::read(&slot).unwrap();
        std::fs::write(&slot, &bytes[..bytes.len() / 2]).unwrap();
        assert!(session.request_snapshot(true));
        let failed = notice(&session, "error", Duration::from_secs(30));
        assert!(failed["diagnostic"]["title"]
            .as_str()
            .unwrap()
            .contains("restore"));
        frames(&session);
        std::fs::write(&slot, &bytes).unwrap();
        let mut changed: serde_json::Value = serde_json::from_slice(&config).unwrap();
        changed["gles_internal_resolution"] = serde_json::json!(2);
        std::fs::write(&config_path, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(session.request_snapshot(true));
        let failed = notice(&session, "error", Duration::from_secs(30));
        assert!(failed["diagnostic"]["reason"]
            .as_str()
            .unwrap()
            .contains("Internal resolution policy"));
        frames(&session);
        std::fs::write(&config_path, &config).unwrap();
        assert!(session.request_snapshot(true));
        let restored = notice(&session, "restored", Duration::from_secs(120));
        assert_eq!(saved["timestamp"], restored["timestamp"]);
        frames(&session);
        session.request_stop();
        let result = session.finish();
        assert!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap()["diagnostic"].is_null(),
            "{result}"
        );
    }
}

#[cfg(all(test, feature = "unicorn"))]
#[path = "../../tests/child_startup.rs"]
mod child_startup;

#[cfg(all(test, feature = "unicorn"))]
fn run_test_child(
    root: &std::path::Path,
    game: &GameEntry,
    startup: ProcessStartup,
) -> (String, u32) {
    let (_tx, rx) = channel();
    let mut hook = SessionHook::new(Arc::new(SessionState::new()), rx);
    run_process(
        root,
        game,
        root,
        Some(r"\worker.exe"),
        None,
        None,
        Some(startup),
        &mut hook,
    )
}
