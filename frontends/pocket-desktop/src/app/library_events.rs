//! Apply library worker results on the UI thread. Returning ends only the current event.
use super::*;

impl PocketLauncher {
    fn end_data_operation(&mut self) {
        self.controller_ui.stop_repeat();
        self.deck_library_actions.clear();
        self.library_busy = false;
    }

    pub(super) fn receive_folders(
        &mut self,
        request: FolderRequest,
        result: Result<Vec<String>, String>,
    ) {
        self.library_busy = false;
        if self.data_game.take().as_deref() != Some(request.id.as_str()) {
            return;
        }
        self.add_data = Some(match result {
            Ok(folders) => DataPrompt::Folder(request, folders),
            Err(message) => DataPrompt::Notice {
                title: "Cannot open destination folder",
                message,
            },
        });
    }

    pub(super) fn receive_prepared_data(
        &mut self,
        result: Result<pocket_library::add_data::PreparedData, String>,
    ) {
        self.end_data_operation();
        // Returning to the library during preparation cancels the
        // staged operation, including its automatic no-conflict commit.
        if self.data_game.take().is_none() {
            self.status = "Add/Replace Data cancelled.".into();
            return;
        }
        match result {
            Ok(pending) if !pending.executables().is_empty() => {
                self.add_data = Some(DataPrompt::Executable(pending));
            }
            Ok(pending) => self.confirm_data(pending),
            Err(message) => {
                self.add_data = Some(DataPrompt::Notice {
                    title: "Add/Replace Data failed",
                    message,
                });
            }
        }
    }

    pub(super) fn finish_data_update(&mut self, result: Result<(String, Option<String>), String>) {
        self.end_data_operation();
        let (title, message) = match result {
            Ok((message, selected_game)) => {
                self.analysis_cache.clear();
                self.game_card_metadata.clear();
                self.screen_cache.clear();
                self.icon_cache.clear();
                self.reload_library();
                self.status = "Application data updated.".into();
                if selected_game
                    .as_deref()
                    .is_some_and(|id| self.queue_executable_compatibility(id))
                {
                    return;
                }
                ("Add/Replace Data complete", message)
            }
            Err(message) => ("Add/Replace Data failed", message),
        };
        self.add_data = Some(DataPrompt::Notice { title, message });
    }

    pub(super) fn finish_cab_cleanup(&mut self, result: Result<String, String>) {
        self.library_busy = false;
        let (title, message) = match result {
            Ok(message) => ("CAB cleanup complete", message),
            Err(message) => ("CAB cleanup failed", message),
        };
        self.add_data = Some(DataPrompt::Notice { title, message });
    }

    pub(super) fn finish_shell_data(&mut self, result: Result<usize, String>) {
        self.gtshell_data_importing = false;
        self.gtshell_data_notice = Some(match result {
            Ok(count) => format!("Imported or updated {count} records."),
            Err(error) => format!("Import failed: {error}"),
        });
    }

    pub(super) fn finish_shell_card(&mut self, result: Result<std::path::PathBuf, String>) {
        self.gtshell_data_importing = false;
        self.gtshell_data_notice = Some(match result {
            Ok(card) => {
                self.reload_library();
                if let Some((game, _)) = self.gtshell_startup.as_mut() {
                    game.settings.storage_card_dir = Some(card);
                }
                "SD card imported.".into()
            }
            Err(error) => format!("SD card import failed: {error}"),
        });
    }

    pub(super) fn finish_backup(&mut self, result: Result<String, String>) {
        self.library_busy = false;
        match result {
            Ok(message) => {
                self.status = message;
                self.reload_library_and_clear_cards();
                self.screen_cache.clear();
                self.selected_game = None;
            }
            Err(error) => {
                self.status = format!("Backup/restore failed: {error}");
                self.import_error_title = "Backup/restore failed";
                self.import_error = Some(error);
            }
        }
    }

    pub(super) fn finish_colors_unlock(&mut self, result: Result<String, String>) {
        self.library_busy = false;
        self.colors_startup_notice = Some((
            "Unlock Turf Wars + Tag Editor".into(),
            result.unwrap_or_else(|error| format!("Could not unlock Colors menus: {error}")),
        ));
    }

    pub(super) fn request_import_confirmation(
        &mut self,
        ctx: &egui::Context,
        pending: PreparedImport,
    ) {
        self.executable_picker.reset();
        self.pending_import = Some(pending);
        self.deck_library_actions.clear();
        self.controller_ui.stop_repeat();
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.status = "Waiting for import confirmation...".into();
    }

    fn reload_library_and_clear_cards(&mut self) {
        self.reload_library();
        self.icon_cache.clear();
        self.game_card_metadata.clear();
    }

    pub(super) fn finish_import(&mut self, games: ImportedGames) {
        let ImportedGames {
            entries,
            pocketpc_import_options,
            first_import_setups,
        } = games;
        self.first_import_setups.extend(first_import_setups);
        self.pocketpc_import_options.extend(pocketpc_import_options);
        self.library_busy = false;
        let updated = self.updating_import;
        self.updating_import = false;
        self.status = format!(
            "{} {} game(s).",
            if updated {
                "Imported or updated"
            } else {
                "Imported"
            },
            entries.len()
        );
        if entries.iter().any(GameEntry::is_gizmondo_shell) {
            self.status = "Gizmondo GTShell profile imported.".into();
        }
        self.reload_library_and_clear_cards();
        if let Some(game) = entries.first() {
            let (id, name) = (game.id.clone(), game.display_name.clone());
            self.library_query.clear();
            self.library_tab = if game.is_windows_ce() {
                crate::deck_navigation::LibraryTab::WindowsCe
            } else if is_gizmondo_game(game, self.library.root()) {
                crate::deck_navigation::LibraryTab::Gizmondo
            } else {
                crate::deck_navigation::LibraryTab::PocketPc
            };
            self.selected_game = Some(id.clone());
            if !updated && entries.len() == 1 && self.library.is_demo_card(&id) {
                self.demo_import = Some((id, name));
            } else {
                self.queue_import_names(&entries);
            }
        }
    }

    pub(super) fn fail_import(&mut self, e: String) {
        self.updating_import = false;
        self.library_busy = false;
        self.status = format!("Import failed: {e}");
        if e != "cancelled" {
            self.import_error_title = "Import failed";
            self.import_error = Some(e);
        }
        self.reload_library();
    }

    pub(super) fn finish_demo_split(&mut self, id: String, result: Result<Vec<GameEntry>, String>) {
        self.library_busy = false;
        self.reload_library_and_clear_cards();
        match result {
            Ok(entries) => {
                self.status = format!("Imported {} separate games.", entries.len());
                self.selected_game = entries.first().map(|e| e.id.clone());
                self.queue_import_names(&entries);
            }
            Err(e) => {
                self.status = format!("Could not split card: {e}");
                if let Some(entry) = self.library.get(&id) {
                    self.rename_draft = Some((id, entry.display_name.clone(), true));
                }
            }
        }
    }
}
