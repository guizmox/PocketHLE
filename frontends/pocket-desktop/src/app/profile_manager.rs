//! Management uses the on-disk list. The runtime catalog stays pinned until restart.
use super::*;
use crate::{controller_ui as pad, file_dialog::Purpose};
use pocket_library::gpu_profile::{self, ProfileFile};
use std::path::Path;

pub(super) struct Manager {
    files: Vec<ProfileFile>,
    notice: Result<String, String>,
    confirm: Option<usize>,
}

impl Manager {
    pub(super) fn open(root: &Path) -> Self {
        let mut manager = Self {
            files: Vec::new(),
            notice: Ok(String::new()),
            confirm: None,
        };
        manager.refresh(root);
        manager
    }

    fn refresh(&mut self, root: &Path) {
        match gpu_profile::profile_files(root) {
            Ok(files) => self.files = files,
            Err(error) => {
                self.files.clear();
                self.notice = Err(error);
            }
        }
    }

    pub(super) fn import(&mut self, root: &Path, kind: &str, path: &Path) {
        self.notice = gpu_profile::read_profile(path)
            .and_then(|data| gpu_profile::import_profile(root, kind, data.as_bytes()))
            .map(|()| "Profile imported. Restart PocketHLE to apply changes.".into());
        self.refresh(root);
    }

    pub(super) fn export(&mut self, root: &Path, index: usize, path: &Path) {
        // The modal file picker keeps the list pinned while the user chooses a path.
        let Some(file) = self.files.get(index) else {
            return;
        };
        self.notice = gpu_profile::export_profile_to(root, &file.kind, &file.id, path)
            .map(|()| format!("Exported {}", path.display()));
    }

    fn list(&mut self, ui: &mut egui::Ui) -> Option<(Purpose, String)> {
        let mut picker = None;
        for (kind, label) in [("cpu", "CPU"), ("gpu", "GPU"), ("devices", "device")] {
            ui.separator();
            if pad::button(ui, format!("Import {label}")).clicked() {
                picker = Some((Purpose::ImportProfile(kind), String::new()));
            }
            for (index, file) in self
                .files
                .iter()
                .enumerate()
                .filter(|(_, file)| file.kind == kind)
            {
                ui.horizontal_wrapped(|ui| {
                    if pad::button(ui, "Export").clicked() {
                        picker = Some((
                            Purpose::ExportProfile(index),
                            format!("{kind}-{}.toml", file.id),
                        ));
                    }
                    let action = if file.builtin { "Reset" } else { "Delete" };
                    if pad::button(ui, action).clicked() {
                        self.confirm = Some(index);
                    }
                    ui.label(&file.name);
                    if file.kind == "devices" && file.name != file.id {
                        ui.weak(&file.id);
                    }
                });
            }
        }
        pad::scroll_focus(ui);
        picker
    }

    fn confirm_removal(&mut self, library: &mut Library, ui: &mut egui::Ui, index: usize) {
        let file = &self.files[index];
        let action = if file.builtin { "Reset" } else { "Delete" };
        ui.label(format!("{action} {} ({})?", file.name, file.id));
        if file.builtin {
            ui.label("The original profile will replace any local changes.");
        }
        let (warning, games) = file.warning.split_once('\n').unwrap_or((&file.warning, ""));
        if !warning.is_empty() {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        }
        let (cancel, confirm) = ui
            .horizontal(|ui| {
                (
                    pad::button(ui, "Cancel").clicked(),
                    pad::button(ui, action).clicked(),
                )
            })
            .inner;
        if !games.is_empty() {
            ScrollArea::vertical()
                .id_source(("profile_warning", &file.id))
                .show(ui, |ui| {
                    for title in games.lines() {
                        let row = ui.add(
                            egui::Label::new(title).sense(egui::Sense::focusable_noninteractive()),
                        );
                        pad::track_focus(ui, &row);
                    }
                });
        }
        if cancel || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.confirm = None;
        } else if confirm {
            self.confirm = None;
            self.notice = library
                .delete_profile(&file.kind, &file.id)
                .map(|()| "Profile updated. Restart PocketHLE to apply changes.".into());
            self.refresh(library.root());
        }
    }
}

impl PocketLauncher {
    pub(super) fn ui_profile_manager(&mut self, ctx: &egui::Context) {
        let Some(manager) = &mut self.profile_manager else {
            return;
        };
        let mut back = false;
        let mut picker = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Hardware profiles");
            if let Some(index) = manager.confirm {
                pad::page_scope(ui, "confirm_profile_removal", |ui| {
                    manager.confirm_removal(&mut self.library, ui, index)
                });
                return;
            }
            pad::page_scope(ui, "hardware_profiles", |ui| {
                ui.label(
                    "Import CPU and GPU profiles before devices. Use a new ID and a unique device name.",
                );
                ui.label("Changes are saved immediately and take effect after restart.");
                back = pad::button(ui, "Back").clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Escape));
                ScrollArea::vertical()
                    .id_source("profile_notice")
                    .max_height(90.)
                    .show(ui, |ui| match &manager.notice {
                        Err(error) => {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                        Ok(message) if !message.is_empty() => {
                            ui.label(message);
                        }
                        _ => {}
                    });
                picker = ScrollArea::vertical()
                    .id_source("profile_files")
                    .show(ui, |ui| manager.list(ui))
                    .inner;
            });
        });
        if back {
            self.profile_manager = None;
        } else if let Some((purpose, name)) = picker {
            self.open_file_dialog(purpose, None, name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpu_profile::{read_profile, MAX_PROFILE_BYTES};

    #[test]
    fn controller_can_choose_each_profile_kind() {
        let ctx = egui::Context::default();
        let mut nav = pad::Navigation::default();
        let mut manager = Manager {
            files: Vec::new(),
            notice: Ok(String::new()),
            confirm: None,
        };
        let mut frame = |button: Option<&str>| {
            if let Some(key) = button {
                nav.press(key);
                nav.release(key);
            }
            let mut raw = egui::RawInput::default();
            nav.prepare_input(&ctx, &mut raw, true);
            let mut picker = None;
            let _ = ctx.run(raw, |ctx| {
                pad::begin_frame(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    picker = pad::page_scope(ui, "hardware_profiles", |ui| manager.list(ui));
                });
            });
            picker
        };
        assert_eq!(frame(None), None);
        for kind in ["cpu", "gpu", "devices"] {
            assert_eq!(
                frame(Some("South")),
                Some((Purpose::ImportProfile(kind), String::new()))
            );
            assert_eq!(frame(Some("DPadDown")), None);
        }
    }

    #[test]
    fn profile_import_bounds_the_read_before_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.toml");
        let bytes = "a".repeat(MAX_PROFILE_BYTES);
        std::fs::write(&file, bytes.as_bytes()).unwrap();
        assert_eq!(read_profile(&file).unwrap(), bytes);
        std::fs::write(&file, vec![b'a'; bytes.len() + 1]).unwrap();
        assert!(read_profile(&file).is_err());
        assert!(read_profile(dir.path()).is_err());
    }
}
