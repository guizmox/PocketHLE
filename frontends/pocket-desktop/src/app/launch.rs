//! Game-specific prompts and worker startup.
use super::*;
impl PocketLauncher {
    pub(super) fn spawn_run(&mut self, game: &GameEntry) {
        self.grid.prepare_launch();
        self.stylus.close_editor();
        if game.is_gizmondo_shell() {
            let options =
                pocket_library::gizmondo_profile::Settings::for_game(game, self.library.config());
            self.controller_ui.stop_repeat();
            self.deck_nav_repeat = None;
            self.deck_library_actions.clear();
            self.startup.start_shell(game.clone(), options);
            return;
        }
        let languages = pocket_library::colors_languages(game, self.library.root());
        if pocket_library::is_colors_game(game, self.library.root()) {
            let mut draft = self.library.config().clone();
            draft.gps_fixed_enabled = false;
            draft.colors_language = pocket_library::colors_launch_language(
                game,
                self.library.root(),
                &draft.colors_language,
            )
            .to_owned();
            self.startup.start_colors(game.clone(), languages, draft);
        } else {
            self.spawn_run_selected(game);
        }
    }

    pub(super) fn ui_gtshell_startup(&mut self, ctx: &egui::Context) {
        let running = self.running_game.is_some() || self.pending_run.is_some();
        match self.startup.ui_gtshell_startup(
            ctx,
            &mut self.controller_ui,
            &mut self.library,
            running,
        ) {
            ShellAction::ReplaceCard { id, path } => {
                let root = self.library.root().to_path_buf();
                let profile = self.library.profile();
                run_startup_job(&self.events_tx, move || {
                    let result = (|| -> anyhow::Result<std::path::PathBuf> {
                        let name = path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .ok_or_else(|| anyhow::anyhow!("Invalid SD card filename"))?;
                        let mut library = Library::open_with_profile(root, profile)?;
                        pocket_library::add_data::import_gtshell_card(
                            &mut library,
                            &id,
                            &path,
                            name,
                        )
                    })()
                    .map_err(|error| format!("{error:#}"));
                    UiEvent::GtshellCardImported(result)
                });
            }
            ShellAction::Wait => {}
            ShellAction::Import(purpose) => self.open_file_dialog(purpose, None, String::new()),
            ShellAction::Launch(game) => self.spawn_run_selected(&game),
        }
    }

    pub(super) fn ui_colors_startup(&mut self, ctx: &egui::Context) {
        let inputs = ColorsInputs {
            running: self.running_game.is_some(),
            busy: self.library_busy,
        };
        match self
            .startup
            .ui_colors_startup(ctx, inputs, &mut self.library)
        {
            ColorsAction::Wait => {}
            ColorsAction::Launch(game) => self.spawn_run_selected(&game),
            ColorsAction::SaveFailed(message) => self.status = message,
            ColorsAction::Unlock(game) => {
                self.library_busy = true;
                self.status = "Unlocking Turf Wars + Tag Editor…".into();
                let root = self.library.root().to_path_buf();
                run_startup_job(&self.events_tx, move || {
                    let result = pocket_library::colors_save::unlock_turf_wars(&game, &root)
                        .map_err(|error| error.to_string());
                    UiEvent::ColorsUnlocked(result)
                });
            }
        }
    }

    pub(super) fn spawn_run_selected(&mut self, game: &GameEntry) {
        self.spawn_run_selected_with_snapshot(game, false);
    }

    pub(super) fn spawn_run_selected_with_snapshot(
        &mut self,
        game: &GameEntry,
        restore_snapshot: bool,
    ) {
        #[cfg(feature = "unicorn")]
        {
            self.snapshot_preflight = None;
            if !restore_snapshot {
                self.runner.cancel_prepared_restore();
            }
        }
        #[cfg(windows)]
        if self.library.config().gps_enabled
            && !(self.library.config().gps_fixed_enabled
                && pocket_library::is_colors_game(game, self.library.root()))
        {
            pocket_core::kernel::gps::prepare_host_access();
        }
        if self.running_game.is_some() {
            self.pending_run = Some((game.clone(), restore_snapshot));
            self.release_all_keys();
            if let Some(tx) = self.input_tx.as_ref() {
                let command = if restore_snapshot {
                    InputCommand::StopForRestore
                } else {
                    InputCommand::Stop
                };
                let _ = tx.send(command);
            }
            self.status = format!(
                "Stopping current game before starting {}...",
                game.display_name
            );
            return;
        }
        self.restoring_snapshot = restore_snapshot;
        self.running_windows_ce = game.is_windows_ce();
        self.grid.begin(&game.id, self.running_windows_ce);
        self.presentation.begin();
        self.shader_library.bypass = false;
        self.upscale_filter = UpscaleFilter::from_id(&game.settings.upscale_filter);
        if let Some(renderer) = self.reconstruction.as_ref() {
            let mut renderer = renderer.lock().unwrap_or_else(|e| e.into_inner());
            renderer.begin_session(self.upscale_filter.gpu_filter());
            renderer.external.select(
                self.library.root(),
                &game.settings.display_shader,
                &game.settings.shader_parameters,
            );
        }
        // Start turned the way this game was saved: a portrait-rendered
        // landscape title is unplayable until it is turned, and the user
        // should not have to re-pick that on every launch.
        self.shader_library.inspector.end_capture();
        self.shader_library.draft = None;
        self.running_is_gizmondo = is_gizmondo_game(game, self.library.root());
        self.direct_keyboard = !self.running_is_gizmondo
            && game
                .settings
                .effective_direct_keyboard(self.running_windows_ce);
        // A launch owns a copy. Keep the saved game profile intact for the next toggle.
        let mut game = game.clone();
        if self.direct_keyboard {
            self.grid.stop_live();
            game.settings.apply_direct_keyboard_controls();
        }
        self.game_rotation = game
            .settings
            .presentation_rotation(self.running_is_gizmondo);
        self.gamepad_rx.set_deadzone(game.settings.dpad_deadzone);
        self.screen = Screen::Run;
        self.game_viewport_active = true;
        self.running_game = Some(RunningGame {
            id: game.id.clone(),
            display_name: game.display_name.clone(),
        });
        let config = self.library.config();
        self.running_gizmondo_presentation_policy = if self.running_is_gizmondo && !config.gizmondo_real_speed {
            config.gles_internal_resolution
        } else { 1 };
        self.running_simulated_tilt = !self.running_windows_ce
            && !self.running_is_gizmondo
            && game.settings.effective_tilt_input(self.library.config())
                != TiltInput::Accelerometer;
        self.running_accelerometer_aim = !self.running_windows_ce
            && !self.running_is_gizmondo
            && game.settings.accelerometer_arrows.enabled()
            && game.settings.accelerometer_output == pocket_library::AccelerometerOutput::Stick;
        self.gamepad_rx
            .set_accelerometer_enabled(!self.running_simulated_tilt);
        self.running_smartphone_keypad =
            !self.running_is_gizmondo && game.settings.pocketpc_phone_softkeys;
        self.running_swap_button_groups =
            !self.running_is_gizmondo && game.settings.pocketpc_swap_button_groups;
        self.running_controls_mode = if self.running_is_gizmondo || self.running_windows_ce {
            ControlsMode::Normal
        } else {
            game.settings.controls_mode()
        };
        self.stylus.begin();
        self.running_stylus_grid = game.settings.pocketpc_stylus_grid.clone();
        self.grid.mark_saved();
        let (frame_tx, frame_rx) = crate::latest_frame::channel();
        let (input_tx, input_rx) = mpsc::channel();
        let (dependency_notice_tx, dependency_notice_rx) = mpsc::channel();

        let (gps_notice_tx, gps_notice_rx) = mpsc::channel();
        self.notifications
            .listen(dependency_notice_rx, gps_notice_rx);
        self.frame_rx = Some(frame_rx);
        self.input_tx = Some(input_tx);
        self.system_media = SystemMediaView::default();
        self.media_keys_down = [false; 2];
        let system_media = self.system_media.clone();
        if !self.running_is_gizmondo {
            self.send_input(InputEvent::KeyboardRotation {
                turns: rotation_turns(self.game_rotation),
            });
        }
        self.held = HeldButtons::default();
        let library_root = self.library.root().to_path_buf();
        let tx = self.events_tx.clone();
        let mut runner = self.runner.clone();
        runner.capture_gles2 =
            !restore_snapshot && self.shader_library.inspector.take_capture(&game.id);
        let repaint = self.run_repaint_context.clone();
        self.run_thread = Some(std::thread::spawn(move || {
            let (outcome, diagnostic) = runner.run_game(
                library_root,
                game,
                Some(frame_tx),
                Some(input_rx),
                Some(gps_notice_tx),
                Some(dependency_notice_tx),
                system_media,
                restore_snapshot,
            );
            let _ = tx.send(UiEvent::RunFinished(outcome, diagnostic));
            repaint.request_repaint();
        }));
        self.status = "Starting emulator...".to_string();
    }
}

fn run_startup_job(events: &Sender<UiEvent>, job: impl FnOnce() -> UiEvent + Send + 'static) {
    let events = events.clone();
    std::thread::spawn(move || {
        let _ = events.send(job());
    });
}
