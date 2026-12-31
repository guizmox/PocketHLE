//! One launch sequence for library games, child processes and restored sessions.
use super::{
    child::ChildHost, release_process, EntryPoint, Frontend, GuestProgram, LaunchError,
    NativeLaunch, ProcessStartup,
};
use crate::{ce::Environment, devices::Devices, SessionFailure};
use pocket_core::{
    kernel::{
        memory_division::MemoryDivision, FrameHook, Framebuffer, KernelState, ProcessHandleContext,
    },
    Emulator,
};
use pocket_library::{session_diagnostic::ExitPhase, GameEntry, LauncherConfig, LauncherProfile};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU32},
        Arc,
    },
};

pub struct Request<'a> {
    pub library_root: &'a Path,
    pub game: &'a GameEntry,
    pub card_root: &'a Path,
    pub guest_path: Option<&'a str>,
    pub inherited_ram: Option<MemoryDivision>,
    pub handle_context: Option<ProcessHandleContext>,
    pub startup: Option<ProcessStartup>,
}

/// Process-local state. Child processes inherit the CE environment only,
/// never a parent's result, error or launch history.
pub struct Lifecycle {
    pub ce_environment: Option<Environment>,
    pub started: bool,
    pub startup_exit: ExitPhase,
    pub runtime_error: Option<String>,
    launched_child: bool,
    display: super::child::DisplayClaim,
}
impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            ce_environment: None,
            started: false,
            startup_exit: ExitPhase::Normal,
            runtime_error: None,
            launched_child: false,
            display: super::child::DisplayClaim::default(),
        }
    }
}
impl Lifecycle {
    pub fn child(&self) -> Self {
        Self {
            ce_environment: self.ce_environment.clone(),
            display: super::child::DisplayClaim::for_child(),
            ..Self::default()
        }
    }
    pub fn bind<'a>(
        &'a mut self,
        stop: &'a AtomicBool,
        foreground: &'a Arc<AtomicU32>,
        pid: &'a mut u32,
        failure: &'a SessionFailure,
        synchronous_launch: Option<&'a mut bool>,
        has_image: bool,
    ) -> Runtime<'a> {
        Runtime {
            environment: &mut self.ce_environment,
            stop,
            foreground,
            pid,
            started: &mut self.started,
            error: &mut self.runtime_error,
            failure,
            exit: &mut self.startup_exit,
            launched_child: &mut self.launched_child,
            display: &mut self.display,
            synchronous_launch,
            has_image,
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    #[test]
    fn child_starts_without_parent_diagnostics() {
        let parent = Lifecycle {
            started: true,
            startup_exit: ExitPhase::BriefDisplay,
            runtime_error: Some("parent".into()),
            launched_child: true,
            ..Lifecycle::default()
        };
        let child = parent.child();
        assert!(!child.started && !child.launched_child);
        assert!(child.runtime_error.is_none());
        assert!(matches!(child.startup_exit, ExitPhase::Normal));
        assert_eq!(parent.runtime_error.as_deref(), Some("parent"));
    }
}

/// Borrow fields for one phase only. The emulator needs the whole hook during execution.
pub struct Runtime<'a> {
    pub environment: &'a mut Option<Environment>,
    pub stop: &'a AtomicBool,
    pub foreground: &'a Arc<AtomicU32>,
    pub pid: &'a mut u32,
    pub started: &'a mut bool,
    pub error: &'a mut Option<String>,
    pub failure: &'a SessionFailure,
    pub exit: &'a mut ExitPhase,
    pub launched_child: &'a mut bool,
    pub display: &'a mut super::child::DisplayClaim,
    /// None when the frontend does not install a synchronous checkpoint handler.
    pub synchronous_launch: Option<&'a mut bool>,
    pub has_image: bool,
}

/// Poll after handling stop requests. Release the runtime borrow before
/// handing the complete hook to inline or concurrent child execution.
pub fn run_pending_child<H: Host>(hook: &mut H, state: &mut KernelState) {
    let runtime = hook.runtime();
    if runtime
        .display
        .update(state, *runtime.pid, runtime.foreground)
    {
        state.reset_foreground_input();
        hook.reset_child_input();
    }
    let runtime = hook.runtime();
    let Some(request) =
        super::child::take_pending(state, runtime.launched_child, runtime.synchronous_launch)
    else {
        return;
    };
    let parent = *runtime.pid;
    let foreground = Arc::clone(runtime.foreground);
    super::child::dispatch(hook, state, request, parent, foreground);
}

/// Snapshot the environment before reaping children. Read focus afterwards
/// because a completed child can return ownership to its parent.
pub fn frame_environment<H: Host>(hook: &mut H, state: &KernelState) -> Option<Environment> {
    let runtime = hook.runtime();
    runtime
        .environment
        .as_ref()
        .filter(|env| env.active_for(*runtime.pid, state))
        .cloned()
}

pub fn pumps_frame_input(
    environment: Option<&Environment>,
    pid: u32,
    foreground: &AtomicU32,
) -> bool {
    let focus = foreground.load(std::sync::atomic::Ordering::Acquire);
    environment.map_or(focus == pid, |env| env.pumps_input(pid, focus))
}

/// Frontend-owned resources and effects. Cargo can unify features across
/// frontends, so the caller also specifies its own CPU support.
pub trait Host: ChildHost + FrameHook {
    type Services;
    type Radio;
    type Image;
    const UNICORN: bool;

    fn runtime(&mut self) -> Runtime<'_>;
    fn configure(
        &mut self,
        services: &Self::Services,
        request: &Request<'_>,
        launch: &NativeLaunch<'_>,
        config: &LauncherConfig,
    );
    fn managed(&mut self, exe: &Path, launch: &NativeLaunch<'_>) -> (Self::Output, u32);
    fn platform(
        &mut self,
        launch: &NativeLaunch<'_>,
        emu: &mut Emulator,
        image: Option<&pocket_core::pe::LoadedImage>,
    );
    fn devices(&mut self, services: &Self::Services, devices: &Devices<'_>) -> Self::Radio;
    fn final_image(&mut self, frame: &Framebuffer) -> Option<Self::Image>;
    fn output(summary: String, image: Option<Self::Image>) -> Self::Output;
    fn join_children(&mut self);

    fn profile(_services: &Self::Services) -> LauncherProfile {
        LauncherProfile::Standard
    }
    fn capture_gles2(_services: &Self::Services) -> bool {
        false
    }
    fn execution_settings(
        &mut self,
        _services: &Self::Services,
        _emu: &mut Emulator,
        _request: &Request<'_>,
        _exe: &Path,
        _fps: Option<u32>,
    ) {
    }
    fn graphics_ready(
        &mut self,
        _emu: &mut Emulator,
        _request: &Request<'_>,
        _exe: &Path,
        _config: &LauncherConfig,
        _gizmondo: bool,
    ) {
    }
    fn publish_audio(&mut self, _emu: &mut Emulator) {}
    fn resume(
        &mut self,
        _emu: &mut Emulator,
        _lines: &mut Vec<String>,
    ) -> Result<EntryPoint, String> {
        Ok(EntryPoint::Fresh)
    }

    #[cfg(feature = "snapshots")]
    fn checkpoints(&mut self) -> Option<&mut crate::snapshot::ProcessSnapshots> {
        None
    }
    #[cfg(feature = "snapshots")]
    fn dock(&self, _services: &Self::Services) -> Option<pocket_core::activesync::Dock> {
        None
    }
}

/// Called only by frontends built with Unicorn. Keep the two failure contracts
/// distinct, including the point at which the CPU is dropped relative to joins.
#[cfg(feature = "snapshots")]
pub fn resume_snapshot<H: Host + crate::snapshot::Host>(
    hook: &mut H,
    emu: &mut Emulator,
    lines: &mut Vec<String>,
) -> Result<EntryPoint, String> {
    use crate::snapshot::{self, StartError};
    match snapshot::start(hook, emu) {
        Ok((pid, restored)) => {
            *hook.runtime().pid = pid;
            Ok(restored.map_or(EntryPoint::Fresh, EntryPoint::Restored))
        }
        Err(StartError::Register(error)) => {
            *hook.runtime().error = Some(error.clone());
            Err(error)
        }
        Err(StartError::Restore(error)) => {
            let reason = format!("Cannot restore snapshot: {error}");
            if let Some(group) = &hook.snapshots().restore_group {
                group.cancel(match H::FRONTEND {
                    Frontend::Desktop => error,
                    Frontend::Android => reason.clone(),
                });
            }
            match H::FRONTEND {
                Frontend::Desktop => {
                    lines.push(reason);
                    hook.runtime()
                        .stop
                        .store(true, std::sync::atomic::Ordering::Release);
                    hook.join_children();
                    Err(lines.join("\n"))
                }
                Frontend::Android => {
                    hook.fail(reason.clone());
                    Err(reason)
                }
            }
        }
    }
}

/// Configure input before choosing the managed runtime or a native CPU.
pub fn run<H: Host>(
    services: &H::Services,
    mut request: Request<'_>,
    hook: &mut H,
) -> (H::Output, u32) {
    let game = request.game;
    let program = GuestProgram::new(
        H::FRONTEND,
        game,
        request.library_root,
        request.card_root,
        request.guest_path,
    );
    let metadata = pocket_core::pe::load_file(&program.executable).ok();
    let load = || {
        pocket_library::Library::open_with_profile(request.library_root, H::profile(services))
            .map(|l| l.config().clone())
            .unwrap_or_default()
    };
    #[cfg(feature = "snapshots")]
    let (config, managed_restore) = if let Some(snapshots) = hook.checkpoints() {
        let mut config = snapshots.launch_config.clone().unwrap_or_else(load);
        snapshots.pin_execution_settings(&mut config);
        (config, snapshots.managed_restore.is_some())
    } else {
        (load(), false)
    };
    #[cfg(not(feature = "snapshots"))]
    let (config, managed_restore) = (load(), false);
    let launch = NativeLaunch::new(game, request.library_root, &config, metadata.as_ref());
    hook.configure(services, &request, &launch, &config);
    let mut lines = vec![format!("Application: {}", game.display_name)];
    if H::FRONTEND == Frontend::Android {
        lines.push(format!("Backend: {}", game.settings.cpu_backend.label()));
        lines.push(format!("Executable: {}", program.executable.display()));
    }
    if let Some(runtime) = metadata
        .as_ref()
        .and_then(|image| image.managed_runtime.as_ref())
    {
        match policy::managed(H::FRONTEND, request.guest_path.is_some(), managed_restore) {
            policy::Managed::Run => return hook.managed(&program.executable, &launch),
            policy::Managed::Reject => {
                lines.push(format!("Unsupported managed child process ({runtime})."));
                return (H::output(lines.join("\n"), None), 0xc0000135);
            }
            policy::Managed::Native => {}
        }
    }
    match launch.run_native(services, &mut request, &program, hook, &mut lines) {
        Ok(result) => result,
        Err(error) => {
            let (summary, code) = error.report(
                H::FRONTEND,
                lines,
                request.startup.as_mut().map(ProcessStartup::error_mut),
            );
            (H::output(summary, None), code)
        }
    }
}

impl NativeLaunch<'_> {
    fn run_native<H: Host>(
        &self,
        services: &H::Services,
        request: &mut Request<'_>,
        program: &GuestProgram<'_>,
        hook: &mut H,
        lines: &mut Vec<String>,
    ) -> Result<(H::Output, u32), LaunchError> {
        let exe = &program.executable;
        let primary = request.guest_path.is_none();
        let (mut emu, backend) = self.start_cpu(H::FRONTEND, H::UNICORN, lines)?;
        match H::FRONTEND {
            Frontend::Desktop => {
                lines.push(format!("Backend: {}", backend.label()));
                lines.push(format!("Executable: {}", exe.display()));
            }
            Frontend::Android => lines.push(format!("Effective backend: {}", backend.label())),
        }
        let fps = self.configure_execution(&mut emu);
        hook.execution_settings(services, &mut emu, request, exe, fps);
        let ce_image = self.load_image(&mut emu, exe, hook.runtime().environment)?;
        hook.platform(self, &mut emu, self.image);
        self.configure_resources(
            &mut emu,
            request.handle_context.take(),
            request.inherited_ram.take(),
            request.card_root,
        )?;
        // Both guards must survive execution and child shutdown.
        let _pack = crate::graphics_pack::enter(self.root, self.game);
        self.configure_graphics(&mut emu, H::capture_gles2(services));
        hook.graphics_ready(&mut emu, request, exe, self.config, self.gizmondo);
        let devices = self.devices();
        let _radio = hook.devices(services, &devices);
        self.configure_devices(&mut emu, &devices, ce_image.as_deref(), primary)?;
        self.prepare_display(hook, &mut emu, &devices, primary, lines);
        let pid = self.prepare_guest(
            &mut emu,
            program,
            request.startup.as_mut(),
            hook.runtime().stop,
            lines,
        )?;
        *hook.runtime().pid = pid;
        let entry = match hook.resume(&mut emu, lines) {
            Ok(entry) => entry,
            Err(summary) => {
                // Android releases the CPU before joining. Desktop handles
                // restore cancellation in its callback while the CPU is alive.
                if H::FRONTEND == Frontend::Android {
                    drop(emu);
                    hook.join_children();
                }
                return Ok((H::output(summary, None), 13));
            }
        };
        #[cfg(feature = "snapshots")]
        let restored = !matches!(&entry, EntryPoint::Fresh);
        #[cfg(feature = "snapshots")]
        if restored {
            hook.runtime().display.restored();
        }
        #[cfg(feature = "snapshots")]
        let _attachment = if primary {
            hook.dock(services).and_then(|dock| {
                self.attach(dock, hook.runtime(), &emu, ce_image.clone(), restored)
            })
        } else {
            None
        };
        if H::FRONTEND == Frontend::Desktop {
            emu.start_audio();
        }
        let view = bind_view(hook.runtime(), &mut emu);
        #[cfg(feature = "snapshots")]
        if restored && H::FRONTEND == Frontend::Desktop {
            let pid = emu.process().unwrap().state.object_handles.process_id();
            *hook.runtime().pid = pid;
            if hook
                .checkpoints()
                .is_some_and(|s| s.restore_group.is_none())
            {
                hook.runtime()
                    .foreground
                    .store(pid, std::sync::atomic::Ordering::Release);
            }
        }
        Ok(self.execute_process(hook, emu, view, entry, lines))
    }

    fn prepare_display<H: Host>(
        &self,
        hook: &mut H,
        emu: &mut Emulator,
        devices: &Devices<'_>,
        primary: bool,
        lines: &mut Vec<String>,
    ) {
        if H::FRONTEND == Frontend::Android {
            self.apply_registry(emu);
            // Kotlin polls as soon as the surface is ready.
            if primary {
                hook.publish_audio(emu);
            }
            emu.start_audio();
        } else if devices.uses_fixed_gps() {
            lines.push(format!(
                "GPS: simulated fixed position ({:.7}, {:.7})",
                self.config.gps_fixed_latitude, self.config.gps_fixed_longitude
            ));
        }
        let (w, h) = self.configure_screen(emu);
        let suffix = if H::FRONTEND == Frontend::Desktop && self.gizmondo {
            " (Gizmondo)"
        } else {
            ""
        };
        lines.push(format!("Screen: {w}x{h}{suffix}"));
        if H::FRONTEND == Frontend::Desktop {
            self.apply_registry(emu);
        }
    }

    #[cfg(feature = "snapshots")]
    fn attach(
        &self,
        dock: pocket_core::activesync::Dock,
        state: Runtime<'_>,
        emu: &Emulator,
        image: Option<Arc<pocket_core::ce_image::WindowsCeImage>>,
        restored: bool,
    ) -> Option<pocket_core::activesync::Attachment> {
        let environment = state.environment.as_ref()?;
        let device = pocket_core::activesync::Device::capture(&emu.process().unwrap().state, image)
            .after_restore(restored)
            .with_library(&self.root.join(self.game.relative_dir()), &self.game.id);
        dock.attach(environment.attach_services(device, state.foreground.clone()))
            .map_err(|e| log::warn!("ActSync unavailable: {e}"))
            .ok()
    }

    fn execute_process<H: Host>(
        &self,
        hook: &mut H,
        mut emu: Emulator,
        view: Option<crate::ce::ViewLease>,
        entry: EntryPoint,
        lines: &mut Vec<String>,
    ) -> (H::Output, u32) {
        let report = self.execute(&mut emu, hook, entry);
        let state = hook.runtime();
        report.stop(&mut emu, state.error, state.failure, state.stop, lines);
        let image = emu.process_mut().and_then(|p| {
            let frame = p
                .state
                .presentation_framebuffer()
                .map_err(|error| log::error!("final presentation failed: {error}"))
                .ok()?;
            if frame.is_all_black() {
                None
            } else {
                hook.final_image(&frame)
            }
        });
        let state = hook.runtime();
        let blank = !state.has_image && image.is_none();
        let (code, phase) = report.finish(&emu, *state.launched_child, blank, lines);
        *state.exit = phase;
        release_process(emu, view, code);
        #[cfg(feature = "snapshots")]
        if let Some(snapshots) = hook.checkpoints() {
            snapshots.participant = None;
        }
        hook.join_children();
        (H::output(lines.join("\n"), image), code)
    }
}

fn bind_view(state: Runtime<'_>, emu: &mut Emulator) -> Option<crate::ce::ViewLease> {
    let view = state.environment.as_ref().map(|environment| {
        environment.bind_keyboard(*state.pid, &mut emu.process_mut().unwrap().state);
        environment.lease(*state.pid, state.foreground.clone())
    });
    *state.started = true;
    view
}

#[path = "process_policy.rs"]
mod policy;
