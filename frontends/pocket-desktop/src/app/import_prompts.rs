//! Import setup, compatibility and naming prompts.
use super::*;

#[derive(Clone)]
struct CompatibilityDraft {
    processor: PocketPcProfile,
    screen: ScreenPref,
    driver: GpuCompatibilityProfile,
    error: Option<String>,
}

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
        if self.screen != Screen::Library {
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
        let draft_id = egui::Id::new(("pocketpc_compatibility", &id));
        let mut draft = ctx
            .data(|data| data.get_temp::<CompatibilityDraft>(draft_id))
            .unwrap_or(CompatibilityDraft {
                processor: game.settings.pocketpc_profile,
                screen: game.settings.screen,
                driver: game.settings.gpu_compatibility_profile,
                error: None,
            });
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
                    let profile = settings_view::processor_profile(
                        ui,
                        Some(advice.display),
                        &mut draft.processor,
                    );
                    ui.label(advice.message());
                    egui::Grid::new("compatibility_display")
                        .num_columns(2)
                        .show(ui, |ui| {
                            compatibility_display(ui, advice.display, &mut draft.screen);
                            ui.end_row();
                        });
                    if advice.choose_gpu_profile && profile.allows_driver_choice() {
                        ui.label("OpenGL ES profile");
                        settings_view::gpu_driver(ui, &mut draft.driver);
                    }
                    if let Some(message) = &draft.error {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    }
                    dismiss = crate::controller_ui::button(ui, "Confirm").clicked();
                    open_settings =
                        crate::controller_ui::button(ui, "Save and open game settings").clicked();
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.data_mut(|data| data.remove::<CompatibilityDraft>(draft_id));
            self.imports.dismiss_options();
            ctx.request_repaint();
        } else if dismiss || open_settings {
            let mut settings = game.settings.clone();
            settings.pocketpc_profile = draft.processor;
            settings.screen = draft.screen;
            settings.gpu_compatibility_profile = draft.driver;
            if settings != game.settings {
                if let Err(reason) = self.library.update_settings(&id, settings.clone()) {
                    draft.error = Some(format!("Could not save compatibility settings. {reason}"));
                    ctx.data_mut(|data| data.insert_temp(draft_id, draft));
                    return true;
                }
            }
            if open_settings {
                self.selected_game = Some(id.clone());
                self.game_settings_draft = Some((id.clone(), settings, Some(advice.display)));
                self.screen = Screen::GameSettings;
            }
            ctx.data_mut(|data| data.remove::<CompatibilityDraft>(draft_id));
            self.imports.dismiss_options();
            ctx.request_repaint();
        } else {
            ctx.data_mut(|data| data.insert_temp(draft_id, draft));
        }
        self.controller_ui.show(ctx);
        true
    }

    pub(super) fn ui_demo_import(&mut self, ctx: &egui::Context) {
        let Some((id, name)) = self.imports.demo().cloned() else {
            return;
        };
        let actions = std::mem::take(&mut self.deck_library_actions);
        let mut split = false;
        let mut keep = actions.iter().any(|action| action == "North");
        egui::Window::new("Import demo card")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("Keep the original launcher or create a separate library entry for each game?");
                ui.label("Separate games each have their own directory. Shared card resources are copied.");
                crate::controller_ui::page_scope(ui, "demo_import", |ui| {
                    keep |= crate::controller_ui::button(ui, "Keep launcher").clicked();
                    split = crate::controller_ui::button(ui, "Separate games").clicked();
                });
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
        let Some((id, mut name, mut first_frame)) = self.rename_draft.take() else {
            return;
        };
        let action = rename_prompt(ctx, &id, &mut name, &mut first_frame);
        if action == RenameAction::Cancel
            || (action == RenameAction::Save
                && self
                    .library
                    .get(&id)
                    .is_some_and(|entry| entry.display_name == name.trim()))
        {
            self.advance_import_name();
            ctx.request_repaint();
            return;
        }
        if action == RenameAction::Save {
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
        self.rename_draft = Some((id, name, first_frame));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RenameAction {
    Edit,
    Save,
    Cancel,
}

fn rename_prompt(
    ctx: &egui::Context,
    game: &str,
    name: &mut String,
    initial: &mut bool,
) -> RenameAction {
    use crate::controller_ui as pad;
    use egui::text::{CCursor, CCursorRange};

    let mut action = RenameAction::Edit;
    let mut open = true;
    egui::Window::new("Application name")
        .id(egui::Id::new("rename_game"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            pad::page_scope(ui, "rename_game", |ui| {
                ui.label("Application name");
                let field = ui.make_persistent_id(("application_name", game));
                // Skip egui's disabled sizing pass. Focus before processing the first keystroke.
                if *initial && ui.is_enabled() {
                    let mut state = egui::text_edit::TextEditState::default();
                    state.cursor.set_char_range(Some(CCursorRange::two(
                        CCursor::new(0),
                        CCursor::new(name.chars().count()),
                    )));
                    state.store(ctx, field);
                    ui.memory_mut(|m| m.request_focus(field));
                    *initial = false;
                }
                let edit = pad::text_edit_with_id(ui, field, name, "");
                let valid = !name.trim().is_empty();
                let submit = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    if pad::add_enabled(ui, valid, egui::Button::new("Save")).clicked()
                        || (valid && submit)
                    {
                        action = RenameAction::Save;
                    }
                    if pad::button(ui, "Cancel").clicked() {
                        action = RenameAction::Cancel;
                    }
                });
            });
        });
    if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        RenameAction::Cancel
    } else {
        action
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;
    use crate::controller_ui::{self, Navigation};
    use egui::{Event, Key, PointerButton, RawInput};

    #[test]
    fn rename_accepts_keyboard_and_pointer_across_consecutive_games() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut time = 0.0;
        for game in ["card", "cab"] {
            time += 1.0; // Separate clicks in successive dialogs are not a double click.
            let mut initial = true;
            let mut name = "Démonstration".to_owned();
            let mut frame = |events| {
                time += 0.016;
                let mut raw = RawInput {
                    time: Some(time),
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(900., 650.),
                    )),
                    ..Default::default()
                };
                nav.prepare_input(&ctx, &mut raw, true);
                let mut action = RenameAction::Edit;
                let _ = ctx.run(raw, |ctx| {
                    controller_ui::begin_frame(ctx);
                    egui::CentralPanel::default().show(ctx, |_| {});
                    action = rename_prompt(ctx, game, &mut name, &mut initial);
                    nav.show(ctx);
                });
                (action, name.clone())
            };
            frame(vec![]);
            frame(vec![]);
            let field = ctx.memory(|m| m.focused()).unwrap();
            let pos = ctx.read_response(field).unwrap().rect.left_center() + Vec2::new(4., 0.);
            assert_eq!(frame(vec![Event::Text("Test".into())]).1, "Test");
            ctx.memory_mut(|m| m.surrender_focus(field));
            for pressed in [true, false] {
                frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
            assert_eq!(frame(vec![Event::Paste("É".into())]).1, "ÉTest");
            let save = game == "card";
            let key = if save { Key::Enter } else { Key::Escape };
            assert_eq!(
                frame(vec![Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default()
                }])
                .0,
                if save {
                    RenameAction::Save
                } else {
                    RenameAction::Cancel
                }
            );
        }
    }
}
