//! Game-specific prompts and worker startup.
use super::*;
impl PocketLauncher {
    pub(super) fn spawn_run(&mut self, game: &GameEntry) {
        self.grid.live = false;
        self.grid.chords = [false; 6];
        self.stylus.editor = None;
        if game.is_gizmondo_shell() {
            let options =
                pocket_library::gizmondo_profile::Settings::for_game(game, self.library.config());
            self.controller_ui.stop_repeat();
            self.deck_nav_repeat = None;
            self.deck_library_actions.clear();
            self.startup.shell = Some((game.clone(), options));
            self.startup.data_notice = None;
            self.startup.card_import = None;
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
            self.startup.colors = Some((game.clone(), languages, draft));
        } else {
            self.spawn_run_selected(game);
        }
    }

    pub(super) fn ui_gtshell_startup(&mut self, ctx: &egui::Context) {
        use pocket_library::gizmondo_profile::{
            HOST_RADIO_HINT, SHOW_IMSI_FIELD, SIM_EMULATION_LABEL,
        };

        if self.startup.card_import.is_some() {
            self.ui_gtshell_card_import(ctx);
            return;
        }
        let Some((game, options)) = self.startup.shell.as_mut() else {
            return;
        };
        let importing = self.startup.data_importing;
        let mut launch = false;
        let mut cancel = ctx.input(|input| input.key_pressed(egui::Key::Escape))
            && !self.controller_ui.back(ctx);
        egui::CentralPanel::default().show(ctx, |_| {});
        let mut import = None;
        egui::Window::new("GTShell options")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.add_enabled_ui(!importing, |ui| {
                    crate::controller_ui::page_scope(ui, "gtshell_options", |ui| {
                        ui.label(HOST_RADIO_HINT);
                        ui.separator();
                        crate::controller_ui::checkbox(
                            ui,
                            &mut options.simulated_radio,
                            SIM_EMULATION_LABEL,
                        );
                        if options.simulated_radio {
                            ui.label("Operator");
                            crate::controller_ui::text_edit(
                                ui,
                                &mut options.operator,
                                "PocketHLE-Telecom",
                            );
                            let signal = ui.add(
                                egui::Slider::new(&mut options.signal_percent, 0..=100)
                                    .step_by(1.0)
                                    .suffix("%")
                                    .text("Signal quality"),
                            );
                            crate::controller_ui::track_focus(ui, &signal);
                            if SHOW_IMSI_FIELD {
                                ui.label("IMSI");
                                crate::controller_ui::text_edit(
                                    ui,
                                    &mut options.identity.imsi,
                                    "5 to 15 digits",
                                );
                            }
                            ui.label("SIM number");
                            crate::controller_ui::text_edit(
                                ui,
                                &mut options.identity.number,
                                "Up to 14 characters",
                            );
                        }
                        ui.label("Server origin");
                        crate::controller_ui::text_edit(
                            ui,
                            &mut options.server,
                            "https://server.example",
                        );
                        crate::controller_ui::checkbox(
                            ui,
                            &mut options.server_registration,
                            "Send registration to this server",
                        );
                        let mut smartadds = options.smartadds_enabled();
                        if crate::controller_ui::checkbox(ui, &mut smartadds, "Enable SmartAdds")
                            .changed()
                        {
                            options.smartadds = Some(smartadds);
                        }
                        ui.separator();
                        ui.label(
                            "Use ActSync during emulation to sync contacts and other PIM data.",
                        );
                        if crate::controller_ui::button(ui, "Import up to 100 SMS from file…")
                            .clicked()
                        {
                            import = Some(crate::file_dialog::Purpose::GtshellSms);
                        }
                        if crate::controller_ui::button(
                            ui,
                            pocket_library::gizmondo_profile::IMPORT_SD_CARD_LABEL,
                        )
                        .clicked()
                        {
                            import = Some(crate::file_dialog::Purpose::GtshellCard);
                        }
                        if let Some(notice) = &self.startup.data_notice {
                            ui.label(notice);
                        }
                        ui.horizontal(|ui| {
                            cancel |= crate::controller_ui::button(ui, "Cancel").clicked();
                            launch = crate::controller_ui::button(ui, "Launch").clicked();
                        });
                    })
                });
            });
        if importing {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        if let Some(purpose) = import {
            self.open_file_dialog(purpose, None, String::new());
        } else if cancel {
            self.controller_ui.stop_repeat();
            self.startup.shell = None;
        } else if launch {
            match pocket_session::gizmondo_profile::save_options(
                &mut self.library,
                &game.id,
                options.clone(),
            ) {
                Ok(saved) => {
                    game.settings.gtshell = Some(saved);
                    let game = game.clone();
                    self.controller_ui.stop_repeat();
                    self.startup.shell = None;
                    self.spawn_run_selected(&game);
                }
                Err(error) => self.startup.data_notice = Some(error.to_string()),
            }
        }
    }

    pub(super) fn ui_gtshell_card_import(&mut self, ctx: &egui::Context) {
        let Some(path) = self.startup.card_import.as_ref() else {
            return;
        };
        let mut cancel = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        let mut confirm = false;
        egui::CentralPanel::default().show(ctx, |_| {});
        egui::Window::new("Replace GTShell SD card?")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "gtshell_card_import", |ui| {
                    ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                    ui.label("This replaces the current SD card. Any files and saves on that card will be removed.");
                    cancel |= crate::controller_ui::button(ui, "Cancel").clicked();
                    confirm = crate::controller_ui::button(ui, "Replace SD Card").clicked();
                });
            });
        if cancel {
            self.startup.card_import = None;
            self.controller_ui.stop_repeat();
        } else if confirm {
            let Some((game, _)) = self.startup.shell.as_ref() else {
                return;
            };
            if self.running_game.is_some() || self.pending_run.is_some() {
                self.startup.card_import = None;
                self.startup.data_notice =
                    Some("Stop the running game before importing an SD card.".into());
                return;
            }
            let id = game.id.clone();
            let Some(path) = self.startup.card_import.take() else {
                return;
            };
            self.controller_ui.stop_repeat();
            self.startup.data_importing = true;
            self.startup.data_notice = Some("Importing SD card…".into());
            let root = self.library.root().to_path_buf();
            let profile = self.library.profile();
            let tx = self.events_tx.clone();
            std::thread::spawn(move || {
                let result = (|| -> anyhow::Result<std::path::PathBuf> {
                    let name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or_else(|| anyhow::anyhow!("Invalid SD card filename"))?;
                    let mut library = Library::open_with_profile(root, profile)?;
                    pocket_library::add_data::import_gtshell_card(&mut library, &id, &path, name)
                })()
                .map_err(|error| format!("{error:#}"));
                let _ = tx.send(UiEvent::GtshellCardImported(result));
            });
        }
    }

    pub(super) fn ui_colors_startup(&mut self, ctx: &egui::Context) {
        if let Some((title, message)) = self.startup.colors_notice.clone() {
            let mut close = ctx.input(|input| {
                input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Escape)
            });
            close |= self
                .deck_library_actions
                .iter()
                .any(|control| matches!(control.as_str(), "South" | "East"));
            self.deck_library_actions.clear();
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(message);
                    close |= crate::controller_ui::button(ui, "OK").clicked();
                });
            if close {
                self.startup.colors_notice = None;
            }
            return;
        }
        let Some((game, languages, previous)) = self.startup.colors.as_ref() else {
            return;
        };
        let game = game.clone();
        let languages = languages.clone();
        let mut draft = previous.clone();
        let mut selected = None;
        let mut cancelled = false;
        let mut unlock_requested = false;
        if self.library_busy {
            self.deck_library_actions.clear();
        }
        if !self.library_busy {
            for control in std::mem::take(&mut self.deck_library_actions) {
                match control.as_str() {
                    "South" => {
                        selected = Some(draft.clone());
                        break;
                    }
                    "East" => {
                        cancelled = true;
                        break;
                    }
                    "West" if self.running_game.is_none() => {
                        unlock_requested = true;
                        break;
                    }
                    direction
                        if crate::deck_navigation::is_direction(direction)
                            && languages.len() > 1 =>
                    {
                        let index = languages
                            .iter()
                            .position(|language| language.id == draft.colors_language)
                            .unwrap_or(0);
                        if let Some(next) =
                            crate::deck_navigation::next_index(index, languages.len(), 1, direction)
                        {
                            draft.colors_language = languages[next].id.to_owned();
                        }
                    }
                    _ => {}
                }
            }
        }
        egui::Window::new("Colors startup")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                if !self.pad.devices.is_empty() {
                    ui.label(crate::controller_labels::text(ctx, "{South}: Start • {East}: Back • {West}: Unlock Turf Wars + Tag Editor • D-pad / stick: language"));
                }
                if languages.len() > 1 {
                ui.label("Language");
                for language in &languages {
                    ui.radio_value(&mut draft.colors_language, language.id.to_owned(), language.label);
                }
                } else if let Some(language) = languages.first() { ui.label(format!("Language: {}", language.label)); }
        {
            crate::controller_ui::checkbox(ui, &mut draft.gps_fixed_enabled, "Fake GPS")
                .on_hover_text("Use a simulated position instead of host location.");
            ui.add_enabled_ui(draft.gps_fixed_enabled, |ui| {
                crate::controller_ui::ComboBox::from_id_source("simulated_gps_mode")
                    .selected_text(if draft.gps_fixed_random { "Near Eiffel Tower (within 800 m)" } else { "Manual coordinates" })
                    .show_ui(ui, |ui| {
                        crate::controller_ui::selectable_value(ui, &mut draft.gps_fixed_random, true, "Near Eiffel Tower (within 800 m)");
                        crate::controller_ui::selectable_value(ui, &mut draft.gps_fixed_random, false, "Manual coordinates");
                    });
                if draft.gps_fixed_enabled && draft.gps_fixed_random {
                    ui.label("Geofence (default 4): choose a new random position while playing.");
                }
                if !draft.gps_fixed_random {
                ui.horizontal(|ui| {
                    ui.label("Latitude");
                    ui.add(egui::DragValue::new(&mut draft.gps_fixed_latitude).speed(0.0001).clamp_range(-90.0..=90.0).max_decimals(7));
                });
                ui.horizontal(|ui| {
                    ui.label("Longitude");
                    ui.add(egui::DragValue::new(&mut draft.gps_fixed_longitude).speed(0.0001).clamp_range(-180.0..=180.0).max_decimals(7));
                });
                ui.label("Decimal coordinates: north/east positive, south/west negative.");
                }
                ui.label("The game will use this simulated position instead of host location.");
            });
        }
                ui.separator();
                ui.label("Colors multiplayer server");
                crate::controller_ui::text_edit(ui, &mut draft.colors_server_url, "")
                    .on_hover_text("Host, IP or HTTP(S) origin. Leave empty to use the public Colors server.");
                ui.separator();
                if crate::controller_ui::add_enabled(ui, !self.library_busy && self.running_game.is_none(), egui::Button::new("Unlock Turf Wars + Tag Editor")).clicked() {
                    unlock_requested = true;
                }
                if self.library_busy { ui.horizontal(|ui| { ui.spinner(); ui.label("Unlocking Turf Wars + Tag Editor…"); }); }
                if crate::controller_ui::add_enabled(ui, !self.library_busy, egui::Button::new("Start")).clicked() {
                    selected = Some(draft.clone());
                }
                if crate::controller_ui::add_enabled(ui, !self.library_busy, egui::Button::new("Cancel")).clicked() {
                    cancelled = true;
                }
            });
        if let Some((_, _, value)) = self.startup.colors.as_mut() {
            *value = draft;
        }
        if unlock_requested && !self.library_busy && self.running_game.is_none() {
            self.library_busy = true;
            self.status = "Unlocking Turf Wars + Tag Editor…".into();
            let root = self.library.root().to_path_buf();
            let tx = self.events_tx.clone();
            std::thread::spawn(move || {
                let result = pocket_library::colors_save::unlock_turf_wars(&game, &root)
                    .map_err(|error| error.to_string());
                let _ = tx.send(UiEvent::ColorsUnlocked(result));
            });
            return;
        }
        if let Some(draft) = selected {
            let input = draft.colors_server_url.trim().trim_end_matches('/');
            let server = if input.is_empty() || input.contains("://") {
                input.to_owned()
            } else {
                format!("http://{input}")
            };
            if pocket_core::kernel::internet::State::default()
                .set_colors_endpoint(&server)
                .is_err()
            {
                self.startup.colors_notice = Some((
                    "Colors startup".into(),
                    "Enter a host or HTTP(S) origin without a path.".into(),
                ));
                return;
            }
            let previous = self.library.config().clone();
            let config = self.library.config_mut();
            config.colors_language = draft.colors_language;
            config.gps_fixed_enabled = draft.gps_fixed_enabled;
            config.gps_fixed_random = draft.gps_fixed_random;
            config.gps_fixed_latitude = draft.gps_fixed_latitude;
            config.gps_fixed_longitude = draft.gps_fixed_longitude;
            config.colors_server_url = server;
            match self.library.save_config() {
                Ok(()) => {
                    self.startup.colors = None;
                    self.spawn_run_selected(&game);
                }
                Err(error) => {
                    *self.library.config_mut() = previous;
                    self.status = format!("Could not save startup options: {error}");
                }
            }
        } else if cancelled {
            self.startup.colors = None;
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
            self.grid.live = false;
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
        self.running_gizmondo_presentation_policy = self.library.config().gles_internal_resolution;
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
        self.stylus.pointer = Default::default();
        self.stylus.tick = Instant::now();
        self.running_stylus_grid = game.settings.pocketpc_stylus_grid.clone();
        self.grid.dirty = false;
        let (frame_tx, frame_rx) = crate::latest_frame::channel();
        let (input_tx, input_rx) = mpsc::channel();
        let (dependency_notice_tx, dependency_notice_rx) = mpsc::channel();
        self.notifications.dependency_rx = Some(dependency_notice_rx);
        self.notifications.dependency = None;
        let (gps_notice_tx, gps_notice_rx) = mpsc::channel();
        self.notifications.gps_rx = Some(gps_notice_rx);
        self.notifications.gps = None;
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
        self.stylus.pointer_down_at = None;
        self.stylus.right_pointer_down_at = None;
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
