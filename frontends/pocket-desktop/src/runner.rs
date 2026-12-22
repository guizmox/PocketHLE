//! Background runner that drives [`pocket_core::Emulator`] for the
//! desktop GUI.

use pocket_core::child_jobs::{self, ChildJob};
use pocket_core::winceapi::{self, SystemMediaCommand, SystemMediaInput, SystemMediaStatus};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use pocket_core::kernel::{FrameAction, FrameHook, InputEvent, KernelState};
use pocket_core::Emulator;
use pocket_library::{is_gizmondo_game, CpuBackendPref, GameEntry};

/// Dirty GDI operations have no completed-frame boundary. Bound their snapshots
/// independently of Unlimited, rather than converting every intermediate blit.
#[cfg(feature = "unicorn")]
#[path = "runner/snapshots.rs"]
mod snapshots;
#[cfg(feature = "unicorn")]
use pocket_session::snapshot::resolve_program as resolve_snapshot_program;
#[cfg(all(test, feature = "unicorn"))]
#[path = "runner/snapshot_tests.rs"]
mod snapshot_tests;

const IMPLICIT_FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

fn frame_interval(limit: Option<u32>) -> Option<Duration> {
    match limit {
        Some(0) => None,
        Some(fps) => Some(Duration::from_nanos(1_000_000_000 / u64::from(fps))),
        None => Some(IMPLICIT_FRAME_INTERVAL),
    }
}

fn presentation_phase(
    last: Option<Instant>,
    now: Instant,
    interval: Option<Duration>,
) -> Option<Instant> {
    let Some(interval) = interval else {
        return Some(now);
    };
    let Some(last) = last else {
        return Some(now);
    };
    let elapsed = now.saturating_duration_since(last);
    if elapsed < interval {
        return None;
    }
    // Preserve phase without generating catch-up bursts after a pause.
    let remainder = Duration::from_nanos((elapsed.as_nanos() % interval.as_nanos()) as u64);
    Some(now - remainder)
}

#[derive(Debug, Clone)]
pub struct Runner {
    pub capture_gles2: bool,
    #[cfg(feature = "unicorn")]
    pub(crate) dock: pocket_core::activesync::Dock,
    visual: Arc<pocket_session::visual::VisualState>,
    pub(crate) sms_prompts: Arc<crate::cellular::Prompts>,
    library_profile: pocket_library::LauncherProfile,
    #[cfg(feature = "unicorn")]
    prepared_restore: Arc<Mutex<Option<(String, pocket_session::snapshot::PreparedRestore)>>>,
    inner: Arc<Mutex<()>>,
    missing_api_logging: Arc<AtomicBool>,
    shared_context_source: Arc<Mutex<Option<pocket_core::winceapi::gles::SharedContextSource>>>,
    shared_export: Arc<AtomicBool>,
}

impl Default for Runner {
    fn default() -> Self {
        Self {
            #[cfg(feature = "unicorn")]
            dock: Default::default(),
            visual: Default::default(),
            sms_prompts: Default::default(),
            library_profile: Default::default(),
            #[cfg(feature = "unicorn")]
            prepared_restore: Default::default(),
            inner: Default::default(),
            missing_api_logging: Arc::new(AtomicBool::new(true)),
            shared_context_source: Default::default(),
            capture_gles2: false,
            shared_export: Arc::new(AtomicBool::new(false)),
        }
    }
}
impl Runner {
    pub fn wait_cursor(&self) -> bool {
        self.visual.waiting()
    }
    #[cfg(feature = "unicorn")]
    pub fn cancel_prepared_restore(&self) {
        self.prepared_restore.lock().unwrap().take();
    }

    #[cfg(feature = "unicorn")]
    pub fn stage_restore(&self, id: String, prepared: pocket_session::snapshot::PreparedRestore) {
        *self.prepared_restore.lock().unwrap() = Some((id, prepared));
    }

    pub fn new(library_profile: pocket_library::LauncherProfile) -> Self {
        Self {
            library_profile,
            ..Self::default()
        }
    }

    pub fn set_shared_context_source(
        &self,
        source: Option<pocket_core::winceapi::gles::SharedContextSource>,
    ) {
        *self
            .shared_context_source
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = source;
    }

    pub fn shared_export_policy(&self) -> Arc<AtomicBool> {
        self.shared_export.clone()
    }

    /// Stop publication first, then allow the worker's final CPU snapshot while
    /// the UI sharing source is still alive. Closing it before join prevents a
    /// GPU-only worker from creating its first readback context at shutdown.
    pub(crate) fn stop_shared_worker(
        &self,
        context: &mut Option<pocket_core::winceapi::gles::ExternalGpuContext>,
        input: &mut Option<Sender<InputCommand>>,
        frames: &mut Option<crate::latest_frame::Receiver<FrameSnapshot>>,
        worker: &mut Option<std::thread::JoinHandle<()>>,
    ) {
        self.shared_export.store(false, Ordering::Release);
        self.set_shared_context_source(None);
        if let Some(input) = input.take() {
            let _ = input.send(InputCommand::Stop);
        }
        frames.take();
        if let Some(worker) = worker.take() {
            let _ = worker.join();
        }
        if let Some(context) = context.as_mut() {
            context.close();
        }
        context.take();
    }

    pub fn set_missing_api_logging(&self, enabled: bool) {
        self.missing_api_logging.store(enabled, Ordering::Relaxed);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_game(
        &self,
        library_root: PathBuf,
        game: GameEntry,
        live_tx: Option<crate::latest_frame::Sender<FrameSnapshot>>,
        input_rx: Option<Receiver<InputCommand>>,
        gps_notice_tx: Option<Sender<(f64, f64)>>,
        dependency_notice_tx: Option<Sender<String>>,
        system_media: SystemMediaView,
        restore_snapshot: bool,
    ) -> (
        RunOutcome,
        Option<pocket_library::session_diagnostic::Diagnostic>,
    ) {
        #[cfg(feature = "unicorn")]
        let mut game = game;
        let _guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut hook = RunHook::new(live_tx, input_rx);
        self.visual.set_cursor(0);
        hook.visual = self.visual.clone();
        hook.system_media = system_media;
        hook.gps_notice_tx = gps_notice_tx;
        hook.dependency_notice_tx = dependency_notice_tx;
        #[cfg(feature = "unicorn")]
        let mut card_root = game.gizmondo_storage_card_root(&library_root);
        #[cfg(not(feature = "unicorn"))]
        let card_root = game.gizmondo_storage_card_root(&library_root);
        if is_gizmondo_game(&game, &library_root)
            && game.settings.storage_card_dir.is_some()
            && !card_root.is_dir()
        {
            let summary = format!("SD Card folder does not exist: {}", card_root.display());
            let diagnostic =
                pocket_library::session_diagnostic::startup_failure(summary.clone(), Vec::new());
            return (
                RunOutcome {
                    summary,
                    framebuffer: None,
                },
                Some(diagnostic),
            );
        }
        if restore_snapshot {
            #[cfg(feature = "unicorn")]
            {
                let staged = self.prepared_restore.lock().unwrap().take();
                let saved = match staged {
                    Some((id, prepared)) if id == game.id => Ok(Some(prepared)),
                    _ => {
                        let config = pocket_library::Library::open_with_profile(
                            &library_root,
                            self.library_profile,
                        )
                        .map(|l| l.config().clone())
                        .unwrap_or_default();
                        let context = pocket_session::LaunchContext {
                            library: library_root.clone(),
                            game: game.clone(),
                            card: card_root.clone(),
                            config,
                        };
                        pocket_session::snapshot::prepare(&context)
                    }
                };
                match saved {
                    Ok(Some(prepared)) => {
                        let target = prepared.install(&mut hook.snapshots);
                        card_root = target.context.card;
                        game = target.context.game;
                        game.executable =
                            game.child_executable_reference(&library_root, &target.executable);
                    }
                    Ok(None) => {
                        return (
                            RunOutcome {
                                summary: String::new(),
                                framebuffer: None,
                            },
                            None,
                        )
                    }
                    Err(error) => {
                        let summary = format!("Cannot restore snapshot: {error}");
                        let diagnostic = pocket_library::session_diagnostic::startup_failure(
                            summary.clone(),
                            Vec::new(),
                        );
                        return (
                            RunOutcome {
                                summary,
                                framebuffer: None,
                            },
                            Some(diagnostic),
                        );
                    }
                }
            }
        }
        #[cfg(feature = "unicorn")]
        let snapshot_program = hook.snapshots.program_path().map(str::to_owned);
        #[cfg(not(feature = "unicorn"))]
        let snapshot_program: Option<String> = None;
        #[cfg(feature = "unicorn")]
        let game = {
            let mut game = game;
            if let Some(path) = snapshot_program.as_deref() {
                match resolve_snapshot_program(&library_root, &game, &card_root, path) {
                    Ok(path) => {
                        game.executable = game.child_executable_reference(&library_root, &path)
                    }
                    Err(error) => {
                        let summary = format!("Cannot restore snapshot: {error}");
                        let diagnostic = pocket_library::session_diagnostic::startup_failure(
                            summary.clone(),
                            Vec::new(),
                        );
                        return (
                            RunOutcome {
                                summary,
                                framebuffer: None,
                            },
                            Some(diagnostic),
                        );
                    }
                }
            }
            game
        };
        let ((outcome, code), log) = pocket_library::session_diagnostic::capture(|| {
            self.run_process(
                &library_root,
                &game,
                &card_root,
                snapshot_program.as_deref(),
                None,
                None,
                None,
                &mut hook,
            )
        });
        let session_error = hook
            .session_error
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let diagnostic = pocket_library::session_diagnostic::classify(
            hook.stopped_by_user || hook.user_stop.load(Ordering::Acquire),
            hook.started,
            code,
            hook.startup_exit,
            hook.runtime_error.as_deref().or(session_error.as_deref()),
            &outcome.summary,
            log,
        );
        (outcome, diagnostic)
    }

    fn run_process(
        &self,
        library_root: &PathBuf,
        game: &GameEntry,
        card_root: &PathBuf,
        guest_path: Option<&str>,
        inherited_ram: Option<pocket_core::kernel::memory_division::MemoryDivision>,
        handle_context: Option<pocket_core::kernel::ProcessHandleContext>,
        startup: Option<ProcessStartup>,
        hook: &mut RunHook,
    ) -> (RunOutcome, u32) {
        let source = self
            .shared_context_source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let result = pocket_core::winceapi::gles::with_shared_context_source(source, || {
            pocket_core::winceapi::gles::with_shared_frame_export(
                self.shared_export.clone(),
                || {
                    self.run_process_inner(
                        library_root,
                        game,
                        card_root,
                        guest_path,
                        inherited_ram,
                        handle_context,
                        startup,
                        hook,
                    )
                },
            )
        });
        #[cfg(feature = "unicorn")]
        if let Some(group) = &hook.snapshots.restore_group {
            group.cancel(format!(
                "process stopped before device restore completed: {}",
                result.0.summary
            ));
        }
        result
    }

    fn run_process_inner(
        &self,
        library_root: &PathBuf,
        game: &GameEntry,
        card_root: &PathBuf,
        guest_path: Option<&str>,
        inherited_ram: Option<pocket_core::kernel::memory_division::MemoryDivision>,
        handle_context: Option<pocket_core::kernel::ProcessHandleContext>,
        mut startup: Option<ProcessStartup>,
        hook: &mut RunHook,
    ) -> (RunOutcome, u32) {
        let exe = if guest_path.is_some() {
            game.executable_path(library_root)
        } else {
            game.launch_path(library_root)
        };
        let mut summary_lines = vec![format!("Application: {}", game.display_name)];

        let metadata = pocket_core::pe::load_file(&exe).ok();
        let machine = metadata
            .as_ref()
            .map(|image| image.machine)
            .unwrap_or(pocket_core::pe::machine::ARM);
        // The Stub CPU does not interpret instructions — it is a
        // trace-only harness that exists so loader-level code can be
        // unit-tested without pulling in unicorn-engine. Trying to
        // actually `run` a game on it is guaranteed to crash with
        // "guest jumped to unmapped address 0x00000000" because the
        // stub never sets LR while pretending to call a guest
        // function. End users who click "Run" in the GUI always
        // want the real ARM core, regardless of what is persisted in
        // their `library.json` — so when a Stub-backed game is
        // launched and unicorn is compiled in, we silently promote
        // the run to Unicorn. This is defense-in-depth on top of
        // [`pocket_library::Library::migrate_legacy_entries`], which
        // covers users who downgrade or who have a stale
        // `library.json` from before that migration existed.
        let launcher_config = {
            #[cfg(feature = "unicorn")]
            let pinned = hook.snapshots.launch_config.clone();
            #[cfg(not(feature = "unicorn"))]
            let pinned: Option<pocket_library::LauncherConfig> = None;
            let config = pinned.unwrap_or_else(|| {
                pocket_library::Library::open_with_profile(library_root, self.library_profile)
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
        if !game.is_windows_ce() {
            hook.smartphone_keypad =
                game.settings.pocketpc_phone_softkeys && !is_gizmondo_game(&game, &library_root);
            hook.accelerometer_keys.configure(
                game.settings.accelerometer_arrows,
                (game.settings.rotation.degrees() / 90) as u8,
            );
            if !is_gizmondo_game(&game, &library_root)
                && game.settings.accelerometer_output == pocket_library::AccelerometerOutput::Stick
            {
                hook.accelerometer_keys.set_aim(
                    launcher_config.stylus_stick.clone(),
                    (240, 320),
                    game.settings.controls_mode()
                        == pocket_library::stylus_grid::ControlsMode::Zones,
                );
            }
        }
        hook.launch_context = Some(LaunchContext {
            #[cfg(feature = "unicorn")]
            config: launcher_config.clone(),
            runner: self.clone(),
            library_root: library_root.clone(),
            game: game.clone(),
            card_root: card_root.clone(),
        });
        if (guest_path.is_none() || hook.has_managed_restore())
            && metadata
                .as_ref()
                .is_some_and(|image| image.managed_runtime.is_some())
        {
            return run_compact_framework(
                &exe,
                game,
                library_root,
                metadata.as_ref(),
                &launcher_config,
                hook,
            );
        }
        let requested_backend = game.settings.cpu_backend;
        let mut effective_backend = requested_backend;
        let unicorn = build_unicorn_for_machine(machine, launcher_config.experimental_vfp);
        let mut emu = match requested_backend {
            CpuBackendPref::Unicorn => match unicorn {
                Ok(emu) => emu,
                Err(e) => {
                    summary_lines.push(format!("Unicorn unavailable, falling back to stub: {e}"));
                    effective_backend = CpuBackendPref::Stub;
                    Emulator::with_stub_cpu()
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
                Err(_) => Emulator::with_stub_cpu(),
            },
        };
        summary_lines.push(format!("Backend: {}", effective_backend.label()));
        summary_lines.push(format!("Executable: {}", exe.display()));
        let fps_limit = game.settings.effective_frame_rate_limit(&launcher_config);
        emu.set_frame_rate_limit(fps_limit);
        hook.frame_interval = frame_interval(fps_limit);
        log::info!("PRESENTATION_LIMIT={} (completed frames; unbounded intermediate GDI updates remain coalesced)",
            fps_limit.filter(|fps| *fps != 0).map(|fps| format!("{fps} FPS")).unwrap_or_else(|| if fps_limit == Some(0) { "UNLIMITED".into() } else { "NATIVE".into() }));
        emu.set_unimplemented_api_sink(Box::new(
            pocket_core::winceapi::unimplemented_log::UnimplementedLog::new(
                library_root.join("pockethle-unimplemented-apis.log"),
                game.display_name.clone(),
                guest_path
                    .map(str::to_owned)
                    .unwrap_or_else(|| exe.display().to_string()),
                Arc::clone(&self.missing_api_logging),
            ),
        ));
        emu.max_slices = game.settings.max_slices;
        emu.instruction_budget_per_slice = game.settings.instructions_per_slice;

        let is_gizmondo = is_gizmondo_game(&game, &library_root);
        let ce_image = match pocket_session::ce::prepare(
            &mut emu,
            game,
            library_root,
            &mut hook.ce_environment,
        ) {
            Ok(image) => image,
            Err(error) => {
                return (
                    RunOutcome {
                        summary: format!("Cannot initialize Windows CE image: {error:#}"),
                        framebuffer: None,
                    },
                    0xc0000135,
                );
            }
        };
        if let Err(e) = pocket_session::ce::load_executable(&mut emu, game, library_root, &exe) {
            summary_lines.push(format!("load_pe failed: {e:#}"));
            return (
                RunOutcome {
                    summary: summary_lines.join("\n"),
                    framebuffer: None,
                },
                0xc0000135,
            );
        }

        // The screen has to be sized before the game runs: a GAPI title
        // reads the display geometry once during start-up and lays its
        // HUD out around it. `set_screen_size` requires `load_pe` to have
        // created the process first, so this call must come after the
        // load succeeds.
        // Gizmondo hardware has a native 320x240 landscape LCD. Detect the
        // platform before the title starts so GAPI sees the real geometry.
        emu.set_pocket_pc_input(!is_gizmondo);
        if is_gizmondo {
            emu.set_gizmondo_platform_identity();
        }
        emu.set_gizmondo_audio_compatibility(is_gizmondo);
        if let Some(process) = emu.process_mut() {
            process.state.accelerometer_to_arrows =
                !game.is_windows_ce() && game.settings.accelerometer_arrows.enabled();
            if !is_gizmondo && !game.is_windows_ce() {
                process.state.virtual_tilt_axes =
                    game.settings.effective_tilt_axes(&launcher_config);
            }
            process.state.touch_steering.enabled = !is_gizmondo
                && !game.is_windows_ce()
                && (game.settings.controls_mode()
                    == pocket_library::stylus_grid::ControlsMode::Zones);
        }
        if !is_gizmondo && !game.is_windows_ce() {
            let tx = hook.dependency_notice_tx.clone();
            emu.configure_pocketpc_dependencies(library_root, move |message| {
                if let Some(tx) = &tx {
                    let _ = tx.send(message);
                }
            });
        }
        if let Some(context) = handle_context {
            context.table.defer_process_exit();
            if let Some(process) = emu.process_mut() {
                if let Err(error) = process.state.attach_handle_context(context) {
                    if let Some(startup) = startup.as_mut() {
                        startup.error = 8;
                    }
                    summary_lines.push(format!("Cannot inherit process resources: {error}"));
                    return (
                        RunOutcome {
                            summary: summary_lines.join("\n"),
                            framebuffer: None,
                        },
                        0xc0000017,
                    );
                }
            }
        }
        let ram = inherited_ram.or_else(|| {
            is_gizmondo
                .then(pocket_core::kernel::memory_division::MemoryDivision::gizmondo_sdk_default)
        });
        if !emu.set_memory_division(ram) {
            if let Some(startup) = startup.as_mut() {
                startup.error = 8;
            }
            summary_lines.push("Insufficient device RAM to load process".to_string());
            return (
                RunOutcome {
                    summary: summary_lines.join("\n"),
                    framebuffer: None,
                },
                0xc0000017,
            );
        }
        if !is_gizmondo && !game.is_windows_ce() {
            if let Err(error) = emu.configure_pocketpc_storage(library_root) {
                if let Some(startup) = startup.as_mut() {
                    startup.error = 29;
                }
                return (
                    RunOutcome {
                        summary: format!("Cannot initialize PocketPC storage: {error:#}"),
                        framebuffer: None,
                    },
                    29,
                );
            }
        }
        if game.is_gizmondo_shell() {
            if let Err(error) =
                pocket_session::gizmondo_profile::configure(&mut emu, game, library_root, card_root)
            {
                if let Some(startup) = startup.as_mut() {
                    startup.error = 29;
                }
                summary_lines.push(format!("Cannot mount Gizmondo profile: {error:#}"));
                return (
                    RunOutcome {
                        summary: summary_lines.join("\n"),
                        framebuffer: None,
                    },
                    29,
                );
            }
        }

        if !is_gizmondo {
            if let Err(error) = emu.set_pocketpc_processor(&launcher_config.pocketpc_processor) {
                log::warn!("{error}; using default PXA270 identity");
                let _ = emu.set_pocketpc_processor("pxa270");
            }
        }
        let profile = game.settings.gpu_compatibility_profile;
        let programmable = !is_gizmondo
            && (profile.programmable_gles()
                || metadata
                    .as_ref()
                    .is_some_and(pocket_library::uses_programmable_gles));
        // A process can expose GLES2 entry points and still use GLES1 through
        // libGLES_CM/CL. Keep the GLES1 backend tied to the global setting.
        let _pack = pocket_session::graphics_pack::enter(library_root, game);
        emu.set_gpu_renderer(launcher_config.gpu_renderer);
        emu.set_gizmondo_goforce_driver(is_gizmondo);
        emu.set_programmable_gles(programmable);
        if programmable && self.capture_gles2 {
            pocket_core::winceapi::gles2::capture_textures_on_start();
        }
        emu.set_goforce_5500_profile(!is_gizmondo && profile.nvidia_combiners());
        emu.set_nv_combiner_allowed(is_gizmondo || profile.nvidia_combiners());
        emu.set_intel2700g_profile(!is_gizmondo && profile.intel_depth_bias());
        emu.set_gles_internal_resolution(launcher_config.gles_internal_resolution);
        log::info!("Gizmondo GPS configuration: gizmondo={} host_enabled={} fixed_enabled={} latitude={} longitude={}",is_gizmondo,launcher_config.gps_enabled,launcher_config.gps_fixed_enabled,launcher_config.gps_fixed_latitude,launcher_config.gps_fixed_longitude);
        use pocket_session::devices::{Devices, SetupError};
        let devices = Devices::new(game, library_root, &launcher_config, is_gizmondo);
        let _cellular = devices
            .radio
            .is_host()
            .then(|| crate::cellular::install(self.sms_prompts.clone()));
        if let Some(process) = emu.process_mut() {
            hook.colors_random_gps = devices.random_gps_config();
            if let Err(error) = devices.apply(
                &mut process.state,
                ce_image.as_deref(),
                guest_path.is_none(),
            ) {
                let code = match &error {
                    SetupError::Gps(_) | SetupError::Colors(_) => 87,
                    SetupError::Registry(_) | SetupError::Identity(_) => 29,
                };
                if !matches!(&error, SetupError::Identity(_)) {
                    if let Some(startup) = startup.as_mut() {
                        startup.error = code;
                    }
                }
                summary_lines.push(error.to_string());
                return (
                    RunOutcome {
                        summary: summary_lines.join("\n"),
                        framebuffer: None,
                    },
                    code,
                );
            }
            if devices.uses_fixed_gps() {
                summary_lines.push(format!(
                    "GPS: simulated fixed position ({:.7}, {:.7})",
                    launcher_config.gps_fixed_latitude, launcher_config.gps_fixed_longitude
                ));
            }
        }
        if !is_gizmondo {
            if let Err(e) = emu
                .set_pocketpc_identity(
                    &game.settings.pocketpc_owner_name,
                    &game.settings.pocketpc_device_name,
                    &game.settings.pocketpc_device_id,
                )
                .and_then(|_| emu.set_pocketpc_preset_hex(&game.settings.pocketpc_preset_id))
                .and_then(|_| emu.set_pocketpc_random_seed(&game.settings.pocketpc_random_seed))
                .and_then(|_| {
                    emu.set_pocketpc_oem_identity(
                        &game.settings.pocketpc_oem_info,
                        &game.settings.pocketpc_platform_type,
                    )
                })
            {
                summary_lines.push(format!("Invalid PocketPC identity: {e}"));
                return (
                    RunOutcome {
                        summary: summary_lines.join("\n"),
                        framebuffer: None,
                    },
                    87,
                );
            }
        }
        let (screen_w, screen_h) = if is_gizmondo {
            game.settings.screen.gizmondo_size()
        } else {
            game.settings.screen.resolve_image(metadata.as_ref())
        };
        emu.set_screen_size(screen_w, screen_h);
        if !is_gizmondo {
            emu.set_egl_surface_format(game.settings.egl_surface_format);
        }
        emu.set_pocketpc_gapi_columns(if is_gizmondo {
            (screen_w, screen_h) == (320, 240)
                && metadata
                    .as_ref()
                    .is_some_and(pocket_library::analysis::uses_rotated_gizmondo_lcd)
        } else {
            game.settings.pocketpc_gapi_columns
        });
        if launcher_config.show_ips {
            if let Some(process) = emu.process_mut() {
                process.state.framebuffer.enable_ips();
            }
        }
        summary_lines.push(format!(
            "Screen: {screen_w}x{screen_h}{}",
            if is_gizmondo { " (Gizmondo)" } else { "" }
        ));

        for value in &game.registry {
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
        if let Some((key, dir)) = pocket_library::cab_defaults::missing_save_dir(&game.registry) {
            if let Some(process) = emu.process_mut() {
                process.state.registry.apply_cab_save_default(key, dir);
            }
        }

        let extracted = game.extracted_dir(&library_root);

        if !game.is_windows_ce() && !game.is_gizmondo_shell() {
            emu.mount_read_only_dir("\\Application\\", &extracted);
            emu.mount_read_only_dir("\\Program Files\\", &extracted);
            emu.mount_read_only_dir("\\Program Files\\Game\\", &extracted);
            emu.mount_read_only_dir("\\expresso\\", &extracted);
            if is_gizmondo {
                // A real Gizmondo has two distinct storage areas: the game lives on
                // the removable SD card while persistent save data lives on the
                // internal `\Flash Disk`. Alternative builds need an isolated
                // backing directory because they reuse the standard card's paths.
                // Preserve guest WinCE paths such as
                // `\Flash Disk\MyGames\Midway\Midway96.sav` work unchanged.
                let flash_disk = game.gizmondo_flash_dir(library_root);
                emu.mount_save_dir("\\Flash Disk\\", &flash_disk);
                summary_lines.push(format!(
                    "Mounted Gizmondo Flash Disk at {}",
                    flash_disk.display()
                ));

                emu.mount_read_only_dir("\\SD Card\\", card_root);
                emu.mount_read_only_dir("\\Storage Card\\", card_root);
                if game.settings.storage_card_dir.is_none() {
                    emu.mount_read_only_dir("\\SD Card\\Game\\", &extracted);
                    emu.mount_read_only_dir("\\Storage Card\\Game\\", &extracted);
                }
                log::info!("Gizmondo SD Card directory: {}", card_root.display());
                summary_lines.push(format!(
                    "Mounted Gizmondo SD-card layout at {}",
                    card_root.display()
                ));
            }
            // A game that keeps its assets in one archive opens it by
            // absolute path built from its own module path -- Spore Origins
            // asks for `\Program Files\EA\Spore v1.0.4\data.vfs`. Mount the
            // extracted directory where the cabinet said it would be
            // installed and report that path from `GetModuleFileNameW`,
            // the way the CLI already does for a cab. Without it the
            // archive never opens and the game calls through a pointer it
            // never stored, which surfaces as READ_UNMAPPED at 0x2.
            for (prefix, directory) in game.install_mounts(library_root) {
                emu.mount_read_only_dir(&prefix, directory);
            }
            let origin = if startup.is_some() {
                pocket_library::LaunchOrigin::Child
            } else {
                pocket_library::LaunchOrigin::Library
            };
            if let Some(defaults) = game.launch_defaults(library_root, origin) {
                let paths = defaults.paths;
                emu.mount_read_only_dir(
                    &paths.install_prefix,
                    game.install_mount_dir(library_root, &paths.install_prefix),
                );
                emu.set_module_path(&paths.module_path);
                emu.set_default_dir(&paths.working_dir);
                if let Some(args) = defaults.arguments {
                    if let Err(error) = emu.set_startup_command_line(&args) {
                        summary_lines.push(format!("Portable arguments unavailable: {error:#}"));
                    }
                }
                summary_lines.push(format!("Module path: {}", paths.module_path));
                let save_dir = game.save_dir(library_root);
                emu.mount_save_dir(&paths.save_prefix, &save_dir);
                if let Some(alias) = &paths.save_alias {
                    emu.mount_save_dir(alias, &save_dir);
                    summary_lines.push(format!("CAB writable alias: {alias}"));
                }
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
                for (prefix, directory) in game.gizmondo_card_save_mounts(library_root) {
                    emu.mount_save_dir(&prefix, directory);
                }
            }
            if !is_gizmondo {
                for (prefix, directory) in game.application_data_mounts(library_root) {
                    emu.mount_isolated_save_dir(&prefix, directory);
                }
            }
            if game.my_documents_uses_separate_directory(library_root) {
                emu.mount_isolated_save_dir(
                    r"\My Documents",
                    game.save_dir(library_root).join("my-documents"),
                );
            }
            if !is_gizmondo && game.source_cab.to_ascii_lowercase().ends_with(".cab") {
                if let Some(install_dir) = game.install_dir.as_deref() {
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
        }
        // Use the real card-relative executable path after installing aliases.
        // CoPilot derives pid.cfg from GetModuleFileNameW and exits immediately
        // when a nested application is falsely reported at the card root.
        if is_gizmondo && !game.is_gizmondo_shell() {
            if let Some(guest_exe) = game.gizmondo_guest_exe_path(library_root) {
                emu.set_module_path(&guest_exe);
                if let Some((directory, _)) = guest_exe.rsplit_once('\\') {
                    emu.set_default_dir(&format!("{directory}\\"));
                }
                log::info!("Gizmondo module path: {guest_exe}");
                summary_lines.push(format!("Module path: {guest_exe}"));
            }
        }
        // GUI users actually play the game, so don't auto-fire
        // `WM_QUIT` after a fixed number of synthetic messages —
        // budget=0 means "run until the user stops or the game
        // calls ExitProcess". Real input from the virtual D-pad /
        // stylus tap arrives through `input_rx` and feeds the
        // synthetic message pump in pocket-winceapi.
        emu.set_synthetic_message_budget(0);

        if let Some(guest_exe) = guest_path {
            emu.set_module_path(guest_exe);
            if let Some((directory, _)) = guest_exe.rsplit_once('\\') {
                emu.set_default_dir(&format!("{directory}\\"));
            }
            if let Some(parent) = exe
                .parent()
                .filter(|_| !game.is_windows_ce() && !game.is_gizmondo_shell())
            {
                emu.mount_read_only_dir("\\Application\\", parent);
                emu.mount_read_only_dir("\\Program Files\\Game\\", parent);
            }
        }
        if let Some(process) = emu.process_mut() {
            process.state.process_launch_enabled = true;
        }

        hook.pid = emu.process().unwrap().state.object_handles.process_id();
        if let Some(startup) = startup.as_mut() {
            if let Err(error) = emu.set_startup_command_line(&startup.command_line) {
                startup.error = 8;
                summary_lines.push(format!("command line failed: {error:#}"));
                return (
                    RunOutcome {
                        summary: summary_lines.join("\n"),
                        framebuffer: None,
                    },
                    0xc0000017,
                );
            }
            if let Some(ack) = startup.ack.take() {
                let _ = ack.send(Ok(()));
            }
            // The parent commits PROCESS_INFORMATION before releasing startup.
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
            .map(|snapshot| hook.restore_checkpoint(&mut emu, snapshot))
            .transpose()
        {
            Ok(restored) => restored,
            Err(error) => {
                summary_lines.push(format!("Cannot restore snapshot: {error:#}"));
                if let Some(group) = &hook.snapshots.restore_group {
                    group.cancel(format!("{error:#}"));
                }
                hook.stop_all.store(true, Ordering::Release);
                hook.finish_children();
                return (
                    RunOutcome {
                        summary: summary_lines.join("\n"),
                        framebuffer: None,
                    },
                    13,
                );
            }
        };
        #[cfg(feature = "unicorn")]
        {
            hook.pid = emu.process().unwrap().state.object_handles.process_id();
            match hook.snapshots.domain.register(hook.pid) {
                Ok(participant) => hook.snapshots.participant = Some(participant),
                Err(error) => {
                    hook.runtime_error = Some(error.clone());
                    return (
                        RunOutcome {
                            summary: error,
                            framebuffer: None,
                        },
                        13,
                    );
                }
            }
        }
        #[cfg(feature = "unicorn")]
        let _attachment = if let Some(environment) = hook
            .ce_environment
            .as_ref()
            .filter(|_| guest_path.is_none())
        {
            self.dock
                .attach(
                    environment.attach_services(
                        pocket_core::activesync::Device::capture(
                            &emu.process().unwrap().state,
                            ce_image.clone(),
                        )
                        .after_restore(restored.is_some())
                        .with_library(&library_root.join(game.relative_dir()), &game.id),
                        hook.foreground.clone(),
                    ),
                )
                .map_err(|e| log::warn!("ActSync unavailable: {e}"))
                .ok()
        } else {
            None
        };
        emu.start_audio();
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
            && !game.is_windows_ce()
            && game.source_cab.to_ascii_lowercase().ends_with(".cab");
        let history = watch.then(|| {
            pocket_core::winceapi::startup_trace::Capture::start(
                pocket_library::session_diagnostic::STARTUP_DIAGNOSTIC_WINDOW,
            )
        });
        let started_at = std::time::Instant::now();
        #[cfg(feature = "unicorn")]
        let run_result = if let Some(restored) = restored {
            hook.pid = emu.process().unwrap().state.object_handles.process_id();
            if hook.snapshots.restore_group.is_none() {
                hook.foreground.store(hook.pid, Ordering::Release);
            }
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
            hook.session_error
                .lock()
                .unwrap_or_else(|error| error.into_inner())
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

        let framebuffer = emu.process_mut().and_then(|p| {
            let frame = p
                .state
                .presentation_framebuffer()
                .map_err(|error| log::error!("final presentation failed: {error}"))
                .ok()?;
            (!frame.is_all_black()).then(|| FrameSnapshot::from_framebuffer(&frame))
        });
        let exit_code = if run_result.is_ok() {
            emu.process()
                .and_then(|p| p.state.process_exit_code)
                .unwrap_or(0)
        } else {
            0xc0000005
        };
        let blank = !hook.saw_non_black && framebuffer.is_none();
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
        // A surviving child may wait for this process to exit. Publish completion
        // after private RAM is refunded, BEFORE joining those surviving children.
        // Otherwise a child waiting for its parent and the host joining that child
        // wait on each other. Thread exits remain independently observable.
        let table = emu.process().map(|p| p.state.object_handles.clone());
        drop(emu);
        drop(ce_view);
        pocket_core::winceapi::gles::deferred_frame::release_reader();
        if let Some(table) = table {
            table.complete_process_exit(exit_code);
        }
        #[cfg(feature = "unicorn")]
        {
            hook.snapshots.participant = None;
        }
        hook.finish_children();
        (
            RunOutcome {
                summary: summary_lines.join("\n"),
                framebuffer,
            },
            exit_code,
        )
    }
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

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub summary: String,
    pub framebuffer: Option<FrameSnapshot>,
}

#[derive(Debug, Clone)]
pub struct FrameSnapshot {
    /// Identity of this produced image; clones/filter/rotation changes preserve it.
    pub image_id: u64,
    pub presentation_stats: pocket_core::kernel::framebuffer::PresentationStats,
    pub width: u32,
    pub height: u32,
    pub texture_width: u32,
    pub texture_height: u32,
    pub rgba: Vec<u8>,
    pub rgb565: Option<Arc<[u8]>>,
    pub text_input: bool,
    pub shared: Option<pocket_core::winceapi::gles::SharedFrame>,
    pub deferred: Option<Arc<pocket_core::kernel::framebuffer::deferred::DeferredPresentation>>,
    pub backlight: u32,
}

impl FrameSnapshot {
    pub(crate) fn next_image_id() -> u64 {
        pocket_core::kernel::framebuffer::next_image_identity()
    }
    pub(crate) fn from_shared(
        fb: &pocket_core::kernel::framebuffer::deferred::DeferredFramebuffer,
        shared: pocket_core::winceapi::gles::SharedFrame,
    ) -> Result<Self, String> {
        let source = fb
            .gpu_source()
            .cloned()
            .ok_or("missing GPU pixel authority")?;
        if source.logical_size() != fb.logical_size() || fb.bpp != 16 {
            return Err("shared logical geometry mismatch".into());
        }
        let deferred = Arc::new(
            pocket_core::kernel::framebuffer::deferred::DeferredPresentation::new(
                source,
                fb.backlight_level(),
            )?,
        );
        if deferred.size() != shared.size() {
            return Err("shared snapshot geometry mismatch".into());
        }
        Ok(Self {
            image_id: Self::next_image_id(),
            presentation_stats: fb.presentation_stats.clone(),
            width: fb.width,
            height: fb.height,
            texture_width: shared.size().0,
            texture_height: shared.size().1,
            rgba: Vec::new(),
            rgb565: None,
            text_input: false,
            shared: Some(shared),
            deferred: Some(deferred),
            backlight: fb.backlight_level(),
        })
    }
    /// Detach a saved image from a previous UI share group. Call before a
    /// planned context teardown, or after teardown only if pixels are cached.
    pub(crate) fn cpu_only(&self) -> Result<Self, String> {
        Ok(Self {
            image_id: self.image_id,
            presentation_stats: self.presentation_stats.clone(),
            width: self.width,
            height: self.height,
            texture_width: self.texture_width,
            texture_height: self.texture_height,
            rgba: self.cpu_rgba()?.into_owned(),
            rgb565: None,
            text_input: self.text_input,
            shared: None,
            deferred: None,
            backlight: self.backlight,
        })
    }
    /// CPU filters, captures and conversion failures request bytes explicitly.
    pub(crate) fn cpu_rgba(&self) -> Result<std::borrow::Cow<'_, [u8]>, String> {
        let expected = (self.texture_width as usize)
            .checked_mul(self.texture_height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or("snapshot size overflow")?;
        if self.rgba.len() == expected {
            return Ok(std::borrow::Cow::Borrowed(&self.rgba));
        }
        if let Some(pixels) = &self.rgb565 {
            if pixels.len() != expected / 2 {
                return Err("invalid RGB565 snapshot size".into());
            }
            let mut rgba = Vec::with_capacity(expected);
            for pixel in pixels.chunks_exact(2) {
                let word = u16::from_le_bytes([pixel[0], pixel[1]]);
                let color = pocket_core::kernel::framebuffer::rgb565_to_rgba8888(word);
                rgba.extend_from_slice(&color.to_le_bytes());
            }
            return Ok(std::borrow::Cow::Owned(rgba));
        }
        let deferred = self
            .deferred
            .as_ref()
            .ok_or("CPU fallback pixels unavailable")?;
        if deferred.size() != (self.texture_width, self.texture_height) {
            return Err("CPU fallback geometry mismatch".into());
        }
        Ok(std::borrow::Cow::Owned((*deferred.rgba()?).clone()))
    }
    fn from_framebuffer(fb: &pocket_core::kernel::Framebuffer) -> Self {
        let mut rgba = Vec::new();
        fb.snapshot_presentation_rgba8888_into(&mut rgba);
        Self {
            image_id: Self::next_image_id(),
            presentation_stats: fb.presentation_stats.clone(),
            rgb565: None,
            text_input: false,
            shared: None,
            deferred: None,
            backlight: fb.backlight_level(),
            width: fb.width,
            height: fb.height,
            texture_width: fb.presentation_size().0,
            texture_height: fb.presentation_size().1,
            rgba,
        }
    }

    /// Keep native RGB565 for the display when possible. Reuse the caller's
    /// scratch buffer when an alternate image or brightness requires RGBA.
    fn fill_from_framebuffer(fb: &pocket_core::kernel::Framebuffer, scratch: &mut Vec<u8>) -> Self {
        let rgb565 = fb
            .presentation_rgb565()
            .filter(|_| cfg!(target_endian = "little"))
            .map(Arc::from);
        let rgba = if rgb565.is_some() {
            Vec::new()
        } else {
            fb.snapshot_presentation_rgba8888_into(scratch);
            std::mem::take(scratch)
        };
        Self {
            image_id: Self::next_image_id(),
            presentation_stats: fb.presentation_stats.clone(),
            rgb565,
            text_input: false,
            shared: None,
            deferred: None,
            backlight: fb.backlight_level(),
            width: fb.width,
            height: fb.height,
            texture_width: fb.presentation_size().0,
            texture_height: fb.presentation_size().1,
            rgba,
        }
    }
}

pub(crate) type SystemMediaView = Arc<Mutex<Option<SystemMediaStatus>>>;

/// Command pushed by the GUI thread into the running emulator.
#[derive(Debug, Clone)]
pub enum InputCommand {
    TuneMaterial(
        Box<(
            pocket_core::winceapi::gles::pack::Rule,
            Option<image::RgbaImage>,
        )>,
        Sender<Result<pocket_core::winceapi::gles::pack::LiveControl, String>>,
    ),
    ExportTexture(
        pocket_core::winceapi::gles::pack::TextureKey,
        Sender<Result<Vec<u8>, String>>,
    ),
    RecordTextures(pocket_core::winceapi::gles::pack::CaptureSink),
    ScanMaterials(Sender<pocket_core::winceapi::gles::pack::Sample>),
    HighlightMaterial(
        pocket_core::winceapi::gles::pack::MaterialKey,
        Sender<Result<(), String>>,
    ),
    #[cfg(feature = "unicorn")]
    SaveSnapshot(Sender<Result<u64, String>>),
    SystemMedia(SystemMediaCommand),
    RecordAudio(Option<Arc<pocket_core::kernel::audio::OutputRecording>>),
    /// User input (tap / D-pad / key) to forward to the guest.
    Input(InputEvent),
    /// Explicitly choose another Colors Eiffel Tower simulated fix.
    /// "Back to library" button — ask the run loop to stop cleanly.
    Stop,
    StopForRestore,
}

/// Frame hook that:
///  - pushes one [`FrameSnapshot`] across `frame_tx` every time the
///    guest produces a new frame, so the GUI paints a live preview;
///  - drains pending [`InputCommand`]s from `input_rx` and forwards
///    them into the kernel's input queue / stop flag.
#[derive(Clone)]
struct LaunchContext {
    #[cfg(feature = "unicorn")]
    config: pocket_library::LauncherConfig,
    runner: Runner,
    library_root: PathBuf,
    game: GameEntry,
    card_root: PathBuf,
}

impl LaunchContext {
    fn child_executable_reference(
        &self,
        request: &pocket_core::kernel::ProcessLaunch,
    ) -> Result<PathBuf, String> {
        pocket_session::gizmondo_profile::child_executable_reference(
            &self.game,
            &self.library_root,
            &self.card_root,
            request,
        )
    }
}

struct ProcessStartup {
    ack: Option<Sender<Result<(), u32>>>,
    table: pocket_core::kernel::handles::HandleTable,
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

struct RunHook {
    visual: Arc<pocket_session::visual::VisualState>,
    #[cfg(feature = "unicorn")]
    snapshots: pocket_session::snapshot::ProcessSnapshots,
    system_media: SystemMediaView,
    last_system_media: Option<SystemMediaStatus>,
    media_was_foreground: bool,
    media_commands: Vec<SystemMediaCommand>,
    media_input: SystemMediaInput,
    recording_audio: Option<Arc<pocket_core::kernel::audio::OutputRecording>>,
    recording_audio_pending: bool,
    colors_random_gps: Option<pocket_library::LauncherConfig>,
    refresh_colors_gps: bool,
    gps_notice_tx: Option<Sender<(f64, f64)>>,
    dependency_notice_tx: Option<Sender<String>>,
    geofence_down: bool,
    frame_tx: Option<crate::latest_frame::Sender<FrameSnapshot>>,
    input_rx: Option<Arc<Mutex<Receiver<InputCommand>>>>,
    stop_all: Arc<AtomicBool>,
    foreground: Arc<AtomicU32>,
    pid: u32,
    children: Vec<ChildJob<(RunOutcome, u32)>>,
    last_frame: u64,
    last_overlay: u64,
    frame_send_failed: bool,
    input_disconnected: bool,
    /// Phase of the last published snapshot, shared by explicit and implicit paths.
    last_emit_at: Option<Instant>,
    frame_interval: Option<Duration>,
    last_completed: u64,
    /// Reusable host-side scratch buffer for the RGBA conversion.
    /// `FrameSnapshot::fill_from_framebuffer` swaps it with the
    /// outgoing `Vec<u8>` so we keep amortising the same allocation
    /// for the entire run instead of growing one per delivered frame.
    scratch: Vec<u8>,
    saw_non_black: bool,
    started: bool,
    startup_exit: pocket_library::session_diagnostic::ExitPhase,
    launched_child: bool,
    runtime_error: Option<String>,
    stopped_by_user: bool,
    restoring: bool,
    user_stop: Arc<AtomicBool>,
    session_error: Arc<Mutex<Option<String>>>,
    launch_context: Option<LaunchContext>,
    smartphone_keypad: bool,
    ce_environment: Option<pocket_session::ce::Environment>,
    accelerometer_keys: pocket_session::input::AccelerometerKeys,
}

impl RunHook {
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
                let mut child_game = context.game.clone();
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
                let clock = pocket_core::kernel::guest_clock::GuestClockSnapshot::capture();
                let clock_at = Instant::now();
                let spawned = std::thread::Builder::new()
                    .name(format!("pockethle-process-{}", table.process_id()))
                    .spawn(move || {
                        let result = clock.run_at(clock_at, || {
                            context.runner.run_process(
                                &context.library_root,
                                &child_game,
                                &context.card_root,
                                Some(&guest_path),
                                ram,
                                Some(handle_context),
                                Some(startup),
                                &mut child_hook,
                            )
                        });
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
                let mut child_game = context.game.clone();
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
                let (outcome, code) = context.runner.run_process(
                    &context.library_root,
                    &child_game,
                    &context.card_root,
                    Some(&request.guest_path),
                    state.memory_division.clone(),
                    state.child_handle_context(request.process_handle),
                    Some(ProcessStartup {
                        ack: None,
                        table: state.object_handles.child(request.process_handle).unwrap(),
                        command_line: request.command_line.clone(),
                        error: 193,
                    }),
                    &mut child_hook,
                );
                exit_code = code;
                self.foreground.store(self.pid, Ordering::Release);
                self.input_disconnected = child_hook.input_disconnected;
                self.stopped_by_user |= child_hook.stopped_by_user;
                // run_process has dropped its child Emulator and its media first.
                drop(saved);
                state.audio.resume_output();
                log::info!("child finished with code 0x{exit_code:08x}; resuming preserved parent");
                if exit_code != 0 {
                    log::warn!("child outcome: {}", outcome.summary);
                }
                self.reset_process();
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

    fn sync_system_media(&mut self) {
        let status = winceapi::system_media_status();
        if !self.media_was_foreground || status != self.last_system_media {
            self.media_was_foreground = true;
            self.last_system_media = status.clone();
            *self.system_media.lock().unwrap_or_else(|e| e.into_inner()) = status;
        }
    }

    fn drain_input(&mut self, pending: &mut std::collections::VecDeque<InputEvent>) -> bool {
        let media_active = self.last_system_media.is_some();
        let mut stop_requested = self.stop_all.load(Ordering::Acquire);
        if !self.input_disconnected {
            if let Some(rx) = self.input_rx.as_ref() {
                let rx = rx.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    match rx.try_recv() {
                        Ok(InputCommand::Input(ev)) => {
                            if self
                                .media_input
                                .capture(ev, media_active, &mut self.media_commands)
                            {
                                continue;
                            }
                            let ev = pocket_session::input::smartphone_keypad(
                                ev,
                                self.smartphone_keypad,
                            );
                            let Some(ev) = self.accelerometer_keys.accept(ev) else {
                                continue;
                            };
                            match ev {
                                InputEvent::KeyDown { vk: 0x73 } => {
                                    if !self.geofence_down && self.colors_random_gps.is_some() {
                                        self.refresh_colors_gps = true;
                                    }
                                    self.geofence_down = true;
                                }
                                InputEvent::KeyUp { vk: 0x73 } => self.geofence_down = false,
                                _ => {}
                            }
                            // Keep Geofence's normal guest behavior for all input sources.
                            pending.push_back(ev);
                        }

                        Ok(InputCommand::ExportTexture(key, tx)) => {
                            let _ = tx.send(pocket_core::winceapi::gles::original_pixels(key));
                        }
                        Ok(InputCommand::RecordTextures(sink)) => {
                            pocket_core::winceapi::gles::record_textures(sink)
                        }
                        Ok(InputCommand::ScanMaterials(tx)) => {
                            pocket_core::winceapi::gles::scan_materials(tx)
                        }
                        Ok(InputCommand::TuneMaterial(draft, tx)) => {
                            let (rule, image) = *draft;
                            let pixels = image.map(|im| (im.width(), im.height(), im.into_raw()));
                            let _ =
                                tx.send(pocket_core::winceapi::gles::tune_material(rule, pixels));
                        }
                        Ok(InputCommand::HighlightMaterial(key, tx)) => {
                            let _ = tx.send(pocket_core::winceapi::gles::highlight_material(key));
                        }
                        Ok(InputCommand::SystemMedia(command)) => {
                            self.media_commands.push(command);
                        }
                        Ok(InputCommand::RecordAudio(recording)) => {
                            self.recording_audio = recording;
                            self.recording_audio_pending = true;
                        }
                        #[cfg(feature = "unicorn")]
                        Ok(InputCommand::SaveSnapshot(reply)) => {
                            self.snapshots.requests.push(reply)
                        }
                        Ok(InputCommand::StopForRestore) => {
                            self.restoring = true;
                            self.user_stop.store(true, Ordering::Release);
                            stop_requested = true;
                        }
                        Ok(InputCommand::Stop) => {
                            self.user_stop.store(true, Ordering::Release);
                            stop_requested = true;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            self.input_disconnected = true;
                            self.user_stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            }
        }
        self.accelerometer_keys
            .poll(!media_active && !stop_requested, pending);
        self.stopped_by_user |= self.user_stop.load(Ordering::Acquire);
        if self.stopped_by_user {
            self.stop_all.store(true, Ordering::Release);
        }
        stop_requested || self.input_disconnected
    }

    fn child_hook(&self) -> Self {
        let mut hook = Self::new(self.frame_tx.clone(), None);
        hook.dependency_notice_tx = self.dependency_notice_tx.clone();
        hook.system_media = self.system_media.clone();
        hook.visual = self.visual.clone();
        hook.recording_audio = self.recording_audio.clone();
        hook.recording_audio_pending = true;
        hook.input_rx = self.input_rx.clone();
        hook.stop_all = self.stop_all.clone();
        hook.user_stop = self.user_stop.clone();
        hook.session_error = self.session_error.clone();
        hook.foreground = self.foreground.clone();
        hook.ce_environment = self.ce_environment.clone();
        #[cfg(feature = "unicorn")]
        {
            hook.snapshots = self.snapshots.child();
        }
        hook
    }
    fn finish_children(&mut self) {
        child_jobs::finish(&mut self.children, &self.stop_all);
    }

    fn reap_children(&mut self) {
        child_jobs::reap(&mut self.children);
    }

    fn reset_process(&mut self) {
        self.last_frame = 0;
        self.last_overlay = 0;
        self.last_completed = 0;
        self.last_emit_at = None;
        self.saw_non_black = false;
    }

    fn new(
        frame_tx: Option<crate::latest_frame::Sender<FrameSnapshot>>,
        input_rx: Option<Receiver<InputCommand>>,
    ) -> Self {
        Self {
            #[cfg(feature = "unicorn")]
            snapshots: Default::default(),
            visual: Default::default(),
            system_media: SystemMediaView::default(),
            last_system_media: None,
            media_was_foreground: false,
            media_commands: Vec::new(),
            media_input: SystemMediaInput::default(),
            recording_audio: None,
            recording_audio_pending: false,
            colors_random_gps: None,
            refresh_colors_gps: false,
            gps_notice_tx: None,
            dependency_notice_tx: None,
            geofence_down: false,
            frame_tx,
            input_rx: input_rx.map(|rx| Arc::new(Mutex::new(rx))),
            stop_all: Arc::new(AtomicBool::new(false)),
            foreground: Arc::new(AtomicU32::new(1)),
            pid: 1,
            children: Vec::new(),
            last_frame: 0,
            last_overlay: 0,
            frame_send_failed: false,
            input_disconnected: false,
            last_emit_at: None,
            frame_interval: Some(IMPLICIT_FRAME_INTERVAL),
            last_completed: 0,
            scratch: Vec::new(),
            saw_non_black: false,
            started: false,
            startup_exit: pocket_library::session_diagnostic::ExitPhase::Normal,
            launched_child: false,
            runtime_error: None,
            stopped_by_user: false,
            restoring: false,
            user_stop: Arc::new(AtomicBool::new(false)),
            session_error: Arc::new(Mutex::new(None)),
            launch_context: None,
            smartphone_keypad: false,
            ce_environment: None,
            accelerometer_keys: Default::default(),
        }
    }
}

fn run_compact_framework(
    exe: &std::path::Path,
    game: &GameEntry,
    library_root: &std::path::Path,
    image: Option<&pocket_core::pe::LoadedImage>,
    config: &pocket_library::LauncherConfig,
    hook: &mut RunHook,
) -> (RunOutcome, u32) {
    let tilt = game.settings.effective_tilt_axes(config);
    hook.accelerometer_keys
        .set_size(game.settings.screen.resolve_image(image));
    let mut input = std::collections::VecDeque::new();
    let sender = hook.frame_tx.clone();
    let mut framebuffer = None;
    let result = pocket_netcf::host::run(
        exe,
        pocket_netcf::host::Options {
            accelerometer_to_arrows: game.settings.accelerometer_arrows.enabled(),
            size: game.settings.screen.resolve_image(image),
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
            save_root: Some(game.save_dir(library_root)),
            guest_path: game
                .guest_launch_paths(library_root)
                .map(|paths| paths.module_path),
            tilt,
            gpu_renderer: config.gpu_renderer,
            gles_internal_resolution: config.gles_internal_resolution,
            frame_rate_limit: game.settings.effective_frame_rate_limit(config),
        },
        |events, _captures| {
            let stop = hook.drain_input(&mut input);
            #[cfg(feature = "unicorn")]
            pocket_session::snapshot::queue_managed_captures(hook, _captures);
            events.extend(input.drain(..));
            if hook.restoring {
                pocket_netcf::host::Poll::Discard
            } else if stop {
                pocket_netcf::host::Poll::Stop
            } else {
                pocket_netcf::host::Poll::Continue
            }
        },
        |frame| {
            let snapshot = FrameSnapshot::from_framebuffer(frame);
            if let Some(sender) = &sender {
                let _ = sender.send(snapshot.clone());
            }
            framebuffer = Some(snapshot);
        },
        |audio| audio.start(),
    );
    hook.started = framebuffer.is_some();
    hook.runtime_error = result.as_ref().err().cloned();
    let (summary, code) = match result {
        Ok(()) => ("Compact Framework session ended.".into(), 0),
        Err(error) => (error, 0xc0000135),
    };
    (
        RunOutcome {
            summary,
            framebuffer,
        },
        code,
    )
}

impl FrameHook for RunHook {
    #[cfg(feature = "unicorn")]
    fn checkpoint_requested(&mut self) -> bool {
        self.snapshots.requested(
            self.pid,
            self.foreground.load(Ordering::Acquire) == self.pid,
        )
    }

    #[cfg(feature = "unicorn")]
    fn checkpoint_requires_execution_gate(&self) -> bool {
        false // The callback acquires the gate only for a standalone capture.
    }

    #[cfg(feature = "unicorn")]
    fn on_checkpoint(
        &mut self,
        cpu: &mut dyn pocket_core::cpu::Cpu,
        process: &mut pocket_core::kernel::Process,
        point: pocket_core::kernel::ResumePoint,
    ) {
        if self.snapshots.synchronous_launch || process.state.suspended_process_launch.is_some() {
            self.run_suspended_child(cpu, process, point);
        } else {
            self.capture_checkpoint(cpu, process, point);
        }
    }

    fn on_frame(&mut self, state: &mut KernelState) -> FrameAction {
        let ce_environment = self
            .ce_environment
            .clone()
            .filter(|environment| environment.active_for(self.pid, state));

        self.reap_children();
        let active = {
            let focus = self.foreground.load(Ordering::Acquire);
            ce_environment
                .as_ref()
                .map_or(focus == self.pid, |env| env.pumps_input(self.pid, focus))
        };
        if active {
            self.visual.set_cursor(state.controls.cursor_handle);
        }
        let mut stop_requested = if active {
            self.sync_system_media();
            self.accelerometer_keys
                .set_size((state.framebuffer.width, state.framebuffer.height));
            let stop = if let Some(environment) = &ce_environment {
                let mut input = std::collections::VecDeque::new();
                let stop = self.drain_input(&mut input);
                if let Err(error) = environment.input(&mut input, &self.foreground) {
                    self.runtime_error = Some(error.to_string());
                    state.should_stop = true;
                    return FrameAction::Stop;
                }
                stop
            } else {
                self.drain_input(&mut state.pending_input)
            };
            if !self.media_commands.is_empty() {
                for command in self.media_commands.drain(..) {
                    winceapi::system_media_command(state, command);
                }
                self.sync_system_media();
            }
            stop
        } else {
            self.media_was_foreground = false;
            self.stop_all.load(Ordering::Acquire)
        };
        if let Some(environment) = &ce_environment {
            if let Err(error) = environment.drain(self.pid, state, &self.foreground) {
                self.runtime_error = Some(error.to_string());
                state.should_stop = true;
                return FrameAction::Stop;
            }
        }
        #[cfg(feature = "unicorn")]
        if self.foreground.load(Ordering::Acquire) == self.pid {
            self.snapshots.request(self.pid, state);
        }
        if std::mem::take(&mut self.recording_audio_pending) {
            state.audio.record_output(self.recording_audio.clone());
        }
        if std::mem::take(&mut self.refresh_colors_gps) && !stop_requested {
            if let Some(config) = self.colors_random_gps.as_ref() {
                if let Some(position) = config.simulated_gps_position() {
                    if state
                        .vfs
                        .gps_service()
                        .set_fixed_position(Some(position))
                        .is_ok()
                    {
                        if let Some(tx) = &self.gps_notice_tx {
                            let _ = tx.send(position);
                        }
                    }
                }
            }
        }
        if !stop_requested {
            self.run_pending_child(state);
        }
        stop_requested |= self.stopped_by_user;

        // Publish at the selected game limit. Unlimited explicit presents bypass
        // the interval; intermediate dirty GDI updates keep a bounded fallback. The hook is invoked after
        // every dispatched WinCE call; without throttling a single
        // game tick that does ~2k `BitBlt`s would generate ~2k
        // 300 KiB snapshots — the work that turned a logical 60 fps
        // game into a sub-1 fps preview in the desktop launcher.
        if let Some(environment) = &ce_environment {
            let result = environment.publish(self.pid, state, &self.foreground, |frame| {
                if !self.frame_send_failed {
                    let snapshot = FrameSnapshot {
                        image_id: frame.image_revision,
                        presentation_stats: frame.stats,
                        width: frame.logical[0],
                        height: frame.logical[1],
                        texture_width: frame.image[0],
                        texture_height: frame.image[1],
                        rgba: frame.rgba,
                        rgb565: None,
                        text_input: frame.text_input,
                        shared: None,
                        deferred: None,
                        backlight: 11, // Composed RGBA already includes device brightness.
                    };
                    if let Some(tx) = &self.frame_tx {
                        self.frame_send_failed = tx.send(snapshot).is_err();
                    }
                }
                Ok(())
            });
            if let Err(error) = result {
                self.runtime_error = Some(error.to_string());
                state.should_stop = true;
                return FrameAction::Stop;
            }
        }

        if ce_environment.is_none()
            && !self.frame_send_failed
            && self.foreground.load(Ordering::Acquire) == self.pid
        {
            if let Some(tx) = self.frame_tx.as_ref() {
                let overlay = match state.presentation_overlay_stamp() {
                    Ok(v) => v,
                    Err(error) => {
                        self.runtime_error = Some(error);
                        state.should_stop = true;
                        return FrameAction::Stop;
                    }
                };
                let counter = state.framebuffer.frame_counter;
                let guest_changed = counter != self.last_frame;
                let completed = state.framebuffer.presentation_stats.completed();
                // Tomb Raider can finish GXEndDraw without changing the image.
                // Consume that boundary so it cannot promote a later GDI draw
                // to an explicit present. Keep throttled image changes pending.
                if !guest_changed && overlay == self.last_overlay {
                    self.last_completed = completed;
                } else {
                    let explicit = completed != self.last_completed;
                    let interval = self
                        .frame_interval
                        .or_else(|| (!explicit).then_some(IMPLICIT_FRAME_INTERVAL));
                    let now = Instant::now();
                    // Keep the presentation phase instead of restarting the
                    // interval after each GPU readback/scheduler delay. The
                    // latter accumulates jitter and periodically skips frames.
                    if let Some(phase) = presentation_phase(self.last_emit_at, now, interval) {
                        let shared = if state.framebuffer.has_system_video() {
                            None
                        } else if !state.requires_cpu_presentation_overlay() {
                            pocket_core::winceapi::gles::take_shared_window_frame(
                                &state.framebuffer,
                            )
                        } else {
                            // These overlays bypass shared-frame acquisition, so
                            // the GLES handoff diagnostics cannot explain them.
                            static SEEN: std::sync::atomic::AtomicU8 =
                                std::sync::atomic::AtomicU8::new(0);
                            let (reason, bit) = if state.shell_keyboard.visible {
                                ("shell_keyboard_visible", 1)
                            } else if state.presentation_menu_handle().is_some() {
                                ("shell_menu_visible", 2)
                            } else {
                                ("window_overlay_visible", 4)
                            };
                            if SEEN.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                                log::info!("SHARED_HANDOFF=CPU reason={reason} (first occurrence this process)");
                            }
                            None
                        };
                        let mut snapshot = if let Some(shared) = shared {
                            match FrameSnapshot::from_shared(&state.framebuffer, shared) {
                                Ok(frame) => frame,
                                Err(error) => {
                                    log::error!("GPU snapshot failed: {error}");
                                    self.runtime_error =
                                        Some(format!("GPU snapshot failed: {error}"));
                                    state.should_stop = true;
                                    return FrameAction::Stop;
                                }
                            }
                        } else {
                            let black = match state.framebuffer.cpu() {
                                Ok(frame) => frame.is_all_black(),
                                Err(error) => {
                                    log::error!("framebuffer read failed: {error}");
                                    self.runtime_error =
                                        Some(format!("framebuffer read failed: {error}"));
                                    state.should_stop = true;
                                    return FrameAction::Stop;
                                }
                            };
                            if black
                                && self.saw_non_black
                                && !state.framebuffer.has_system_video()
                                && !state.requires_cpu_presentation_overlay()
                            {
                                return if stop_requested {
                                    state.should_stop = true;
                                    FrameAction::Stop
                                } else {
                                    FrameAction::Continue
                                };
                            }
                            if !state.gx_explicit_present && guest_changed {
                                state.framebuffer.observe_ips();
                            }
                            let presentation = match state.presentation_framebuffer() {
                                Ok(frame) => frame,
                                Err(error) => {
                                    log::error!("presentation read failed: {error}");
                                    self.runtime_error =
                                        Some(format!("presentation read failed: {error}"));
                                    state.should_stop = true;
                                    return FrameAction::Stop;
                                }
                            };
                            FrameSnapshot::fill_from_framebuffer(&presentation, &mut self.scratch)
                        };
                        // Valid GPU frames (including black clears) are accepted without a
                        // full CPU black scan. Final CPU snapshots keep the legacy heuristic.
                        self.saw_non_black = true;
                        self.last_frame = counter;
                        self.last_overlay = overlay;
                        self.last_completed = completed;
                        self.last_emit_at = Some(phase);
                        snapshot.text_input = state.accepts_text_input();
                        if tx.send(snapshot).is_err() {
                            // GUI thread dropped the receiver — the user
                            // closed the run screen / quit the launcher.
                            self.frame_send_failed = true;
                        }
                    }
                }
            }
        }

        if stop_requested {
            state.should_stop = true;
            FrameAction::Stop
        } else if self.foreground.load(Ordering::Acquire) != self.pid {
            FrameAction::ContinueInBackground
        } else {
            FrameAction::Continue
        }
    }
}

#[cfg(test)]
mod child_card_tests {
    use super::*;

    fn with_shell_and_external_card(test: impl FnOnce(LaunchContext)) {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pockethle-runner-card-{}-{nonce}",
            std::process::id()
        ));
        let mut game: GameEntry = serde_json::from_value(serde_json::json!({
            "platform": "gizmondo_shell",
            "id": "shell",
            "display_name": "Shell with external card",
            "executable": "extracted/Flash Disk2/GTShell.exe",
            "source_cab": "shell.zip"
        }))
        .unwrap();
        let extracted = game.extracted_dir(&root).join("Flash Disk2");
        let card = root.join("sd-card");
        std::fs::create_dir_all(&extracted).unwrap();
        std::fs::create_dir_all(&card).unwrap();
        std::fs::write(extracted.join("GTShell.exe"), b"shell").unwrap();
        std::fs::write(extracted.join("worker.exe"), b"worker").unwrap();
        std::fs::write(card.join("autorun.exe"), b"card game").unwrap();
        game.settings.storage_card_dir = Some(card.clone());
        test(LaunchContext {
            #[cfg(feature = "unicorn")]
            config: Default::default(),
            runner: Runner::new(Default::default()),
            library_root: root.clone(),
            game,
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
    fn shell_launches_card_executable_outside_its_installation() {
        with_shell_and_external_card(|context| {
            let executable = context.card_root.join("autorun.exe");
            assert!(!executable.starts_with(context.game.extracted_dir(&context.library_root)));
            for concurrent in [false, true] {
                let mut child = context.game.clone();
                child.executable = context
                    .child_executable_reference(&request(executable.clone(), concurrent))
                    .unwrap();
                assert!(child.executable.is_absolute());
                assert_eq!(
                    std::fs::read(child.executable_path(&context.library_root)).unwrap(),
                    b"card game"
                );
            }
            assert_eq!(
                context
                    .game
                    .gizmondo_guest_exe_path(&context.library_root)
                    .as_deref(),
                Some("\\Flash Disk2\\GTShell.exe")
            );
        });
    }

    #[test]
    fn foreground_launch_rejects_sibling_card_and_parent_directory_escape() {
        with_shell_and_external_card(|context| {
            let sibling = context.library_root.join("sd-card-copy");
            std::fs::create_dir(&sibling).unwrap();
            std::fs::write(sibling.join("outside.exe"), b"outside").unwrap();
            for executable in [
                sibling.join("outside.exe"),
                context.card_root.join("../sd-card-copy/outside.exe"),
            ] {
                assert!(context
                    .child_executable_reference(&request(executable, false))
                    .unwrap_err()
                    .contains("outside the mounted SD Card"));
            }
        });
    }

    #[test]
    fn internal_child_keeps_installation_and_save_paths() {
        with_shell_and_external_card(|context| {
            let mut child = context.game.clone();
            child.executable = context
                .child_executable_reference(&request(
                    context
                        .game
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
                context.game.save_dir(&context.library_root)
            );
        });
    }
}

#[cfg(test)]
mod launcher_return_tests {
    use super::*;

    #[test]
    fn launcher_return_library_stop_ends_the_whole_session() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = RunHook::new(None, Some(rx));
        tx.send(InputCommand::Stop).unwrap();
        assert!(hook.drain_input(&mut std::collections::VecDeque::new()));
        assert!(hook.stopped_by_user);
    }

    #[test]
    fn launcher_return_ui_disconnect_ends_the_whole_session() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = RunHook::new(None, Some(rx));
        drop(tx);
        assert!(hook.drain_input(&mut std::collections::VecDeque::new()));
        assert!(hook.stopped_by_user);
    }
    #[cfg(feature = "arm-diagnostics")]
    #[test]
    fn desktop_runner_executes_parallel_children_and_surviving_orphan() {
        check_parallel_children_and_orphan(false);
    }

    #[cfg(feature = "arm-diagnostics")]
    #[test]
    fn desktop_child_process_publishes_exit_before_joining_its_orphan() {
        check_parallel_children_and_orphan(true);
    }

    #[cfg(feature = "arm-diagnostics")]
    fn check_parallel_children_and_orphan(deferred: bool) {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pockethle-runner-proc-{}-{nonce}",
            std::process::id()
        ));
        let card = root.join("games/probe/extracted");
        let dir = card.join("GZHD999989/ram");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, bytes) in [
            (
                "proctest.exe",
                include_bytes!(
                    "../../../tools/hardware-diag/suites/ram/dist/GZRT999999/proctest.exe"
                )
                .as_slice(),
            ),
            (
                "procworker.exe",
                include_bytes!(
                    "../../../tools/hardware-diag/suites/ram/dist/GZRT999999/procworker.exe"
                )
                .as_slice(),
            ),
            (
                "badproc.exe",
                include_bytes!(
                    "../../../tools/hardware-diag/suites/ram/dist/GZRT999999/badproc.exe"
                )
                .as_slice(),
            ),
        ] {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        std::fs::write(card.join("GZHD999989/GZHD999989"), 999999u32.to_le_bytes()).unwrap();
        let mut settings = pocket_library::GameSettings::default();
        settings.cpu_backend = CpuBackendPref::Unicorn;
        settings.max_slices = 3_000_000;
        let game = GameEntry {
            platform: None,
            id: "probe".into(),
            display_name: "Process diagnostic".into(),
            provider: None,
            executable: PathBuf::from("extracted/GZHD999989/ram/proctest.exe"),
            source_cab: "diagnostic.zip".into(),
            install_dir: None,
            install_dirs: vec![],
            save_prefix: None,
            registry: vec![],
            imported_at: 0,
            settings,
            icon: None,
            companions: vec![],
        };
        // The original top-level test does not defer exit publication. Exercise
        // the real child-process context too: that is where the deadlock occurred.
        let mut parent = if deferred {
            let mut emu = Emulator::with_unicorn_cpu().unwrap();
            emu.load_pe(dir.join("proctest.exe")).unwrap();
            Some(emu)
        } else {
            None
        };
        let context = parent.as_mut().map(|parent| {
            let state = &mut parent.process_mut().unwrap().state;
            let (handle, _) = state.object_handles.new_child().unwrap();
            state.child_handle_context(handle).unwrap()
        });
        let table = context.as_ref().map(|context| context.table.clone());
        let mut hook = RunHook::new(None, None);
        let (outcome, code) = Runner::new(Default::default())
            .run_process(&root, &game, &card, None, None, context, None, &mut hook);
        assert_eq!(code, 77, "{}", outcome.summary);
        if let Some(table) = table {
            assert_eq!(table.exit_code(table.process_id(), None), Some(77));
        }
        for (name, expected) in [
            ("PROCTEST.TXT", "PROCTEST_RESULT PASS"),
            ("ORPHANTEST.TXT", "ORPHANTEST_RESULT PASS"),
        ] {
            let path = std::fs::read_dir(root.join("flash"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(name)
                })
                .unwrap();
            let report = std::fs::read_to_string(path).unwrap();
            println!("{report}");
            assert!(
                report.contains(expected) && !report.contains("FAIL"),
                "{report}"
            );
        }
        drop(parent);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(feature = "arm-diagnostics")]
    #[test]
    fn desktop_runner_executes_vfs_diagnostic_and_cleans_probe_files() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("pockethle-runner-vfs-{nonce}"));
        let card = root.join("games/probe/extracted");
        let dir = card.join("GZHD999989/vfs");
        std::fs::create_dir_all(&dir).unwrap();
        for (n, b) in [
            (
                "AUTORUN.EXE",
                include_bytes!(
                    "../../../tools/hardware-diag/suites/vfs/dist/GZVT999998/AUTORUN.EXE"
                )
                .as_slice(),
            ),
            (
                "vfsworker.exe",
                include_bytes!(
                    "../../../tools/hardware-diag/suites/vfs/dist/GZVT999998/vfsworker.exe"
                )
                .as_slice(),
            ),
            (
                "asset.bin",
                include_bytes!("../../../tools/hardware-diag/suites/vfs/dist/GZVT999998/asset.bin")
                    .as_slice(),
            ),
        ] {
            std::fs::write(dir.join(n), b).unwrap();
        }
        std::fs::write(card.join("GZHD999989/GZHD999989"), 999998u32.to_le_bytes()).unwrap();
        let mut settings = pocket_library::GameSettings::default();
        settings.cpu_backend = CpuBackendPref::Unicorn;
        settings.max_slices = 3_000_000;
        let game = GameEntry {
            platform: None,
            id: "probe".into(),
            display_name: "VFS diagnostic".into(),
            provider: None,
            executable: PathBuf::from("extracted/GZHD999989/vfs/AUTORUN.EXE"),
            source_cab: "diagnostic.zip".into(),
            install_dir: None,
            install_dirs: vec![],
            save_prefix: None,
            registry: vec![],
            imported_at: 0,
            settings,
            icon: None,
            companions: vec![],
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let completed = Arc::new(AtomicBool::new(false));
        let finished = completed.clone();
        let input = std::thread::spawn(move || {
            while !finished.load(Ordering::Acquire) {
                let _ = tx.send(InputCommand::Input(InputEvent::KeyDown { vk: 0x0d }));
                let _ = tx.send(InputCommand::Input(InputEvent::KeyUp { vk: 0x0d }));
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let mut hook = RunHook::new(None, Some(rx));
        let (outcome, code) = Runner::new(Default::default())
            .run_process(&root, &game, &card, None, None, None, None, &mut hook);
        completed.store(true, Ordering::Release);
        input.join().unwrap();
        let entries: Vec<_> = std::fs::read_dir(root.join("flash"))
            .unwrap_or_else(|e| {
                panic!("No flash directory ({e}), exit {code}: {}", outcome.summary)
            })
            .map(|e| e.unwrap().path())
            .collect();
        let report_path = entries
            .iter()
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("VFSTEST.TXT")
            })
            .unwrap_or_else(|| panic!("Missing VFSTEST.TXT, exit {code}: {}", outcome.summary));
        let report = std::fs::read_to_string(report_path).unwrap();
        assert_eq!(code, 0, "{}\n{report}", outcome.summary);
        let mut names: Vec<_> = entries
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_ascii_lowercase()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["pockethle-vfstest-persist-v3.bin", "vfstest.txt"],
            "only the report and versioned persistence marker may remain"
        );
        assert!(
            report.contains("VFSTEST_RESULT PASS checks=0x00000082 failures=0x00000000")
                && !report.lines().any(|line| line.starts_with("FAIL ")),
            "{report}"
        );
        let marker_path = entries
            .iter()
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("PocketHLE-VFSTEST-PERSIST-v3.bin")
            })
            .unwrap();
        let marker = std::fs::read(marker_path).unwrap();
        let expected: Vec<_> = [0x56544633u32, 1, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_eq!(
            marker, expected,
            "first successful run must persist its versioned marker"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn child_stop_cancels_background_parent_and_other_children() {
        let (tx, rx) = std::sync::mpsc::channel();
        let parent = RunHook::new(None, Some(rx));
        let mut child = parent.child_hook();
        let sibling = parent.child_hook();
        tx.send(InputCommand::Stop).unwrap();
        assert!(child.drain_input(&mut std::collections::VecDeque::new()));
        assert!(parent.stop_all.load(Ordering::Acquire));
        assert!(sibling.stop_all.load(Ordering::Acquire));
        assert!(parent.user_stop.load(Ordering::Acquire));
        assert!(sibling.user_stop.load(Ordering::Acquire));
    }

    #[test]
    fn peer_failure_cancellation_is_not_a_user_stop() {
        let parent = RunHook::new(None, None);
        let mut child = parent.child_hook();
        *parent.session_error.lock().unwrap() = Some("CPU exception".into());
        parent.stop_all.store(true, Ordering::Release);
        assert!(child.drain_input(&mut std::collections::VecDeque::new()));
        assert!(!child.stopped_by_user);
        assert!(!child.user_stop.load(Ordering::Acquire));
        assert_eq!(
            child.session_error.lock().unwrap().as_deref(),
            Some("CPU exception")
        );
    }
}

#[cfg(test)]
mod presentation_clock_tests {
    use super::*;

    #[test]
    fn jitter_keeps_phase_and_pause_does_not_create_a_catchup_burst() {
        let base = Instant::now();
        let interval = Some(Duration::from_millis(16));
        let mut phase = None;
        for ms in [0, 17, 33, 49, 66, 83, 99] {
            phase = Some(
                presentation_phase(phase, base + Duration::from_millis(ms), interval).unwrap(),
            );
        }
        assert_eq!(phase.unwrap(), base + Duration::from_millis(96));
        assert!(presentation_phase(phase, base + Duration::from_millis(100), interval).is_none());
        let after_pause = base + Duration::from_millis(1001);
        phase = presentation_phase(phase, after_pause, interval);
        assert!(phase.is_some());
        assert!(presentation_phase(phase, after_pause, interval).is_none());
    }

    #[test]
    fn selected_rates_reach_the_publisher_and_unlimited_has_no_interval() {
        let base = Instant::now();
        let next = base + Duration::from_nanos(8_333_334);
        assert!(presentation_phase(Some(base), next, frame_interval(Some(60))).is_none());
        assert!(presentation_phase(Some(base), next, frame_interval(Some(120))).is_some());
        assert_eq!(frame_interval(Some(0)), None);
        assert_eq!(
            presentation_phase(Some(base), base, frame_interval(Some(0))),
            Some(base)
        );
        assert_eq!(frame_interval(None), Some(IMPLICIT_FRAME_INTERVAL));
    }
}

#[cfg(test)]
mod geofence_refresh_tests {
    use super::*;
    #[test]
    fn geofence_preserves_guest_events_and_refreshes_only_on_press_in_eiffel_mode() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = RunHook::new(None, Some(rx));
        let mut pending = std::collections::VecDeque::new();
        let down = InputEvent::KeyDown { vk: 0x73 };
        let up = InputEvent::KeyUp { vk: 0x73 };
        tx.send(InputCommand::Input(down)).unwrap();
        tx.send(InputCommand::Input(up)).unwrap();
        assert!(!hook.drain_input(&mut pending));
        assert!(!hook.refresh_colors_gps);
        let mut config = pocket_library::LauncherConfig::default();
        config.gps_fixed_enabled = true;
        config.gps_fixed_random = true;
        hook.colors_random_gps = Some(config);
        tx.send(InputCommand::Input(down)).unwrap();
        assert!(!hook.drain_input(&mut pending));
        assert!(std::mem::take(&mut hook.refresh_colors_gps));
        tx.send(InputCommand::Input(down)).unwrap();
        assert!(!hook.drain_input(&mut pending));
        assert!(!hook.refresh_colors_gps);
        tx.send(InputCommand::Input(up)).unwrap();
        assert!(!hook.drain_input(&mut pending));
        assert_eq!(
            pending.iter().copied().collect::<Vec<_>>(),
            vec![down, up, down, down, up]
        );
    }
}

#[cfg(test)]
mod internal_resolution_tests {
    use super::FrameSnapshot;
    #[test]
    #[cfg(target_endian = "little")]
    fn packed_cpu_snapshot_preserves_capture_pixels() {
        let mut fb = pocket_core::kernel::Framebuffer::new(3, 1);
        fb.pixels
            .copy_from_slice(&[0, 0xf8, 0xe0, 0x07, 0x65, 0x2c]);
        let mut scratch = Vec::new();
        let frame = FrameSnapshot::fill_from_framebuffer(&fb, &mut scratch);
        assert_eq!(frame.rgb565.as_deref(), Some(fb.pixels.as_slice()));
        assert!(frame.rgba.is_empty());
        assert_eq!(frame.cpu_only().unwrap().rgba, fb.snapshot_rgba8888());
        fb.set_backlight_level(5);
        let dimmed = FrameSnapshot::fill_from_framebuffer(&fb, &mut scratch);
        assert!(dimmed.rgb565.is_none());
        assert_eq!(dimmed.rgba, fb.snapshot_rgba8888());
    }

    #[test]
    fn physical_texture_does_not_change_logical_input_or_zoom_dimensions() {
        let mut fb = pocket_core::kernel::Framebuffer::new(2, 1);
        fb.set_render_presentation(4, 2, vec![255; 4 * 2 * 2]);
        let frame = FrameSnapshot::from_framebuffer(&fb);
        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!((frame.texture_width, frame.texture_height), (4, 2));
        assert_eq!(frame.rgba.len(), 4 * 2 * 4);
        fb.mark_dirty();
        let frame = FrameSnapshot::from_framebuffer(&fb);
        assert_eq!((frame.texture_width, frame.texture_height), (2, 1));
        assert_eq!(frame.rgba.len(), 2 * 1 * 4);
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
    #[ignore = "requires native UI sharing and an execution thread"]
    fn shutdown_materializes_the_final_gpu_frame_before_closing_ui_source() {
        use pocket_core::kernel::framebuffer::{deferred::DeferredFramebuffer, Framebuffer};
        let ui = pocket_gles::gpu::Renderer::new(8, 8).unwrap();
        let mut owner = Some(unsafe {
            pocket_core::winceapi::gles::ExternalGpuContext::capture_current().unwrap()
        });
        let source = owner.as_ref().unwrap().source();
        let runner = Runner::new(Default::default());
        runner.set_shared_context_source(Some(source.clone()));
        let policy = runner.shared_export_policy();
        policy.store(true, Ordering::Release);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (input_tx, input_rx) = std::sync::mpsc::channel();
        let (_frame_tx, frame_rx) = crate::latest_frame::channel::<FrameSnapshot>();
        let (final_tx, final_rx) = std::sync::mpsc::channel();
        let worker_source = source.clone();
        let mut worker = Some(std::thread::spawn(move || {
            pocket_gles::gpu::with_shared_context_source(Some(worker_source.clone()), || {
                let mut c = pocket_gles::context::Context::new_rgb565(320, 240);
                c.enable_gpu().unwrap();
                c.clear_color = [1., 0., 0., 1.];
                c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
                let frame = c.snapshot_shared_frame().unwrap();
                let provider = Arc::new(
                    pocket_core::winceapi::gles::deferred_frame::GlesCpuPixelSource::new(
                        frame,
                        worker_source,
                        (320, 240),
                    )
                    .unwrap(),
                );
                let mut fb = DeferredFramebuffer::new(Framebuffer::new(320, 240)).unwrap();
                fb.publish_gpu(provider).unwrap();
                assert!(!fb.cpu_resident());
                ready_tx.send(()).unwrap();
                assert!(matches!(input_rx.recv().unwrap(), InputCommand::Stop));
                assert!(!policy.load(Ordering::Acquire));
                // No readback context existed before stop. The source must
                // remain open until this final CPU consumer has completed.
                let pixels = fb.cpu().unwrap().snapshot_rgba8888();
                final_tx.send(pixels[..4].to_vec()).unwrap();
                pocket_core::winceapi::gles::deferred_frame::release_reader();
            });
        }));
        ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let mut input = Some(input_tx);
        let mut frames = Some(frame_rx);
        runner.stop_shared_worker(&mut owner, &mut input, &mut frames, &mut worker);
        assert_eq!(
            final_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            [255, 0, 0, 255]
        );
        assert!(owner.is_none() && input.is_none() && frames.is_none() && worker.is_none());
        assert!(
            pocket_gles::gpu::SharedReadback::new(&source).is_err(),
            "source not closed after join"
        );
        runner.stop_shared_worker(&mut owner, &mut input, &mut frames, &mut worker);
        drop(ui);
    }

    #[test]
    #[ignore = "requires native shared OpenGL"]
    fn actual_swap_to_hook_keeps_gpu_pixels_until_a_capture_requests_them() {
        use pocket_core::{
            cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot},
            kernel::{DispatchOutcome, Dispatcher, Thunk},
            pe::ImportBinding,
        };
        fn api(
            d: &mut pocket_core::winceapi::WinCeDispatcher,
            cpu: &mut StubCpu,
            k: &mut KernelState,
            name: &str,
            args: &[u32],
        ) -> u32 {
            for (index, reg) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                .into_iter()
                .enumerate()
            {
                cpu.write_reg(reg, args.get(index).copied().unwrap_or(0))
                    .unwrap();
            }
            let thunk = Thunk {
                thunk_va: 0x70000000,
                iat_va: 0,
                dll: "libGLES_CM.dll".into(),
                binding: ImportBinding::Name(name.into()),
                friendly_name: None,
            };
            match d.dispatch(cpu, &thunk, k).unwrap() {
                DispatchOutcome::ReturnedR0(value) => value,
                other => panic!("unexpected {name} result: {other:?}"),
            }
        }
        let ui = pocket_gles::gpu::Renderer::new(8, 8).unwrap();
        let source = ui.shared_context_source();
        let mut d = pocket_core::winceapi::WinCeDispatcher::new();
        let mut cpu = StubCpu::new();
        cpu.map_region(0x200000, 0x4000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::Sp, 0x203000).unwrap();
        let mut process = process();
        let k = &mut process.state;
        k.framebuffer.resize(320, 240);
        let enabled = Arc::new(AtomicBool::new(true));
        pocket_core::winceapi::gles::with_shared_context_source(Some(source), || {
            pocket_core::winceapi::gles::with_shared_frame_export(enabled, || {
                let display = api(&mut d, &mut cpu, k, "eglGetDisplay", &[0]);
                assert_ne!(display, 0);
                assert_eq!(
                    api(&mut d, &mut cpu, k, "eglInitialize", &[display, 0, 0]),
                    1
                );
                assert_eq!(
                    api(
                        &mut d,
                        &mut cpu,
                        k,
                        "eglGetConfigs",
                        &[display, 0x200000, 1, 0x200004]
                    ),
                    1
                );
                let config =
                    u32::from_le_bytes(cpu.read_mem(0x200000, 4).unwrap().try_into().unwrap());
                let surface = api(
                    &mut d,
                    &mut cpu,
                    k,
                    "eglCreateWindowSurface",
                    &[display, config, 1, 0],
                );
                let context = api(
                    &mut d,
                    &mut cpu,
                    k,
                    "eglCreateContext",
                    &[display, config, 0, 0],
                );
                assert_ne!(surface, 0);
                assert_ne!(context, 0);
                assert_eq!(
                    api(
                        &mut d,
                        &mut cpu,
                        k,
                        "eglMakeCurrent",
                        &[display, surface, surface, context]
                    ),
                    1
                );
                pocket_core::winceapi::gles::set_gpu_renderer(true);
                let (tx, rx) = crate::latest_frame::channel();
                let mut hook = RunHook::new(Some(tx), None);
                let mut frames = Vec::new();
                for color in [[65536, 0, 0, 65536], [0, 65536, 0, 65536]] {
                    api(&mut d, &mut cpu, k, "glClearColorx", &color);
                    api(&mut d, &mut cpu, k, "glClear", &[0x4000]);
                    // Pixel handoff test; cooperative pacing has its own native suite.
                    k.framebuffer.directdraw.last_present = None;
                    k.framebuffer.directdraw.pending.clear();
                    assert_eq!(
                        api(&mut d, &mut cpu, k, "eglSwapBuffers", &[display, surface]),
                        1
                    );
                    assert!(!k.framebuffer.cpu_resident());
                    hook.last_emit_at = None;
                    assert!(matches!(hook.on_frame(k), FrameAction::Continue));
                    assert!(
                        !k.framebuffer.cpu_resident(),
                        "display hook read GPU pixels"
                    );
                    let frame = rx.try_recv().unwrap();
                    assert!(frame.rgba.is_empty());
                    assert!(frame.shared.is_some());
                    assert!(frame.deferred.as_ref().unwrap().cached_rgba().is_none());
                    frames.push(frame);
                }
                pocket_core::winceapi::gles::set_gpu_renderer(false);
                assert_eq!(&frames[0].cpu_rgba().unwrap()[..4], &[255, 0, 0, 255]);
                assert_eq!(&frames[1].cpu_rgba().unwrap()[..4], &[0, 255, 0, 255]);
                assert!(
                    !k.framebuffer.cpu_resident(),
                    "UI capture populated kernel pixels"
                );
                pocket_core::winceapi::gles::deferred_frame::release_reader();
            });
        });
    }
    #[test]
    fn unchanged_gx_presents_do_not_publish_or_accelerate_the_next_gdi_draw() {
        let (tx, rx) = crate::latest_frame::channel();
        let mut hook = RunHook::new(Some(tx), None);
        hook.frame_interval = frame_interval(Some(0));
        let mut process = process();
        let kernel = &mut process.state;
        kernel.framebuffer.resize(3, 2);
        kernel.gx_explicit_present = true;
        for tick in 0..60 {
            let changed = tick % 12 < 5;
            if changed {
                kernel.framebuffer.fill(0x001f + tick);
            }
            kernel.framebuffer.presentation_stats.record_present();
            assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
            assert_eq!(rx.try_recv().is_ok(), changed);
        }
        kernel.framebuffer.presentation_stats.record_present();
        hook.on_frame(kernel);
        assert!(rx.try_recv().is_err());
        kernel.gx_explicit_present = false;
        hook.last_emit_at = Some(Instant::now() + Duration::from_secs(60));
        kernel.framebuffer.fill(0x001f);
        hook.on_frame(kernel);
        assert!(rx.try_recv().is_err());
        hook.last_emit_at = None;
        hook.on_frame(kernel);
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn unlimited_publishes_completed_frames_without_flooding_intermediate_gdi_updates() {
        let (tx, rx) = crate::latest_frame::channel();
        let mut hook = RunHook::new(Some(tx), None);
        hook.frame_interval = frame_interval(Some(0));
        let mut process = process();
        let kernel = &mut process.state;
        kernel.framebuffer.resize(3, 2);
        kernel.framebuffer.fill(0xf800);
        assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
        rx.try_recv().unwrap();
        // Even a stalled publisher cannot hold back an explicit Unlimited frame.
        hook.last_emit_at = Some(Instant::now() + Duration::from_secs(60));
        kernel.framebuffer.fill(0x07e0);
        assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
        assert!(
            rx.try_recv().is_err(),
            "an intermediate GDI draw is not a frame"
        );
        kernel.framebuffer.presentation_stats.record_present();
        assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
        assert_eq!(
            &rx.try_recv().unwrap().cpu_rgba().unwrap()[..4],
            &[0, 255, 0, 255]
        );
        assert_eq!(hook.last_completed, 1);
    }

    #[test]
    fn throttled_frames_never_read_gpu_and_due_read_failures_stop_without_stale_pixels() {
        let (tx, rx) = crate::latest_frame::channel();
        let mut hook = RunHook::new(Some(tx), None);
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
            &rx.try_recv().unwrap().cpu_rgba().unwrap()[..4],
            &[255, 0, 0, 255]
        );
    }
}
