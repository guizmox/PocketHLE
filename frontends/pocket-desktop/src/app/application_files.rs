//! Backup, restore and import file selection.
use super::*;
impl PocketLauncher {
    pub(super) fn spawn_backup_dialog(&mut self, restore: bool) {
        if self.library_busy
            || self.running_game.is_some()
            || self.pending_run.is_some()
            || self.config_draft.is_some()
            || self.game_settings_draft.is_some()
            || self.rename_draft.is_some()
            || self.imports.pending().is_some()
        {
            return;
        }
        self.library_busy = true;
        self.status = if restore {
            "Choose a PocketHLE-Reborn backup…"
        } else {
            "Saving library backup…"
        }
        .into();
        let purpose = if restore {
            crate::file_dialog::Purpose::RestoreBackup
        } else {
            crate::file_dialog::Purpose::SaveBackup
        };
        self.open_file_dialog(purpose, None, pocket_library::backup::suggested_filename());
    }

    pub(super) fn open_file_dialog(
        &mut self,
        purpose: crate::file_dialog::Purpose,
        directory: Option<std::path::PathBuf>,
        filename: String,
    ) {
        self.controller_ui.stop_repeat();
        self.deck_nav_repeat = None;
        self.deck_library_actions.clear();
        self.file_dialog = Some(crate::file_dialog::FileDialog::new(
            purpose, directory, filename,
        ));
    }

    pub(super) fn ui_file_dialog(&mut self, ctx: &egui::Context) {
        let keyboard_open = self.controller_ui.keyboard_open();
        if keyboard_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.controller_ui.back(ctx);
        }
        let outcome = self
            .file_dialog
            .as_mut()
            .and_then(|dialog| dialog.show(ctx, keyboard_open));
        self.controller_ui.show(ctx);
        let Some(outcome) = outcome else {
            return;
        };
        ctx.request_repaint();
        self.file_dialog = None;
        if keyboard_open {
            self.controller_ui.back(ctx);
        }
        self.controller_ui.stop_repeat();
        use crate::file_dialog::{Outcome, Purpose};
        match outcome {
            Outcome::Cancelled(Purpose::ImportProfile(_) | Purpose::ExportProfile(_)) => {}
            Outcome::Selected(Purpose::ImportProfile(kind), path) => {
                if let Some(manager) = &mut self.profile_manager {
                    manager.import(self.library.root(), kind, &path);
                }
            }
            Outcome::Selected(Purpose::ExportProfile(index), path) => {
                if let Some(manager) = &mut self.profile_manager {
                    manager.export(self.library.root(), index, &path);
                }
            }
            #[cfg(feature = "unicorn")]
            Outcome::Selected(purpose @ (Purpose::SyncImport | Purpose::SyncExport), path) => {
                use pocket_core::activesync::Command;
                let Some(profile) = self.sync_dialog_profile.take() else {
                    return;
                };
                if !self.snapshot_in_progress() {
                    let cmd = match purpose {
                        Purpose::SyncImport => Command::Import(path),
                        Purpose::SyncExport => Command::Export(path),
                        _ => unreachable!(),
                    };
                    self.status = self.runner.dock.update_for_profile(&profile, cmd);
                }
            }
            #[cfg(feature = "unicorn")]
            Outcome::Cancelled(
                Purpose::SyncImport
                | Purpose::SyncExport
                | Purpose::SendSource
                | Purpose::ReceiveSource
                | Purpose::SendFolder
                | Purpose::ReceiveFolder,
            ) => {
                self.sync_dialog_profile = None;
                self.sync_source = None;
            }
            #[cfg(feature = "unicorn")]
            Outcome::Selected(purpose @ (Purpose::SendSource | Purpose::ReceiveSource), path) => {
                let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned)
                else {
                    return;
                };
                if name.contains(['\\', ':']) {
                    return;
                }
                self.sync_source = Some(path);
                if purpose == Purpose::SendSource {
                    self.file_dialog = Some(crate::file_dialog::FileDialog::device(
                        Purpose::SendFolder,
                        self.runner.dock.clone(),
                        name,
                    ));
                } else {
                    self.open_file_dialog(Purpose::ReceiveFolder, None, name);
                }
            }
            #[cfg(feature = "unicorn")]
            Outcome::Selected(purpose @ (Purpose::SendFolder | Purpose::ReceiveFolder), folder) => {
                use pocket_core::activesync::Command;
                let (Some(source), Some(profile)) =
                    (self.sync_source.take(), self.sync_dialog_profile.take())
                else {
                    return;
                };
                let Some(name) = source.file_name() else {
                    return;
                };
                let dest = folder.join(name);
                let guest = |p: std::path::PathBuf| p.to_string_lossy().replace('/', r"\");
                let cmd = if purpose == Purpose::SendFolder {
                    Command::Send(source, guest(dest))
                } else {
                    Command::Receive(dest, guest(source))
                };
                if !self.snapshot_in_progress() {
                    self.status = self.runner.dock.update_for_profile(&profile, cmd);
                }
            }
            Outcome::Cancelled(
                Purpose::ExportTexture
                | Purpose::ExportCapture
                | Purpose::ImportCapture
                | Purpose::ImportTexture,
            ) => {}
            Outcome::Selected(
                purpose @ (Purpose::ExportTexture
                | Purpose::ExportCapture
                | Purpose::ImportCapture
                | Purpose::ImportTexture),
                path,
            ) => {
                self.shader_library
                    .inspector
                    .texture_file(purpose, path, self.input_tx.as_ref());
            }
            Outcome::Cancelled(Purpose::ExportShader) => self.shader_library.exporting = None,
            Outcome::Selected(Purpose::ExportShader, path) => {
                let message = self
                    .shader_library
                    .export(self.library.root(), &path)
                    .map(|_| format!("Exported {}", path.display()))
                    .unwrap_or_else(|e| format!("Export failed: {e}"));
                self.control_notice = Some((message, Instant::now() + Duration::from_secs(5)));
            }
            Outcome::Cancelled(Purpose::ImportShader) => {}
            Outcome::Cancelled(_) => {
                self.library_busy = false;
                self.data_game = None;
                self.status = "File selection cancelled.".into();
            }
            Outcome::Selected(Purpose::AddData, path) => {
                if let Some(id) = self.data_game.take() {
                    let game = self.library.get(&id);
                    self.add_data = Some(DataPrompt::Destination {
                        windows_ce: game.is_some_and(GameEntry::is_windows_ce),
                        gizmondo_shell: game.is_some_and(GameEntry::is_gizmondo_shell),
                        gizmondo: game.is_some_and(|game| {
                            pocket_library::is_gizmondo_game(game, self.library.root())
                        }),
                        id,
                        path,
                    });
                }
            }
            Outcome::Selected(Purpose::GtshellSms, path) => {
                if let Some(game) = self.startup.shell_game().cloned() {
                    self.startup.begin_import("Importing…");
                    let root = self.library.root().to_path_buf();
                    let tx = self.events_tx.clone();
                    std::thread::spawn(move || {
                        let result = pocket_session::gizmondo_profile::user_data::import_sms_file(
                            &game, &root, &path,
                        )
                        .map_err(|error| format!("{error:#}"));
                        let _ = tx.send(UiEvent::GtshellDataImported(result));
                    });
                }
            }
            Outcome::Selected(Purpose::GtshellCard, path) => {
                self.startup.review_card(path);
            }
            Outcome::Selected(Purpose::ImportShader, path) => {
                let message = self.shader_library.import(self.library.root(), &path);
                self.control_notice = Some((message, Instant::now() + Duration::from_secs(5)));
            }
            Outcome::Selected(Purpose::Import, path) => self.import_selected_file(path),
            Outcome::Selected(Purpose::RestoreBackup, path) => {
                self.restore_archive = Some(path);
                self.status = "Choose a restore mode.".into();
            }
            Outcome::Selected(Purpose::SaveBackup, path) => {
                self.status = "Saving library backup…".into();
                let root = self.library.root().to_path_buf();
                let tx = self.events_tx.clone();
                std::thread::spawn(move || {
                    let result = pocket_library::backup::save(&root, &path)
                        .map(|()| format!("Backup saved: {}", path.display()))
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(UiEvent::BackupFinished(result));
                });
            }
        }
    }

    pub(super) fn ui_restore_backup(&mut self, ctx: &egui::Context) {
        use pocket_library::backup::RestoreMode;
        let mut chosen = None;
        let mut cancel = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        egui::Window::new("Restore library backup")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "restore_backup", |ui| {
                    ui.label("Choose how to restore files already present in the library.");
                    ui.label("Replace removes existing files absent from the backup.");
                    for (label, mode) in [
                        ("Merge (no overwrite)", RestoreMode::MergeNoOverwrite),
                        ("Merge (overwrite)", RestoreMode::MergeOverwrite),
                        ("Replace", RestoreMode::Replace),
                    ] {
                        if crate::controller_ui::button(ui, label).clicked() {
                            chosen = Some(mode);
                        }
                    }
                    if crate::controller_ui::button(ui, "Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            self.restore_archive = None;
            self.library_busy = false;
            self.status = "Restore cancelled.".into();
        } else if let Some(mode) = chosen {
            let archive = self.restore_archive.take().unwrap();
            let root = self.library.root().to_path_buf();
            let tx = self.events_tx.clone();
            self.status = "Validating and restoring backup…".into();
            std::thread::spawn(move || {
                let result = crate::with_suspended_library_log(&root, || {
                    pocket_library::backup::restore(&root, &archive, mode)
                })
                .map(|()| "Library restored. Restart PocketHLE to reload hardware profiles.".into())
                .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::BackupFinished(result));
            });
        }
    }

    pub(super) fn spawn_import_dialog(&mut self) {
        if self.library_busy || self.imports.demo().is_some() || self.startup.colors_open() {
            return;
        }
        self.library_busy = true;
        let directory = self.library.config().last_import_dir.clone();
        self.open_file_dialog(
            crate::file_dialog::Purpose::Import,
            directory,
            String::new(),
        );
        self.status = "Choose an application or installer to import…".into();
    }

    pub(super) fn import_selected_file(&mut self, path: std::path::PathBuf) {
        let profile = self.library.profile();
        let library_root = self.library.root().to_path_buf();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<Option<ImportedGames>, String> {
                let mut lib = Library::open_with_profile(&library_root, profile)
                    .map_err(|e| e.to_string())?;
                let parent = path
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or(library_root.clone());
                lib.config_mut().last_import_dir = Some(parent);
                lib.save_config().map_err(|e| e.to_string())?;
                let pending = lib.prepare_import(&path).map_err(|e| e.to_string())?;
                if !matches!(pending.next_review(), pocket_library::ImportReview::Ready)
                    || pending.entries().iter().any(GameEntry::is_gizmondo_shell)
                {
                    tx.send(UiEvent::ImportPrepared(pending))
                        .map_err(|e| e.to_string())?;
                    return Ok(None);
                }
                ImportedGames::apply(&mut lib, pending, false)
                    .map(Some)
                    .map_err(|e| e.to_string())
            })();
            if let Some(result) = result.transpose() {
                let _ = tx.send(UiEvent::ImportFinished(result));
            }
        });
        self.status = "Importing...".to_string();
    }
}
