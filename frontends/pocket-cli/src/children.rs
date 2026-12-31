//! Child processes of a game started with `pockethle run`.
//!
//! Some packages split the game over several programs, for example a launcher
//! or a sound server. Each child gets its own CPU and thread, like in the
//! graphical launchers. The process in front receives the input and is the one
//! captured. Windows CE images use `session` instead.
use super::{CpuBackend, MultiHook};
use anyhow::{Context, Result};
use pocket_core::{
    child_jobs::{self, ChildJob},
    kernel::{
        handles::HandleTable, vfs::VfsNamespace, FrameAction, FrameHook, KernelState,
        ProcessHandleContext, ProcessLaunch,
    },
    Emulator, GlesDriver,
};
use pocket_session::launch::{
    child::{publish_launch, start_worker, Clock, DisplayClaim},
    ProcessStartup,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

/// Settings of the first process that its children repeat.
#[derive(Clone)]
pub(super) struct Setup {
    pub backend: CpuBackend,
    #[cfg(feature = "unicorn")]
    pub experimental_vfp: bool,
    pub programmable_gles: bool,
    pub gles_driver: GlesDriver,
    pub halt_on_unimplemented: bool,
    pub max_slices: u64,
    pub instructions_per_slice: u64,
    pub message_budget: u64,
    pub screen: (u32, u32),
    pub trace: Option<PathBuf>,
    pub audio: Option<PathBuf>,
}

const FAILED: u32 = 0xc000_0001;

/// All descendants belong to the run. A worker must publish its own exit
/// without waiting for a grandchild that may itself wait for that exit.
#[derive(Default)]
struct Workers {
    jobs: Mutex<Vec<ChildJob<((), u32)>>>,
    stop: AtomicBool,
    failure: pocket_session::SessionFailure,
}

impl Workers {
    fn fail(&self, message: String) {
        self.failure.signal(&self.stop, message);
    }

    /// Only the root thread joins workers. Never hold the list while waiting
    /// for a live worker, which may be registering another child.
    fn reap(&self) -> bool {
        let mut jobs = lock(&self.jobs);
        if child_jobs::reap(&mut jobs) {
            self.fail("child process worker panicked".into());
        }
        if self.stop.load(Ordering::Acquire) {
            for job in jobs.iter() {
                cancel(&job.table);
            }
        }
        !jobs.is_empty()
    }
}

fn cancel(table: &HandleTable) {
    table.terminate_remote_process(table.process_id(), FAILED);
    table.allow_start();
}

struct Shared {
    setup: Setup,
    foreground: Arc<AtomicU32>,
    workers: Workers,
    /// Input files, scheduled input and frame capture follow the foreground.
    hooks: Mutex<MultiHook>,
    #[cfg(feature = "display")]
    window: Mutex<Option<super::display_window::Mailbox>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) struct ProcessHook {
    shared: Arc<Shared>,
    pid: u32,
    claim: DisplayClaim,
    awaiting_release: Vec<HandleTable>,
    #[cfg(feature = "display")]
    display: Option<super::display_window::DisplayHook>,
}

impl ProcessHook {
    pub(super) fn root(setup: Setup, hooks: MultiHook) -> Self {
        Self::new(
            Arc::new(Shared {
                setup,
                foreground: Arc::new(AtomicU32::new(1)),
                workers: Workers::default(),
                hooks: Mutex::new(hooks),
                #[cfg(feature = "display")]
                window: Mutex::default(),
            }),
            1,
        )
    }

    fn new(shared: Arc<Shared>, pid: u32) -> Self {
        Self {
            shared,
            pid,
            claim: DisplayClaim::default(),
            awaiting_release: Vec::new(),
            #[cfg(feature = "display")]
            display: None,
        }
    }

    #[cfg(feature = "display")]
    pub(super) fn set_display(&mut self, display: super::display_window::DisplayHook) {
        *lock(&self.shared.window) = Some(Default::default());
        self.display = Some(display);
    }

    fn owns_display(&self) -> bool {
        self.shared.foreground.load(Ordering::Acquire) == self.pid
    }

    fn track(&mut self, job: ChildJob<((), u32)>) {
        self.awaiting_release.push(job.table.clone());
        lock(&self.shared.workers.jobs).push(job);
    }

    fn start(&mut self, state: &mut KernelState, request: &ProcessLaunch) -> Result<u32, u32> {
        let handles = state
            .child_handle_context(request.process_handle)
            .ok_or(6u32)?;
        let table = handles.table.clone();
        let namespace = state.vfs.namespace_snapshot();
        let shared = self.shared.clone();
        let child = request.clone();
        start_worker(
            &table,
            request.command_line.clone(),
            self.pid,
            self.shared.foreground.clone(),
            Clock::Inherit,
            |job| self.track(job),
            move |startup| {
                let code = run_child(&shared, &child, handles, &namespace, startup).unwrap_or_else(
                    |error| {
                        log::warn!("loading child {:?}: {error:#}", child.guest_path);
                        FAILED
                    },
                );
                ((), code)
            },
        )?;
        log::info!("started child process {:?}", request.guest_path);
        Ok(request.process_handle)
    }

    /// Present and feed a child from the thread that owns the window.
    #[cfg(feature = "display")]
    fn poll_display(&mut self) {
        let Some(display) = &mut self.display else {
            return;
        };
        let mut window = lock(&self.shared.window);
        if let Some(window) = window.as_mut() {
            window.select(self.shared.foreground.load(Ordering::Acquire));
            match window.poll(display) {
                Ok(true) => {}
                Ok(false) => self.request_stop(),
                Err(error) => self.shared.workers.fail(format!("display: {error:#}")),
            }
        }
    }

    fn release_pending(&mut self) {
        for table in self.awaiting_release.drain(..) {
            if !table.start_allowed() {
                cancel(&table);
            }
        }
    }

    /// Keep pumping the main window after a launcher exits.
    pub(super) fn finish(&mut self) -> Result<()> {
        self.release_pending();
        while self.shared.workers.reap() {
            #[cfg(feature = "display")]
            self.poll_display();
            thread::sleep(Duration::from_millis(4));
        }
        if let Some(error) = self.shared.workers.failure.first() {
            anyhow::bail!(error);
        }
        Ok(())
    }

    pub(super) fn request_stop(&self) {
        self.shared.workers.stop.store(true, Ordering::Release);
    }
}

impl Drop for ProcessHook {
    fn drop(&mut self) {
        self.release_pending();
        if self.pid == 1 && self.shared.workers.reap() {
            self.request_stop();
            while self.shared.workers.reap() {
                thread::sleep(Duration::from_millis(4));
            }
        }
    }
}

impl FrameHook for ProcessHook {
    fn on_frame(&mut self, state: &mut KernelState) -> FrameAction {
        if self.pid == 1 {
            self.shared.workers.reap();
        }
        if self.shared.workers.stop.load(Ordering::Acquire) {
            return FrameAction::Stop;
        }
        self.awaiting_release.retain(|table| !table.start_allowed());
        self.claim.update(state, self.pid, &self.shared.foreground);
        if let Some(request) = state.take_process_launch() {
            let result = self.start(state, &request);
            publish_launch(state, &request, result);
        }
        if self.owns_display() {
            let mut hooks = lock(&self.shared.hooks);
            if self.owns_display() && hooks.on_frame(state) == FrameAction::Stop {
                self.request_stop();
            }
        }
        #[cfg(feature = "display")]
        {
            if let Some(window) = lock(&self.shared.window).as_mut() {
                if self.owns_display() {
                    window.select(self.pid);
                    if let Err(error) = window.exchange(state) {
                        self.shared
                            .workers
                            .fail(format!("process {} display: {error:#}", self.pid));
                    }
                }
            }
            self.poll_display();
        }
        if self.shared.workers.stop.load(Ordering::Acquire) {
            FrameAction::Stop
        } else {
            FrameAction::Continue
        }
    }
}

fn beside(path: &std::path::Path, pid: u32) -> PathBuf {
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push(format!(".process-{pid}"));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

fn run_child(
    shared: &Arc<Shared>,
    request: &ProcessLaunch,
    handles: ProcessHandleContext,
    namespace: &VfsNamespace,
    mut startup: ProcessStartup,
) -> Result<u32> {
    let setup = &shared.setup;
    let pid = handles.table.process_id();
    let mut emu = match setup.backend {
        CpuBackend::Stub => Emulator::with_stub_cpu(),
        #[cfg(feature = "unicorn")]
        CpuBackend::Unicorn => {
            Emulator::with_unicorn_vfp_mode(pocket_core::cpu::Arch::Arm, setup.experimental_vfp)?
        }
        #[cfg(feature = "unicorn")]
        CpuBackend::Mips => Emulator::with_unicorn_cpu_for_arch(pocket_core::cpu::Arch::Mips)?,
    };
    emu.set_halt_on_unimplemented(setup.halt_on_unimplemented);
    emu.max_slices = setup.max_slices;
    emu.instruction_budget_per_slice = setup.instructions_per_slice;
    emu.load_pe(&request.executable)?;
    emu.set_programmable_gles(setup.programmable_gles);
    emu.set_pocket_pc_input(true);
    emu.set_pocketpc_processor(None)?;
    emu.set_gles_driver(setup.gles_driver);
    emu.set_screen_size(setup.screen.0, setup.screen.1);
    let state = &mut emu.process_mut().context("child is not loaded")?.state;
    // Handle attachment and command-line allocation use the desktop
    // startup convention (ERROR_NOT_ENOUGH_MEMORY).
    *startup.error_mut() = 8;
    state
        .attach_handle_context(handles)
        .map_err(anyhow::Error::msg)?;
    state.vfs.inherit_namespace(namespace);
    state.object_handles.defer_process_exit();
    startup.prepare_display(state);
    state.launches.enable_concurrent_only();
    emu.set_module_path(&request.guest_path);
    if let Some((directory, _)) = request.guest_path.rsplit_once('\\') {
        emu.set_default_dir(&format!("{directory}\\"));
    }
    emu.set_synthetic_message_budget(setup.message_budget);
    emu.set_startup_command_line(&request.command_line)?;
    // A host capture failure must be visible to the CLI caller. It is not
    // evidence that the guest supplied a malformed executable.
    *startup.error_mut() = 5;
    let capture = (|| -> Result<()> {
        if let Some(path) = &setup.trace {
            let file = std::fs::File::create(beside(path, pid))?;
            emu.set_trace_sink(Box::new(std::io::BufWriter::new(file)));
        }
        if let Some(path) = &setup.audio {
            emu.capture_audio_to(&beside(path, pid))?;
        }
        Ok(())
    })();
    if let Err(error) = capture {
        shared
            .workers
            .fail(format!("child {pid} capture: {error:#}"));
        return Err(error);
    }
    // CreateProcess writes PROCESS_INFORMATION before the child runs.
    if !startup.ready(&shared.workers.stop) {
        return Ok(FAILED);
    }
    let mut hook = ProcessHook::new(shared.clone(), pid);
    emu.start_audio();
    let result = emu.run_with_hook(&mut hook);
    emu.stop_audio();
    let code = emu
        .process()
        .and_then(|process| process.state.process_exit_code)
        .unwrap_or(0);
    drop(emu);
    if let Err(error) = result {
        shared
            .workers
            .fail(format!("child {:?}: {error:#}", request.guest_path));
        return Ok(FAILED);
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> ProcessHook {
        ProcessHook::root(
            Setup {
                backend: CpuBackend::Stub,
                #[cfg(feature = "unicorn")]
                experimental_vfp: false,
                programmable_gles: false,
                gles_driver: GlesDriver::Generic,
                halt_on_unimplemented: true,
                max_slices: 1,
                instructions_per_slice: 1,
                message_budget: 1,
                screen: (240, 320),
                trace: None,
                audio: None,
            },
            MultiHook { hooks: Vec::new() },
        )
    }

    fn held_worker(hook: &mut ProcessHook) -> HandleTable {
        let (_, table) = HandleTable::default().new_child().unwrap();
        table.hold_start();
        let child = table.clone();
        let shared = hook.shared.clone();
        start_worker(
            &table,
            String::new(),
            1,
            shared.foreground.clone(),
            Clock::Host,
            |job| hook.track(job),
            move |mut startup| {
                let ready = startup.ready(&shared.workers.stop);
                (
                    (),
                    if ready {
                        child.take_process_termination().unwrap_or(42)
                    } else {
                        FAILED
                    },
                )
            },
        )
        .unwrap();
        table
    }

    #[test]
    fn launcher_exit_cancels_only_unpublished_children() {
        let mut hook = root();
        let held = held_worker(&mut hook);
        let running = held_worker(&mut hook);
        running.allow_start();
        hook.release_pending();
        assert!(held.start_allowed());
        hook.finish().unwrap();
        assert_eq!(held.exit_code(held.process_id(), None), Some(FAILED));
        assert_eq!(running.exit_code(running.process_id(), None), Some(42));
        assert!(!hook.shared.workers.stop.load(Ordering::Acquire));
    }

    #[test]
    fn stop_releases_startup_and_joins_workers() {
        let mut hook = root();
        let child = held_worker(&mut hook);
        hook.request_stop();
        hook.finish().unwrap();
        assert_eq!(child.exit_code(child.process_id(), None), Some(FAILED));
        assert!(lock(&hook.shared.workers.jobs).is_empty());
    }

    #[test]
    fn first_worker_error_survives_sibling_shutdown() {
        let mut hook = root();
        hook.shared.workers.fail("CPU execution failed".into());
        hook.shared.workers.fail("later error".into());
        assert_eq!(
            hook.finish().unwrap_err().to_string(),
            "CPU execution failed"
        );
    }

    #[test]
    fn worker_panic_is_reported_by_the_root() {
        let mut hook = root();
        let (_, table) = HandleTable::default().new_child().unwrap();
        hook.track(ChildJob {
            table,
            thread: thread::spawn(|| panic!("worker failed")),
        });
        assert!(hook.finish().unwrap_err().to_string().contains("panicked"));
        assert!(hook.shared.workers.stop.load(Ordering::Acquire));
    }

    #[test]
    fn loader_refusal_is_returned_to_the_guest() {
        let mut hook = root();
        let (_, table) = HandleTable::default().new_child().unwrap();
        let result = start_worker(
            &table,
            String::new(),
            1,
            hook.shared.foreground.clone(),
            Clock::Host,
            |job| hook.track(job),
            |mut startup| {
                *startup.error_mut() = 193;
                ((), FAILED)
            },
        );
        assert_eq!(result, Err(193));
        hook.finish().unwrap();
    }

    #[test]
    fn child_captures_stay_beside_the_parent_file() {
        assert_eq!(
            beside(std::path::Path::new("trace"), 2),
            PathBuf::from("trace.process-2")
        );
        assert_eq!(
            beside(std::path::Path::new("out/sound.wav"), 3),
            std::path::Path::new("out/sound.process-3.wav")
        );
    }
}
