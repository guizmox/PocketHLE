//! The same controller-aware executable picker serves import and later switching.
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Picker {
    filter: String,
    browse: bool,
}
impl Picker {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        paths: &[PathBuf],
        recommended: Option<usize>,
        current: Option<&Path>,
    ) -> Option<usize> {
        if !self.browse {
            if let Some(index) = recommended.filter(|index| *index < paths.len()) {
                if crate::controller_ui::button(ui, "Windows CE desktop (Windows/explorer.exe)")
                    .clicked()
                {
                    return Some(index);
                }
                if crate::controller_ui::button(ui, "Choose another executable…").clicked() {
                    self.browse = true;
                }
                return None;
            }
        }
        ui.label("Filter by executable name or folder");
        crate::controller_ui::text_edit(ui, &mut self.filter, "");
        let filter = self.filter.replace('\\', "/").to_lowercase();
        let mut selected = None;
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (index, path) in paths.iter().enumerate() {
                    let label = path
                        .strip_prefix("extracted")
                        .or_else(|_| path.strip_prefix("saves/fs"))
                        .unwrap_or(path)
                        .display()
                        .to_string();
                    if !label.replace('\\', "/").to_lowercase().contains(&filter) {
                        continue;
                    }
                    let label = if current == Some(path.as_path()) {
                        format!("{label} (current)")
                    } else {
                        label
                    };
                    if crate::controller_ui::button(ui, label).clicked() {
                        selected = Some(index);
                    }
                }
            });
        selected
    }
}
