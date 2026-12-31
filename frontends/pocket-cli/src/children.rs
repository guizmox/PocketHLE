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
        vfs::VfsNamespace, FrameAction, FrameHook, InputEvent, KernelState, ProcessHandleContext,
        ProcessLaunch,
    },
    Emulator, GlesDriver,
};
use pocket_session::launch::{
    child::{publish_launch, start_worker, Clock, DisplayClaim},
    ProcessStartup,
};
use std::{
    collections::VecDeque,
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

/// The host window belongs to the main thread. Children exchange their picture
/// and the user's input with it here.
#[derive(Default)]
struct Window {
    open: bool,
    frame: Option<(u32, u32, Vec<u8>)>,
    input: VecDeque<InputEvent>,
}

struct Shared {
    setup: Setup,
    foreground: Arc<AtomicU32>,
    stop: AtomicBool,
    /// Input files, scheduled input and frame capture follow the foreground.
    hooks: Mutex<MultiHook>,
    window: Mutex<Window>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) struct ProcessHook {
    shared: Arc<Shared>,
    pid: u32,
    claim: DisplayClaim,
    jobs: Vec<ChildJob<((), u32)>>,
    last_frame: u64,
    #[cfg(feature = "display")]
    display: Option<super::display_window::DisplayHook>,
}

impl ProcessHook {
    pub(super) fn root(setup: Setup, hooks: MultiHook) -> Self {
        Self::new(
            Arc::new(Shared {
                setup,
                foreground: Arc::new(AtomicU32::new(1)),
                stop: AtomicBool::new(false),
                hooks: Mutex::new(hooks),
                window: Mutex::default(),
            }),
            1,
            DisplayClaim::default(),
        )
    }

    fn new(shared: Arc<Shared>, pid: u32, claim: DisplayClaim) -> Self {
        Self {
            shared,
            pid,
            claim,
            jobs: Vec::new(),
            last_frame: 0,
            #[cfg(feature = "display")]
            display: None,
        }
    }

    #[cfg(feature = "display")]
    pub(super) fn set_display(&mut self, display: super::display_window::DisplayHook) {
        lock(&self.shared.window).open = true;
        self.display = Some(display);
    }

    fn owns_display(&self) -> bool {
        self.shared.foreground.load(Ordering::Acquire) == self.pid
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
            |job| self.jobs.push(job),
            move |startup| {
                let code = run_child(&shared, &child, handles, &namespace, startup).unwrap_or_else(
                    |error| {
                        log::error!("child {:?}: {error:#}", child.guest_path);
                        0xc000_0001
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
        let frame = lock(&self.shared.window).frame.take();
        if let Some((width, height, pixels)) = frame {
            if let Err(error) = display.present_pixels(width, height, &pixels) {
                log::error!("window presentation failed: {error:#}");
                self.shared.stop.store(true, Ordering::Release);
            }
        }
        let (open, events) = display.poll_input();
        lock(&self.shared.window).input.extend(events);
        if !open {
            self.shared.stop.store(true, Ordering::Release);
        }
    }
    #[cfg(not(feature = "display"))]
    fn poll_display(&mut self) {}

    /// Children can outlive the program that started them, as with a launcher.
    pub(super) fn finish(&mut self) {
        while self.jobs.iter().any(|job| !job.thread.is_finished()) {
            self.poll_display();
            if self.shared.stop.load(Ordering::Acquire) {
                for job in &self.jobs {
                    job.table
                        .terminate_remote_process(job.table.process_id(), 0xc000_0001);
                    job.table.allow_start();
                }
            }
            thread::sleep(Duration::from_millis(4));
        }
        if child_jobs::finish(&mut self.jobs, &self.shared.stop) {
            log::error!("a child process worker panicked");
        }
    }

    pub(super) fn request_stop(&self) {
        self.shared.stop.store(true, Ordering::Release);
    }

    #[cfg(feature = "display")]
    fn on_window(&mut self, state: &mut KernelState) {
        let front = self.owns_display();
        if let Some(display) = self.display.as_mut().filter(|_| front) {
            if display.on_frame(state) == FrameAction::Stop {
                self.request_stop();
            }
        } else if self.display.is_some() {
            self.poll_display();
        } else {
            self.exchange_window(state);
        }
    }
    #[cfg(not(feature = "display"))]
    fn on_window(&mut self, state: &mut KernelState) {
        self.exchange_window(state);
    }

    fn exchange_window(&mut self, state: &mut KernelState) {
        if !self.owns_display() {
            return;
        }
        let mut window = lock(&self.shared.window);
        if !window.open {
            return;
        }
        state.pending_input.extend(window.input.drain(..));
        if state.framebuffer.frame_counter == self.last_frame || window.frame.is_some() {
            return;
        }
        self.last_frame = state.framebuffer.frame_counter;
        match state.presentation_framebuffer() {
            Ok(frame) => {
                let (width, height) = frame.presentation_size();
                let mut rgba = Vec::new();
                frame.snapshot_presentation_rgba8888_into(&mut rgba);
                let pixels = rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| {
                        pocket_core::kernel::framebuffer::colorref_to_rgb565(
                            u32::from(p[0]) | u32::from(p[1]) << 8 | u32::from(p[2]) << 16,
                        )
                        .to_le_bytes()
                    })
                    .collect();
                window.frame = Some((width, height, pixels));
            }
            Err(error) => log::error!("child presentation failed: {error}"),
        }
    }
}

impl Drop for ProcessHook {
    fn drop(&mut self) {
        if !self.jobs.is_empty() {
            self.request_stop();
            self.finish();
        }
    }
}

impl FrameHook for ProcessHook {
    fn on_frame(&mut self, state: &mut KernelState) -> FrameAction {
        if self.claim.update(state, self.pid, &self.shared.foreground) {
            state.reset_foreground_input();
        }
        if let Some(request) = state.take_process_launch() {
            let result = self.start(state, &request);
            publish_launch(state, &request, result);
        }
        if child_jobs::reap(&mut self.jobs) {
            log::error!("a child process worker panicked");
        }
        if self.owns_display() {
            let action = lock(&self.shared.hooks).on_frame(state);
            if action == FrameAction::Stop {
                self.request_stop();
            }
        }
        self.on_window(state);
        if self.shared.stop.load(Ordering::Acquire) {
            FrameAction::Stop
        } else {
            FrameAction::Continue
        }
    }
}

fn beside(path: &std::path::Path, pid: u32) -> PathBuf {
    let part =
        |value: Option<&std::ffi::OsStr>| value.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, extension) = (part(path.file_stem()), part(path.extension()));
    path.with_file_name(format!("{stem}.process-{pid}.{extension}"))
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
    state
        .attach_handle_context(handles)
        .map_err(anyhow::Error::msg)?;
    state.vfs.inherit_namespace(namespace);
    state.launches.enable();
    emu.set_module_path(&request.guest_path);
    if let Some((directory, _)) = request.guest_path.rsplit_once('\\') {
        emu.set_default_dir(&format!("{directory}\\"));
    }
    emu.set_synthetic_message_budget(setup.message_budget);
    emu.set_startup_command_line(&request.command_line)?;
    if let Some(path) = &setup.trace {
        let file = std::fs::File::create(beside(path, pid))?;
        emu.set_trace_sink(Box::new(std::io::BufWriter::new(file)));
    }
    if let Some(path) = &setup.audio {
        emu.capture_audio_to(&beside(path, pid))?;
    }
    // CreateProcess writes PROCESS_INFORMATION before the child runs.
    if !startup.ready(&shared.stop) {
        return Ok(0xc000_0001);
    }
    let mut hook = ProcessHook::new(shared.clone(), pid, DisplayClaim::for_child());
    emu.start_audio();
    let result = emu.run_with_hook(&mut hook);
    emu.stop_audio();
    let code = emu
        .process()
        .and_then(|process| process.state.process_exit_code)
        .unwrap_or(0);
    drop(emu);
    hook.finish();
    result?;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_captures_stay_beside_the_parent_file() {
        assert_eq!(
            beside(std::path::Path::new("out/sound.wav"), 3),
            std::path::Path::new("out/sound.process-3.wav")
        );
    }
}
