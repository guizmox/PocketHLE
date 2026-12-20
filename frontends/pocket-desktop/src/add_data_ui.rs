//! Shared data workflow, using the launcher file picker and controller widgets.
use super::add_data_prompt::DataChoice;
use super::*;
use pocket_library::add_data::{self, PreparedData, WriteMode};

impl PocketLauncher {
    fn browse_data_folders(&mut self, mut request: FolderRequest, create: Option<String>) {
        self.data_game = Some(request.id.clone());
        self.library_busy = true;
        self.status = "Reading destination folder…".into();
        let root = self.library.root().to_path_buf();
        let profile = self.library.profile();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<Vec<String>> {
                let library = Library::open_with_profile(root, profile)?;
                if let Some(name) = create {
                    request.folder = add_data::create_folder(
                        &library,
                        &request.id,
                        request.destination,
                        &request.folder,
                        &name,
                    )?;
                }
                add_data::list_folders(&library, &request.id, request.destination, &request.folder)
            })()
            .map_err(|error| format!("{error:#}"));
            let _ = tx.send(UiEvent::DataFolders(request, result));
        });
    }

    fn prepare_data(&mut self, request: FolderRequest, extract: bool) {
        let FolderRequest {
            id,
            path,
            destination,
            folder,
        } = request;
        self.data_game = Some(id.clone());
        self.library_busy = true;
        self.status = "Checking game data…".into();
        let root = self.library.root().to_path_buf();
        let profile = self.library.profile();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<PreparedData> {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| anyhow::anyhow!("Invalid filename"))?;
                add_data::prepare_in(
                    &Library::open_with_profile(root, profile)?,
                    &id,
                    &path,
                    name,
                    extract,
                    destination,
                    &folder,
                )
            })()
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(UiEvent::DataPrepared(result));
        });
    }

    pub(super) fn apply_data(&mut self, pending: PreparedData, mode: WriteMode) {
        if self.running_game.is_some() || self.pending_run.is_some() {
            self.add_data = Some(DataPrompt::Notice {
                title: "Add/Replace Data failed",
                message: "Stop the running game before adding data.".into(),
            });
            return;
        }
        self.library_busy = true;
        self.status = "Adding application data…".into();
        let root = self.library.root().to_path_buf();
        let profile = self.library.profile();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<(String, Option<String>)> {
                let destination = pending.destination().display().to_string();
                let selected_game = pending.selected_game_id().map(str::to_owned);
                pending.apply_with_mode(&mut Library::open_with_profile(root, profile)?, mode)?;
                Ok((
                    format!("Data added successfully.\n\nFiles were placed in:\n{destination}"),
                    selected_game,
                ))
            })()
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(UiEvent::DataFinished(result));
        });
    }

    pub(super) fn confirm_data(&mut self, pending: PreparedData) {
        if pending.conflicts().is_empty() {
            self.apply_data(pending, WriteMode::NoOverwrite);
        } else {
            self.add_data = Some(DataPrompt::Overwrite(pending));
        }
    }

    pub(super) fn ui_add_data(&mut self, ctx: &egui::Context) {
        let Some(mut prompt) = self.add_data.take() else {
            return;
        };
        let Some(choice) = prompt.show(ctx) else {
            self.add_data = Some(prompt);
            return;
        };
        // Only clear input on a transition, after the current frame has consumed
        // it. Clearing every draw would discard queued controller presses.
        self.controller_ui.stop_repeat();
        match (prompt, choice) {
            (DataPrompt::NewFolder(request, _), DataChoice::Cancel) => {
                self.browse_data_folders(request, None)
            }
            (_, DataChoice::Cancel) => self.status = "Add/Replace Data closed.".into(),
            (DataPrompt::Destination { id, path, .. }, DataChoice::Destination(destination)) => {
                self.browse_data_folders(
                    FolderRequest {
                        id,
                        path,
                        destination,
                        folder: String::new(),
                    },
                    None,
                );
            }
            (DataPrompt::Folder(mut request, _), DataChoice::Folder(folder)) => {
                request.folder = folder;
                self.browse_data_folders(request, None);
            }
            (DataPrompt::Folder(request, _), DataChoice::NewFolder) => {
                self.add_data = Some(DataPrompt::NewFolder(request, String::new()));
            }
            (DataPrompt::NewFolder(request, name), DataChoice::CreateFolder) => {
                self.browse_data_folders(request, Some(name.trim().to_owned()));
            }
            (DataPrompt::Folder(request, _), DataChoice::UseFolder) => {
                if add_data::is_zip(&request.path.to_string_lossy()) {
                    self.add_data = Some(DataPrompt::Zip(request));
                } else {
                    self.prepare_data(request, false);
                }
            }
            (DataPrompt::Zip(request), DataChoice::Zip(extract)) => {
                self.prepare_data(request, extract)
            }
            (DataPrompt::Executable(mut pending), DataChoice::Executable(selected)) => {
                match pending.choose_executable(selected.as_deref()) {
                    Ok(()) => self.confirm_data(pending),
                    Err(error) => {
                        self.add_data = Some(DataPrompt::Notice {
                            title: "Add/Replace Data failed",
                            message: error.to_string(),
                        })
                    }
                }
            }
            (DataPrompt::Overwrite(pending), DataChoice::Overwrite) => {
                self.apply_data(pending, WriteMode::Merge)
            }
            (DataPrompt::Overwrite(pending), DataChoice::ReplaceFolder) => {
                self.apply_data(pending, WriteMode::ReplaceFolder)
            }
            (prompt, _) => self.add_data = Some(prompt),
        }
    }
}
