//! Sequential Desktop import decisions. Only an explicit update confirmation
//! can replace files belonging to an existing application.
use super::*;
use pocket_library::ImportReview;

impl PocketLauncher {
    fn cancel_import(&mut self) {
        self.imports.pending = None;
        self.library_busy = false;
        self.status = "Import cancelled.".into();
    }
    pub(super) fn ui_import_update(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.imports.pending.as_ref() else {
            return;
        };
        let actions = std::mem::take(&mut self.deck_library_actions);
        if actions.iter().any(|action| action == "East") {
            self.cancel_import();
            return;
        }

        match pending.next_review() {
            ImportReview::Cabinet => self.review_cabinet(ctx),
            ImportReview::Platform { id, name } => self.review_platform(ctx, id, name),
            ImportReview::CeProfile { id, name } => self.review_profile(ctx, id, name),
            ImportReview::Executable => self.review_executable(ctx),
            ImportReview::Update => {
                self.review_update(ctx, actions.iter().any(|action| action == "South"))
            }
            ImportReview::Ready => self.apply_import(false),
        }
    }

    fn review_cabinet(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.imports.pending.as_ref() else {
            return;
        };
        let choices = pending.cabinet_choices();
        let mut selected = None;
        let mut cancel = false;
        egui::Window::new("Choose installer cabinet")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "import_cabinet", |ui| {
                    ui.label("This installer contains several CABs. Which one should be imported?");
                    for choice in choices {
                        if crate::controller_ui::button(
                            ui,
                            format!("{} — {}", choice.name, choice.architecture),
                        )
                        .clicked()
                        {
                            selected = Some(choice.index);
                        }
                    }
                    cancel = crate::controller_ui::button(ui, "Cancel import").clicked();
                });
            });
        if cancel {
            self.cancel_import();
        } else if let Some(index) = selected {
            let Some(mut pending) = self.imports.pending.take() else {
                return;
            };
            let tx = self.events_tx.clone();
            self.status = "Preparing selected cabinet...".into();
            std::thread::spawn(move || match pending.choose_cabinet(index) {
                Ok(()) => {
                    let _ = tx.send(UiEvent::ImportPrepared(pending));
                }
                Err(error) => {
                    let _ = tx.send(UiEvent::ImportFinished(Err(error.to_string())));
                }
            });
        }
    }

    fn review_platform(&mut self, ctx: &egui::Context, id: String, name: String) {
        let mut choice = None;
        let mut cancel = false;
        egui::Window::new("Choose application platform")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "import_platform", |ui| {
                    ui.label(format!("Which platform is \"{name}\" for?"));
                    ui.horizontal(|ui| {
                        if crate::controller_ui::button(ui, "Gizmondo").clicked() {
                            choice = Some(pocket_library::GamePlatform::Gizmondo);
                        }
                        if crate::controller_ui::button(ui, "Pocket PC").clicked() {
                            choice = Some(pocket_library::GamePlatform::PocketPc);
                        }
                        if crate::controller_ui::button(ui, "Windows CE").clicked() {
                            choice = Some(pocket_library::GamePlatform::WindowsCe);
                        }
                        cancel = crate::controller_ui::button(ui, "Cancel import").clicked();
                    });
                });
            });
        if cancel {
            self.cancel_import();
        } else if let (Some(platform), Some(pending)) = (choice, self.imports.pending.as_mut()) {
            if !pending.choose_platform(&id, platform) {
                self.imports.pending = None;
                self.library_busy = false;
                self.status = "Windows CE import requires an extracted ARM filesystem containing Windows/coredll.dll.".into();
            }
        }
    }

    fn review_profile(&mut self, ctx: &egui::Context, id: String, name: String) {
        let mut selected = None;
        let mut cancel = false;
        egui::Window::new("Choose Windows CE profile")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "import_ce_profile", |ui| {
                    ui.label(format!("Select the system version for {name}."));
                    for profile in pocket_library::windows_ce::Profile::ALL {
                        if crate::controller_ui::button(ui, profile.label()).clicked() {
                            selected = Some(profile);
                        }
                    }
                    cancel = crate::controller_ui::button(ui, "Cancel import").clicked();
                });
            });
        if cancel {
            self.cancel_import();
        } else if let (Some(profile), Some(pending)) = (selected, self.imports.pending.as_mut()) {
            pending.choose_ce_profile(&id, profile);
        }
    }

    fn review_executable(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.imports.pending.as_ref() else {
            return;
        };
        if let Some(game) = pending.executable_choices().first() {
            let mut selected = None;
            let mut cancel = false;
            egui::Window::new("Choose launch executable")
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .collapsible(false)
                .show(ctx, |ui| {
                    crate::controller_ui::page_scope(ui, "import_executable", |ui| {
                        ui.label(format!("Which executable should PocketHLE-Reborn launch for {}?", game.display_name));
                        ui.label("You can change this later in the game’s ⋯ menu → Switch Launch Executable.");
                        let windows_ce = pending
                            .entries()
                            .iter()
                            .any(|entry| entry.id == game.id && entry.is_windows_ce());
                        let recommended = if windows_ce {
                            game.executables.iter().position(|path| {
                                path.to_string_lossy()
                                    .replace('\\', "/")
                                    .eq_ignore_ascii_case("extracted/Windows/explorer.exe")
                            })
                        } else {
                            None
                        };
                        selected = self.executable_picker.show(
                            ui, &game.executables, recommended, None,
                        );
                        cancel = crate::controller_ui::button(ui, "Cancel import").clicked();
                    });
                });
            if cancel {
                self.cancel_import();
            } else if let Some(index) = selected {
                let id = game.id.clone();
                if let Some(pending) = self.imports.pending.as_mut() {
                    pending.choose_executable(&id, index);
                    self.executable_picker.reset();
                }
            }
        }
    }

    fn review_update(&mut self, ctx: &egui::Context, mut update: bool) {
        let Some(pending) = self.imports.pending.as_ref() else {
            return;
        };
        let updates = pending.updates();
        let count = pending.entries().len();
        let mut cancel = false;
        egui::Window::new("Update existing applications?")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "import_update", |ui| {
                    ui.label("These applications are already installed:");
                    ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                        for game in updates {
                            ui.label(&game.display_name);
                        }
                    });
                    ui.label("Replace their files and keep saves, names and settings?");
                    if count > updates.len() {
                        ui.label(format!(
                            "Additional applications to import: {}.",
                            count - updates.len()
                        ));
                    }
                    ui.weak(crate::controller_labels::text(
                        ctx,
                        "{South}: update · {East}: cancel",
                    ));
                    ui.horizontal(|ui| {
                        cancel = crate::controller_ui::button(ui, "Cancel import").clicked();
                        update |= crate::controller_ui::button(ui, "Update applications").clicked();
                    });
                });
            });
        if cancel {
            self.cancel_import();
        } else if update {
            self.apply_import(true);
        }
    }

    fn apply_import(&mut self, allow_updates: bool) {
        let Some(pending) = self.imports.pending.take() else {
            return;
        };
        let profile = self.library.profile();
        let root = self.library.root().to_path_buf();
        let tx = self.events_tx.clone();
        if allow_updates {
            self.imports.updating = true;
            self.status = "Updating game files...".into();
        } else {
            self.status = if pending.entries().iter().any(GameEntry::is_gizmondo_shell) {
                "Importing a Gizmondo GTShell profile..."
            } else {
                "Importing..."
            }
            .into();
        }
        std::thread::spawn(move || {
            let result = Library::open_with_profile(root, profile)
                .and_then(|mut lib| ImportedGames::apply(&mut lib, pending, allow_updates))
                .map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::ImportFinished(result));
        });
    }
}
