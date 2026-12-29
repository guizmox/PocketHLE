//! Blocking dialogs in priority order. A handled dialog consumes the whole frame.
use super::*;

impl PocketLauncher {
    pub(super) fn show_blocking_dialog(&mut self, ctx: &egui::Context) -> bool {
        if self.run_diagnostic.is_some() {
            self.ui_run_diagnostic(ctx);
            return true;
        }
        if self.file_dialog.is_some() {
            self.update_gamepad_input(ctx);
            self.ui_file_dialog(ctx);
            return true;
        }
        if self.profile_manager.is_some() {
            self.update_gamepad_input(ctx);
            self.ui_profile_manager(ctx);
            self.controller_ui.show(ctx);
            return true;
        }
        if self.add_data.is_some() {
            self.update_gamepad_input(ctx);
            self.ui_add_data(ctx);
            self.controller_ui.show(ctx);
            return true;
        }
        if self.restore_archive.is_some() {
            self.update_gamepad_input(ctx);
            egui::CentralPanel::default().show(ctx, |_| {});
            self.ui_restore_backup(ctx);
            self.controller_ui.show(ctx);
            return true;
        }
        if self.launch_executable_choices.is_some() {
            self.ui_launch_executable(ctx);
            self.controller_ui.show(ctx);
            return true;
        }
        if let Some(id) = self.game_id_popup.clone() {
            self.ui_game_id_popup(ctx, id);
            self.controller_ui.show(ctx);
            return true;
        }
        if let Some(error) = self.import_error.clone() {
            self.update_gamepad_input(ctx);
            self.ui_import_error(ctx, error);
            self.controller_ui.show(ctx);
            return true;
        }
        false
    }

    pub(super) fn show_startup_or_import(&mut self, ctx: &egui::Context) -> bool {
        if self.startup.shell_open() {
            self.ui_gtshell_startup(ctx);
            self.controller_ui.show(ctx);
            return true;
        }
        if self.startup.colors_open() {
            egui::CentralPanel::default().show(ctx, |_| {});
            self.ui_colors_startup(ctx);
            self.controller_ui.show(ctx);
            return true;
        }
        if self.library_busy || self.imports.demo().is_some() {
            self.ui_import_progress(ctx);
            return true;
        }
        if self.remove_game.is_some() {
            self.ui_remove_game(ctx);
            return true;
        }
        // The name editor owns input until the whole batch has been handled.
        self.advance_import_name();
        if self.rename_draft.is_some() {
            self.ui_status_bar(ctx);
            egui::CentralPanel::default().show(ctx, |_| {});
            self.ui_rename_game(ctx);
            self.controller_ui.show(ctx);
            if self.rename_draft.is_none() {
                self.game_menu_parent = None;
            }
            return true;
        }
        if self.ui_first_import_setup(ctx) {
            return true;
        }
        if self.ui_pocketpc_import_options(ctx) {
            return true;
        }
        if self.ui_release_update(ctx) {
            self.controller_ui.show(ctx);
            return true;
        }
        false
    }

    fn ui_run_diagnostic(&mut self, ctx: &egui::Context) {
        self.update_gamepad_input(ctx);
        egui::CentralPanel::default().show(ctx, |_| {});
        let mut back = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut resume = false;
        let can_resume = self.diagnostic_can_resume;
        if let Some((diagnostic, expanded)) = &mut self.run_diagnostic {
            egui::Window::new(diagnostic.title)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .max_width((ctx.screen_rect().width() - 32.0).clamp(120.0, 640.0))
                .collapsible(false)
                .show(ctx, |ui| {
                    let mut contents = |ui: &mut egui::Ui| {
                        ui.label(diagnostic.reason.lines().next().unwrap_or_default());
                        if crate::controller_ui::button(
                            ui,
                            if *expanded {
                                "Hide details"
                            } else {
                                "Show details"
                            },
                        )
                        .clicked()
                        {
                            *expanded = !*expanded;
                        }
                        if *expanded {
                            egui::ScrollArea::vertical()
                                .max_height((ctx.screen_rect().height() / 2.0).min(320.0))
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&diagnostic.details).monospace(),
                                        )
                                        .wrap(true),
                                    );
                                });
                        }
                        if crate::controller_ui::button(ui, "Copy diagnostic").clicked() {
                            ctx.output_mut(|output| {
                                output.copied_text = format!(
                                    "{}\n{}\n\n{}",
                                    diagnostic.title, diagnostic.reason, diagnostic.details
                                )
                            });
                        }
                        if can_resume {
                            resume = crate::controller_ui::button(ui, "Continue").clicked();
                        }
                        back |= crate::controller_ui::button(ui, "Return to library").clicked();
                    };
                    if ui.is_enabled() {
                        crate::controller_ui::page_scope(ui, "run_diagnostic", contents);
                    } else {
                        contents(ui);
                    }
                });
        }
        if back {
            self.return_to_library(ctx);
            self.diagnostic_can_resume = false;
        } else if resume {
            self.run_diagnostic = None;
            self.diagnostic_can_resume = false;
            ctx.request_repaint();
        }
        self.controller_ui.show(ctx);
    }

    fn ui_launch_executable(&mut self, ctx: &egui::Context) {
        self.update_gamepad_input(ctx);
        if let Some((id, choices)) = self.launch_executable_choices.take() {
            egui::CentralPanel::default().show(ctx, |_| {});
            let mut close = ctx.input(|input| input.key_pressed(egui::Key::Escape));
            let mut selected = None;
            let current = self.library.get(&id).map(|game| game.executable.as_path());
            egui::Window::new("Switch Launch Executable")
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .collapsible(false)
                .show(ctx, |ui| {
                    crate::controller_ui::page_scope(ui, "switch_launch_executable", |ui| {
                        if choices.is_empty() {
                            ui.label("No launchable executables found.");
                        }
                        selected = self
                            .executable_picker
                            .show(ui, &choices, None, current)
                            .map(|index| &choices[index]);
                        close |= crate::controller_ui::button(ui, "Cancel").clicked();
                    });
                });
            if let Some(path) = selected {
                match self.library.switch_launch_executable(&id, path) {
                    Ok(()) => {
                        self.cards.invalidate_settings(&id);
                        self.queue_executable_compatibility(&id);
                        self.status = "Launch executable updated.".into();
                    }
                    Err(error) => {
                        self.add_data = Some(DataPrompt::Notice {
                            title: "Could not switch executable",
                            message: error.to_string(),
                        });
                    }
                }
            } else if !close {
                self.launch_executable_choices = Some((id, choices));
            }
        }
    }

    fn ui_game_id_popup(&mut self, ctx: &egui::Context, id: String) {
        self.handle_gamepads(ctx);
        egui::CentralPanel::default().show(ctx, |_| {});
        let mut open = true;
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        egui::Window::new("Application ID")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .max_width((ctx.screen_rect().width() - 32.0).max(100.0))
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "game_id_popup", |ui| {
                    ui.label(egui::RichText::new(&id).monospace());
                    ui.label("Copied to clipboard.");
                    if crate::controller_ui::button(ui, "Copy again").clicked() {
                        ctx.output_mut(|o| o.copied_text = id.clone());
                    }
                    if crate::controller_ui::button(ui, "Close").clicked() {
                        close = true;
                    }
                });
            });
        if close || !open {
            self.game_id_popup = None;
        }
    }

    fn ui_import_error(&mut self, ctx: &egui::Context, error: String) {
        egui::CentralPanel::default().show(ctx, |_| {});
        let mut open = true;
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        egui::Window::new(self.import_error_title)
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(440.0)
            .max_width((ctx.screen_rect().width() - 32.0).max(100.0))
            .max_height((ctx.screen_rect().height() - 32.0).max(100.0))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.label(&error);
                });
                crate::controller_ui::page_scope(ui, "import_error", |ui| {
                    close |= crate::controller_ui::button(ui, "Close").clicked();
                });
            });
        if close || !open {
            self.import_error = None;
        }
    }

    fn ui_import_progress(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                if self.library_busy {
                    ui.spinner();
                    ui.label(&self.status);
                }
            });
        });
        self.ui_import_update(ctx);
        if !self.library_busy {
            self.ui_demo_import(ctx);
        }
        self.controller_ui.show(ctx);
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn ui_remove_game(&mut self, ctx: &egui::Context) {
        if let Some(prompt) = self.remove_game.as_mut() {
            self.deck_nav_repeat = None;
            self.controller_ui.stop_repeat();
            let actions = std::mem::take(&mut self.deck_library_actions);
            if let Some(confirm) = prompt.show(ctx, &actions) {
                let prompt = self.remove_game.take().unwrap();
                if confirm {
                    // Process a finished session before deciding whether its
                    // installation is still in use.
                    self.drain_events(ctx);
                    let error = if self.running_game.is_some() {
                        Some("Stop the running game before removing a library entry.".into())
                    } else {
                        match self.library.remove(&prompt.id) {
                            Ok(()) => {
                                self.cards.invalidate_settings(&prompt.id);
                                self.cards.invalidate_identity(&prompt.id);
                                if self.selected_game.as_deref() == Some(&prompt.id) {
                                    self.selected_game = None;
                                }
                                self.status = format!("Removed {}", prompt.name);
                                None
                            }
                            Err(error) => Some(error.to_string()),
                        }
                    };
                    if let Some(message) = error {
                        self.status = format!("Remove failed: {message}");
                        self.add_data = Some(DataPrompt::Notice {
                            title: "Could not remove application",
                            message,
                        });
                    }
                }
                ctx.request_repaint();
            }
        }
    }
}
