//! Import setup, compatibility and naming prompts.
use super::*;
impl PocketLauncher {
    pub(super) fn queue_executable_compatibility(&mut self, id: &str) -> bool {
        if let Some(advice) = self.library.get(id).and_then(|game| {
            pocket_library::gpu_profile::ImportAdvice::for_game(game, self.library.root())
        }) {
            self.imports.offer_options(id.to_owned(), advice);
            true
        } else {
            false
        }
    }

    pub(super) fn ui_pocketpc_import_options(&mut self, ctx: &egui::Context) -> bool {
        if self.screen != Screen::Library || self.rename_draft.is_some() {
            return false;
        }
        let Some((id, advice)) = self.imports.options() else {
            return false;
        };
        let Some(game) = self.library.get(id) else {
            self.imports.dismiss_options();
            ctx.request_repaint();
            return false;
        };
        self.deck_nav_repeat = None;
        let id = id.clone();
        let advice = *advice;
        let name = game.display_name.clone();
        type Draft = (
            ScreenPref,
            pocket_library::gpu_profile::GpuCompatibilityProfile,
            Option<String>,
        );
        let draft_id = egui::Id::new(("pocketpc_compatibility", &id));
        let (mut screen, mut profile, mut error) = ctx
            .data(|data| data.get_temp::<Draft>(draft_id))
            .unwrap_or((
                game.settings.screen,
                game.settings.gpu_compatibility_profile,
                None,
            ));
        let mut open_settings = false;
        let mut dismiss = false;
        egui::CentralPanel::default().show(ctx, |_| {});
        egui::Window::new("Compatibility")
            .id(draft_id.with("window"))
            .vscroll(true)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "pocketpc_launch_options", |ui| {
                    ui.set_max_width(480.0);
                    ui.strong(name);
                    ui.label(advice.message());
                    egui::Grid::new("compatibility_display")
                        .num_columns(2)
                        .show(ui, |ui| {
                            compatibility_display(ui, advice.display, &mut screen);
                            ui.end_row();
                        });
                    if advice.choose_gpu_profile {
                        ui.label("OpenGL ES profile");
                        crate::controller_ui::ComboBox::from_id_source("launch_gpu_profile")
                            .selected_text(profile.label())
                            .show_ui(ui, |ui| {
                                for choice in
                                    pocket_library::gpu_profile::GpuCompatibilityProfile::ALL
                                {
                                    crate::controller_ui::selectable_value(
                                        ui,
                                        &mut profile,
                                        choice,
                                        choice.label(),
                                    );
                                }
                            });
                    }
                    if let Some(message) = &error {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    }
                    dismiss = crate::controller_ui::button(ui, "Confirm").clicked();
                    open_settings =
                        crate::controller_ui::button(ui, "Save and open game settings").clicked();
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.data_mut(|data| data.remove::<Draft>(draft_id));
            self.imports.dismiss_options();
            ctx.request_repaint();
        } else if dismiss || open_settings {
            let mut settings = game.settings.clone();
            if settings.screen != screen || settings.gpu_compatibility_profile != profile {
                settings.screen = screen;
                settings.gpu_compatibility_profile = profile;
                if let Err(reason) = self.library.update_settings(&id, settings.clone()) {
                    error = Some(format!("Could not save compatibility settings. {reason}"));
                    ctx.data_mut(|data| data.insert_temp(draft_id, (screen, profile, error)));
                    return true;
                }
            }
            if open_settings {
                self.selected_game = Some(id.clone());
                self.game_settings_draft = Some((id.clone(), settings, Some(advice.display)));
                self.screen = Screen::GameSettings;
            }
            ctx.data_mut(|data| data.remove::<Draft>(draft_id));
            self.imports.dismiss_options();
            ctx.request_repaint();
        } else {
            ctx.data_mut(|data| data.insert_temp(draft_id, (screen, profile, error)));
        }
        self.controller_ui.show(ctx);
        true
    }

    pub(super) fn ui_demo_import(&mut self, ctx: &egui::Context) {
        let Some((id, name)) = self.imports.demo().cloned() else {
            return;
        };
        let actions = std::mem::take(&mut self.deck_library_actions);
        let mut split = actions.iter().any(|action| action == "South");
        let mut keep = actions.iter().any(|action| action == "North");
        crate::controller_ui::claim_modal_input(ctx);
        egui::Window::new("Import demo card")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("Keep the original launcher or create a separate library entry for each game?");
                ui.label("Separate games each have their own directory. Shared card resources are copied.");
                keep |= crate::controller_ui::button(
                    ui,
                    crate::controller_labels::text(ctx, "Keep launcher ({North})"),
                ).clicked();
                split |= crate::controller_ui::button(
                    ui,
                    crate::controller_labels::text(ctx, "Separate games ({South})"),
                ).clicked();
            });
        if keep {
            self.imports.dismiss_demo();
            self.rename_draft = Some((id, name, true));
        } else if split {
            self.imports.dismiss_demo();
            self.library_busy = true;
            self.status = "Separating demo card games…".into();
            let profile = self.library.profile();
            let root = self.library.root().to_path_buf();
            let tx = self.events_tx.clone();
            std::thread::spawn(move || {
                let result = Library::open_with_profile(root, profile)
                    .and_then(|mut library| library.split_demo_card(&id))
                    .map_err(|e| e.to_string());
                let _ = tx.send(UiEvent::DemoSplitFinished(id, result));
            });
        }
    }

    pub(super) fn queue_import_names(&mut self, entries: &[GameEntry]) {
        self.imports.queue_names(entries);
        self.advance_import_name();
    }

    pub(super) fn advance_import_name(&mut self) {
        if self.rename_draft.is_none() {
            self.rename_draft = self.imports.next_name();
        }
    }

    pub(super) fn ui_rename_game(&mut self, ctx: &egui::Context) {
        self.advance_import_name();
        let Some((id, mut name, first_frame)) = self.rename_draft.take() else {
            return;
        };
        let mut save = false;
        let mut cancel = false;
        let mut open = true;
        egui::Window::new("Application name")
            .id(egui::Id::new("rename_game"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "rename_game", |ui| {
                    ui.label("Application name");
                    let edit = crate::controller_ui::text_edit(ui, &mut name, "");
                    if first_frame {
                        edit.request_focus();
                    }
                    let valid = !name.trim().is_empty();
                    ui.horizontal(|ui| {
                        save =
                            crate::controller_ui::add_enabled(ui, valid, egui::Button::new("Save"))
                                .clicked();
                        cancel = crate::controller_ui::button(ui, "Cancel").clicked();
                    });
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) && valid {
                        save = true;
                    }
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        cancel = true;
                    }
                });
            });
        if cancel
            || !open
            || (save
                && self
                    .library
                    .get(&id)
                    .is_some_and(|entry| entry.display_name == name.trim()))
        {
            self.advance_import_name();
            ctx.request_repaint();
            return;
        }
        if save {
            match self.library.rename_game(&id, &name) {
                Ok(()) => {
                    self.status = format!("Renamed application to {}", name.trim());
                    self.advance_import_name();
                    ctx.request_repaint();
                    return;
                }
                Err(error) => {
                    self.status = format!("Rename failed: {error}");
                }
            }
        }
        self.rename_draft = Some((id, name, false));
    }
}
