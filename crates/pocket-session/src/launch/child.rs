//! Shared child process lifecycle. Checkpoint-capable hosts defer synchronous
//! requests to the snapshot rendezvous before entering this module.
use super::{Frontend, ProcessStartup};
use pocket_core::{
    child_jobs::ChildJob,
    kernel::{
        guest_clock::GuestClockSnapshot, handles::HandleTable, memory_division::MemoryDivision,
        KernelState, ProcessHandleContext, ProcessLaunch,
    },
};
use pocket_library::GameEntry;
use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    time::{Duration, Instant},
};

/// Track observed ownership locally. Only the outstanding first display
/// belongs to the guest checkpoint, in DisplaySync.
#[derive(Default)]
pub struct DisplayClaim {
    owned: bool,
}

impl DisplayClaim {
    /// Called before draining host input. Report a loss exactly once, so the
    /// frontend can also discard its process-local motion state.
    pub fn update(&mut self, state: &mut KernelState, pid: u32, foreground: &AtomicU32) -> bool {
        let mut owner = foreground.load(Ordering::Acquire);
        if let Some(parent) = state.display_sync.pending_foreground_parent {
            if owner == pid {
                // Explicit activation already selected this process.
                state.display_sync.pending_foreground_parent = None;
            } else if shows_output(state) {
                // A later foreground selection wins, even if the child took
                // a long time to draw. Repainting never retries a lost claim.
                state.display_sync.pending_foreground_parent = None;
                owner = match foreground.compare_exchange(
                    parent,
                    pid,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => pid,
                    Err(current) => current,
                };
            }
        }
        let lost = self.owned && owner != pid;
        self.owned = owner == pid;
        if lost {
            state.reset_foreground_input();
        }
        lost
    }
}

fn shows_output(state: &KernelState) -> bool {
    // A dirty revision can also mean a backlight change or a host refresh.
    state.display_sync.direct_frames() != 0
        || state.framebuffer.presentation_stats.completed() != 0
        || crate::ce::has_visible_window(state)
}

const START_TIMEOUT: Duration = Duration::from_secs(30);
const INVALID_IMAGE: u32 = 0xc0000135;

pub struct ChildProcess {
    pub game: GameEntry,
    pub guest: String,
    pub ram: Option<MemoryDivision>,
    pub handles: ProcessHandleContext,
    pub startup: Option<ProcessStartup>,
}

/// Keep the same parent and card roots for inline and worker launches.
/// Desktop carries its renderer here. Android supplies it through the hook.
#[derive(Clone)]
pub struct ChildContext<R> {
    pub runner: R,
    pub library_root: std::path::PathBuf,
    pub card_root: std::path::PathBuf,
    game: GameEntry,
    #[cfg(feature = "snapshots")]
    config: pocket_library::LauncherConfig,
}

impl<R: Clone> ChildContext<R> {
    pub fn new(
        runner: R,
        library: &std::path::Path,
        game: &GameEntry,
        card: &std::path::Path,
        _config: &pocket_library::LauncherConfig,
    ) -> Self {
        Self {
            runner,
            library_root: library.to_path_buf(),
            card_root: card.to_path_buf(),
            game: game.clone(),
            #[cfg(feature = "snapshots")]
            config: _config.clone(),
        }
    }
    pub fn parent_game(&self) -> &GameEntry {
        &self.game
    }
    pub fn child_game(&self, request: &ProcessLaunch) -> Result<GameEntry, String> {
        prepare_game(
            self.parent_game(),
            &self.library_root,
            &self.card_root,
            request,
        )
    }
    pub fn prepare(
        parent: Option<&Self>,
        request: &ProcessLaunch,
    ) -> Result<(Self, GameEntry), String> {
        let context = parent.ok_or("missing runner context")?;
        let game = context.child_game(request)?;
        Ok((context.clone(), game))
    }
    pub fn run<T>(
        &self,
        child: ChildProcess,
        run: impl FnOnce(super::process::Request<'_>) -> T,
    ) -> T {
        run(super::process::Request {
            library_root: &self.library_root,
            game: &child.game,
            card_root: &self.card_root,
            guest_path: Some(&child.guest),
            inherited_ram: child.ram,
            handle_context: Some(child.handles),
            startup: child.startup,
        })
    }
    #[cfg(feature = "snapshots")]
    pub fn snapshot_context(&self) -> crate::LaunchContext {
        crate::LaunchContext {
            library: self.library_root.clone(),
            card: self.card_root.clone(),
            game: self.game.clone(),
            config: self.config.clone(),
        }
    }
}

/// A frontend supplies its runner and the UI state to restore after inline execution.
pub trait ChildHost: Sized + Send + 'static {
    type Context: Send + 'static;
    type Output: Send + 'static;
    const FRONTEND: Frontend;

    fn prepare_child(&self, request: &ProcessLaunch) -> Result<(Self::Context, GameEntry), String>;
    fn new_child_hook(&self) -> Self;
    fn run_child(&mut self, context: Self::Context, child: ChildProcess) -> (Self::Output, u32);
    fn track_child(&mut self, job: ChildJob<(Self::Output, u32)>);
    fn resume_parent(&mut self, child: &Self, output: Self::Output, code: u32);
    fn reset_child_input(&mut self);
}

#[derive(Clone, Copy)]
pub enum Clock {
    Inherit,
    Host,
}

pub(crate) fn spawn_job<T: Send + 'static>(
    table: HandleTable,
    parent: u32,
    foreground: Arc<AtomicU32>,
    clock: Clock,
    run: impl FnOnce() -> (T, u32) + Send + 'static,
) -> std::io::Result<ChildJob<(T, u32)>> {
    let owned = table.clone();
    let pid = table.process_id();
    let epoch = match clock {
        Clock::Inherit => Some((GuestClockSnapshot::capture(), Instant::now())),
        Clock::Host => None,
    };
    let thread = std::thread::Builder::new()
        .name(format!("pockethle-process-{pid}"))
        .spawn(move || {
            let result = match epoch {
                Some((clock, at)) => clock.run_at(at, run),
                None => run(),
            };
            owned.complete_process_exit(result.1);
            if owned.exit_code(pid, Some(0)).is_none() {
                owned.set_exit(Some(0), result.1);
            }
            owned.mark_inactive();
            let next = owned.focus_after_exit(parent);
            // A newer foreground process may already own the display.
            let _ = foreground.compare_exchange(pid, next, Ordering::AcqRel, Ordering::Acquire);
            result
        })?;
    Ok(ChildJob { table, thread })
}

fn wait_ready(
    table: &HandleTable,
    ready: Receiver<Result<(), u32>>,
    timeout: Duration,
) -> Result<(), u32> {
    ready.recv_timeout(timeout).unwrap_or_else(|_| {
        table.terminate_remote_process(table.process_id(), 0xc0000001);
        table.allow_start();
        Err(1460)
    })
}

/// Poll once, including scheduled kernel launches. A synchronous request
/// belongs to the checkpoint handler when that handler is installed.
pub fn take_pending(
    state: &mut KernelState,
    launched_child: &mut bool,
    synchronous_launch: Option<&mut bool>,
) -> Option<ProcessLaunch> {
    let request = state.take_process_launch()?;
    *launched_child = true;
    if !request.concurrent {
        if let Some(pending) = synchronous_launch {
            // take_process_launch just vacated the slot. If the source ever
            // changes, dispatch inline rather than discard either request.
            if let Err(request) = state.launches.enqueue(request) {
                return Some(request);
            }
            *pending = true;
            return None;
        }
    }
    Some(request)
}

/// Resolve before cloning. The child keeps the parent's installation and saves.
pub fn prepare_game(
    parent: &GameEntry,
    library: &std::path::Path,
    card: &std::path::Path,
    request: &ProcessLaunch,
) -> Result<GameEntry, String> {
    let executable =
        crate::gizmondo_profile::child_executable_reference(parent, library, card, request)?;
    let mut game = parent.clone();
    game.executable = executable;
    Ok(game)
}

pub fn dispatch<H: ChildHost>(
    host: &mut H,
    state: &mut KernelState,
    request: ProcessLaunch,
    parent: u32,
    foreground: Arc<AtomicU32>,
) {
    let prepared = host
        .prepare_child(&request)
        .and_then(|(context, mut game)| {
            game.settings.screen = game
                .settings
                .screen
                .for_child_display(state.framebuffer.width, state.framebuffer.height);
            let handles = state
                .child_handle_context(request.process_handle)
                .ok_or_else(|| "missing child handle context".to_owned())?;
            let child = ChildProcess {
                game,
                guest: request.guest_path.clone(),
                ram: state.memory_division.clone(),
                handles,
                startup: None,
            };
            Ok((context, child))
        });
    let (context, child) = match prepared {
        Ok(prepared) => prepared,
        Err(reason) => {
            log::warn!(
                "child launch refused: guest={:?}, executable={}: {reason}",
                request.guest_path,
                request.executable.display()
            );
            if request.concurrent {
                if let Some(table) = state.object_handles.child(request.process_handle) {
                    table.mark_inactive();
                }
                publish_launch(state, &request, Err(5));
            } else {
                finish_inline(state, &request, INVALID_IMAGE);
            }
            return;
        }
    };
    if request.concurrent {
        let result = start_concurrent(host, &request, parent, foreground, context, child);
        publish_launch(state, &request, result);
    } else {
        run_inline(host, state, &request, parent, &foreground, context, child);
    }
}

fn start_concurrent<H: ChildHost>(
    host: &mut H,
    request: &ProcessLaunch,
    parent: u32,
    foreground: Arc<AtomicU32>,
    context: H::Context,
    mut child: ChildProcess,
) -> Result<u32, u32> {
    let table = child.handles.table.clone();
    let clock = match H::FRONTEND {
        Frontend::Desktop => Clock::Inherit,
        Frontend::Android => Clock::Host,
    };
    let mut hook = host.new_child_hook();
    start_worker(
        &table,
        request.command_line.clone(),
        parent,
        foreground,
        clock,
        |job| host.track_child(job),
        move |startup| {
            child.startup = Some(startup);
            hook.run_child(context, child)
        },
    )?;
    Ok(request.process_handle)
}

/// Start a child process on its own host thread. Returns once its image is
/// loaded and it waits for the parent. On failure returns the Win32 error.
pub fn start_worker<T: Send + 'static>(
    table: &HandleTable,
    command_line: String,
    parent: u32,
    foreground: Arc<AtomicU32>,
    clock: Clock,
    track: impl FnOnce(ChildJob<(T, u32)>),
    run: impl FnOnce(ProcessStartup) -> (T, u32) + Send + 'static,
) -> Result<(), u32> {
    let (tx, rx) = mpsc::channel();
    let mut startup = ProcessStartup::new(table.clone(), command_line, Some(tx));
    startup.foreground_parent = Some(parent);
    match spawn_job(table.clone(), parent, foreground, clock, move || {
        run(startup)
    }) {
        Ok(job) => {
            // Even failed or timed-out children remain owned until joined.
            track(job);
            wait_ready(table, rx, START_TIMEOUT)
        }
        Err(_) => {
            table.set_exit(None, 0xc0000017);
            table.mark_inactive();
            Err(8)
        }
    }
}

fn run_inline<H: ChildHost>(
    host: &mut H,
    state: &mut KernelState,
    request: &ProcessLaunch,
    parent: u32,
    foreground: &AtomicU32,
    context: H::Context,
    mut child: ChildProcess,
) {
    let table = child.handles.table.clone();
    state.audio.suspend_output();
    let saved = pocket_core::suspend_host_session();
    let mut hook = host.new_child_hook();
    foreground.store(table.process_id(), Ordering::Release);
    // Android's inline fallback uses library arguments, unlike desktop.
    if H::FRONTEND == Frontend::Desktop {
        child.startup = Some(ProcessStartup::new(
            table,
            request.command_line.clone(),
            None,
        ));
    }
    log::info!("parent suspended; entering child {}", request.guest_path);
    let (output, code) = hook.run_child(context, child);
    foreground.store(parent, Ordering::Release);
    drop(saved);
    state.audio.resume_output();
    log::info!("child finished with code 0x{code:08x}; resuming preserved parent");
    host.resume_parent(&hook, output, code);
    state.framebuffer.frame_counter = state.framebuffer.frame_counter.wrapping_add(1);
    state.reset_foreground_input();
    host.reset_child_input();
    finish_inline(state, request, code);
}

/// Answer CreateProcess or release a scheduled launch.
pub fn publish_launch(state: &mut KernelState, request: &ProcessLaunch, result: Result<u32, u32>) {
    if let Some(key) = request.call_key {
        // CreateProcess releases the child after committing PROCESS_INFORMATION.
        state.launches.reply(key, result);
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
}

fn finish_inline(state: &mut KernelState, request: &ProcessLaunch, code: u32) {
    if let Some(table) = state.object_handles.child(request.process_handle) {
        table.complete_process_exit(code);
        table.set_exit(Some(0), code);
        table.mark_inactive();
    }
    signal_exit(state, request, code);
}

pub(crate) fn signal_exit(state: &mut KernelState, request: &ProcessLaunch, code: u32) {
    state.sync_transferred_handles();
    if let Some(child) = state.child_processes.get_mut(&request.process_handle) {
        child.exit_code = Some(code);
    }
    for handle in [request.process_handle, request.thread_handle] {
        if let Some(mut event) = state.events.get_mut(&handle) {
            event.signalled = true;
        }
    }
}

#[cfg(test)]
#[path = "child_tests.rs"]
mod tests;
