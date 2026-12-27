//! Controller-navigable choices for staged game data; rendering never commits files.
use eframe::egui::{self, Vec2};
use pocket_library::add_data::{Destination, PreparedData};
use std::path::PathBuf;

pub(super) enum DataPrompt {
    Destination {
        windows_ce: bool,
        gizmondo: bool,
        gizmondo_shell: bool,
        id: String,
        path: PathBuf,
    },
    Folder(FolderRequest, Vec<String>),
    NewFolder(FolderRequest, String),
    Zip(FolderRequest),
    Executable(PreparedData),
    Overwrite(PreparedData),
    Notice {
        title: &'static str,
        message: String,
    },
}

#[derive(Debug)]
pub(super) struct FolderRequest {
    pub id: String,
    pub path: PathBuf,
    pub destination: Destination,
    pub folder: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DataChoice {
    Cancel,
    Destination(Destination),
    Folder(String),
    NewFolder,
    CreateFolder,
    UseFolder,
    Zip(bool),
    Executable(Option<String>),
    Overwrite,
    ReplaceFolder,
}

impl DataPrompt {
    pub(super) fn show(&mut self, ctx: &egui::Context) -> Option<DataChoice> {
        let mut choice = None;
        let mut destination = None;
        let mut folder_choice = None;
        let mut executable_choice: Option<Option<String>> = None;
        let mut replace_folder = false;
        let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let title = match &*self {
            DataPrompt::NewFolder(..) => "New folder",
            DataPrompt::Destination { .. } => "Choose data destination",
            DataPrompt::Folder(..) => "Choose destination folder",
            DataPrompt::Zip(..) => "Add/Replace Data — ZIP archive",
            DataPrompt::Executable(_) => "Choose application executable",
            DataPrompt::Overwrite(_) => "Replace existing data?",
            DataPrompt::Notice { title, .. } => title,
        };
        egui::CentralPanel::default().show(ctx, |_| {});
        egui::Window::new(title)
            .collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(460.0)
            .max_width((ctx.screen_rect().width() - 32.0).max(100.0))
            .show(ctx, |ui| {
                let mut contents = |ui: &mut egui::Ui| {
                    match &mut *self {
                        DataPrompt::NewFolder(_, name) => {
                            let input = crate::controller_ui::text_edit(ui, name, "Folder name");
                            let create = crate::controller_ui::button(ui, "Create").clicked();
                            if !name.trim().is_empty() && (create || (input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))) {
                                folder_choice = Some(DataChoice::CreateFolder);
                            }
                        }
                        DataPrompt::Destination { windows_ce, gizmondo, gizmondo_shell, .. } => {
                            let options = if *gizmondo_shell {
                                vec![Destination::FlashDisk2, Destination::FlashDisk, Destination::Windows, Destination::SdCard]
                            } else {
                                let mut options = vec![Destination::ApplicationFolder, Destination::MyDocuments];
                                options.push(if *gizmondo { Destination::SdCard } else { Destination::DeviceRoot });
                                options
                            };
                            for option in options {
                                let label = if option == Destination::DeviceRoot && !*windows_ce {
                                    "Device Root (shared)"
                                } else {
                                    option.label()
                                };
                                if crate::controller_ui::button(ui, label).clicked() {
                                    destination = Some(option);
                                }
                            }
                        }
                        DataPrompt::Folder(request, folders) => {
                            let root = request.destination.label();
                            if request.folder.is_empty() {
                                ui.label(root);
                            } else {
                                ui.label(format!("{root}/{}", request.folder));
                            }
                            if crate::controller_ui::button(ui, "Use this folder").clicked() {
                                folder_choice = Some(DataChoice::UseFolder);
                            }
                            if !request.folder.is_empty()
                                && crate::controller_ui::button(ui, "Up one folder").clicked()
                            {
                                let parent = request.folder.rsplit_once('/').map_or("", |(parent, _)| parent);
                                folder_choice = Some(DataChoice::Folder(parent.into()));
                            }
                            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                                for name in folders.iter() {
                                    if crate::controller_ui::button(ui, name).clicked() {
                                        let path = if request.folder.is_empty() {
                                            name.clone()
                                        } else {
                                            format!("{}/{name}", request.folder)
                                        };
                                        folder_choice = Some(DataChoice::Folder(path));
                                    }
                                }
                            });
                            if crate::controller_ui::button(ui, "New folder").clicked() {
                                folder_choice = Some(DataChoice::NewFolder);
                            }
                        }
                        DataPrompt::Zip(..) => {
                            ui.label("Extract the ZIP contents into the selected folder, or copy the ZIP file unchanged?");
                            if crate::controller_ui::button(ui, "Extract contents").clicked() { choice = Some(true); }
                            if crate::controller_ui::button(ui, "Copy ZIP unchanged").clicked() { choice = Some(false); }
                        }
                        DataPrompt::Executable(pending) => {
                            ui.label("Use an added EXE instead of the current game executable?");
                            if crate::controller_ui::button(ui, "Keep current executable").clicked() { executable_choice = Some(None); }
                            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                                for path in pending.executables() {
                                    if crate::controller_ui::button(ui, path).clicked() { executable_choice = Some(Some(path.clone())); }
                                }
                            });
                        }
                        DataPrompt::Overwrite(pending) => {
                            ui.strong(format!("Destination — {}", pending.destination_label()));
                            ui.label("Merge replaces the conflicts below.");
                            if pending.can_replace_folder() {
                                ui.label("Clearing the folder removes all its writable files and subfolders before import. Read-only files remain available.");
                            }
                            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                                for path in pending.conflicts() { ui.label(path); }
                            });
                            cancel |= crate::controller_ui::button(ui, "Cancel").clicked();
                            if crate::controller_ui::button(ui, "Merge").clicked() { choice = Some(true); }
                            if pending.can_replace_folder() {
                                replace_folder = crate::controller_ui::button(ui, "Clear folder and import").clicked();
                            }
                        }
                        DataPrompt::Notice { message, .. } => {
                            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| { ui.label(message.as_str()); });
                        }
                    }
                    let label = if matches!(self, DataPrompt::Notice { .. }) { "Close" } else { "Cancel" };
                    if !matches!(self, DataPrompt::Overwrite(_)) && crate::controller_ui::button(ui, label).clicked() { cancel = true; }
                };
                // The first Window pass only measures disabled contents. Do not
                // consume initial page focus until the buttons are interactive.
                if ui.is_enabled() {
                    crate::controller_ui::page_scope(ui, title, contents);
                } else {
                    contents(ui);
                }
            });
        if cancel {
            Some(DataChoice::Cancel)
        } else if replace_folder {
            Some(DataChoice::ReplaceFolder)
        } else if let Some(destination) = destination {
            Some(DataChoice::Destination(destination))
        } else if folder_choice.is_some() {
            folder_choice
        } else if let Some(path) = executable_choice {
            Some(DataChoice::Executable(path))
        } else {
            choice.map(|choice| {
                if matches!(self, Self::Overwrite(_)) {
                    DataChoice::Overwrite
                } else {
                    DataChoice::Zip(choice)
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller_ui::{self, Navigation};

    fn frame(
        ctx: &egui::Context,
        nav: &mut Navigation,
        prompt: &mut DataPrompt,
    ) -> Option<DataChoice> {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        nav.prepare_input(ctx, &mut raw, true);
        let mut choice = None;
        let _ = ctx.run(raw, |ctx| {
            controller_ui::begin_frame(ctx);
            choice = prompt.show(ctx);
            nav.show(ctx);
        });
        choice
    }

    #[test]
    fn controller_can_choose_data_destinations() {
        for (gizmondo, down, expected) in [
            (false, 1, Destination::MyDocuments),
            (false, 2, Destination::DeviceRoot),
            (true, 2, Destination::SdCard),
        ] {
            let ctx = egui::Context::default();
            let mut nav = Navigation::default();
            let mut prompt = DataPrompt::Destination {
                windows_ce: false,
                gizmondo,
                gizmondo_shell: false,
                id: "game".into(),
                path: "data.zip".into(),
            };
            assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
            assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
            for _ in 0..down {
                nav.press("DPadDown");
                assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
            }
            nav.press("South");
            assert_eq!(
                frame(&ctx, &mut nav, &mut prompt),
                Some(DataChoice::Destination(expected))
            );
        }
    }

    #[test]
    fn controller_can_create_a_folder_at_an_empty_device_root() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut prompt = DataPrompt::Folder(
            FolderRequest {
                id: "game".into(),
                path: "level.dat".into(),
                destination: Destination::DeviceRoot,
                folder: String::new(),
            },
            Vec::new(),
        );
        for _ in 0..2 {
            assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        }
        nav.press("DPadDown");
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        nav.press("South");
        assert_eq!(
            frame(&ctx, &mut nav, &mut prompt),
            Some(DataChoice::NewFolder)
        );
    }

    #[test]
    fn controller_can_open_an_sd_card_subfolder() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut prompt = DataPrompt::Folder(
            FolderRequest {
                id: "game".into(),
                path: "data.zip".into(),
                destination: Destination::SdCard,
                folder: String::new(),
            },
            vec!["Games".into()],
        );
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        nav.press("DPadDown");
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        nav.press("South");
        assert_eq!(
            frame(&ctx, &mut nav, &mut prompt),
            Some(DataChoice::Folder("Games".into()))
        );
    }

    #[test]
    fn controller_can_choose_copy_zip_and_cancel_without_touch_input() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut prompt = DataPrompt::Zip(FolderRequest {
            id: "game".into(),
            path: "data.zip".into(),
            destination: Destination::ApplicationFolder,
            folder: String::new(),
        });
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        // egui measures a new Window with disabled contents on its first pass.
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        nav.press("DPadDown");
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        nav.press("South");
        assert_eq!(
            frame(&ctx, &mut nav, &mut prompt),
            Some(DataChoice::Zip(false))
        );
        nav.press("Escape"); // App maps the controller's back button to Escape.
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), Some(DataChoice::Cancel));
    }

    #[test]
    fn controller_can_close_destination_notice() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut prompt = DataPrompt::Notice {
            title: "Add/Replace Data complete",
            message: "Files were placed in: /games/test/extracted".into(),
        };
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        // egui measures a new Window with disabled contents on its first pass.
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), None);
        nav.press("South");
        assert_eq!(frame(&ctx, &mut nav, &mut prompt), Some(DataChoice::Cancel));
    }
}
