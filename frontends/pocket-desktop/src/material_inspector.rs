//! Desktop authoring for the same numeric, single-material format the session loader validates.
use super::write_new;
use crate::{controller_ui as pad, runner::InputCommand};
use eframe::egui;
use pocket_core::winceapi::gles::pack::{self, MaterialKey};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

#[derive(Default)]
pub(crate) struct Inspector {
    scan: Option<Receiver<MaterialKey>>,
    highlight: Option<Receiver<Result<(), String>>>,
    keys: Vec<MaterialKey>,
    selected: usize,
    effect: usize,
    name: String,
    message: String,
}

type Matrix = [[f32; 3]; 3];
const EFFECTS: &[(&str, Matrix)] = &[
    (
        "Swap red and blue",
        [[0., 0., 1.], [0., 1., 0.], [1., 0., 0.]],
    ),
    ("Warm tint", [[1.15, 0., 0.], [0., 1., 0.], [0., 0., 0.8]]),
    ("Cool tint", [[0.8, 0., 0.], [0., 1., 0.], [0., 0., 1.15]]),
    ("Darker", [[0.65, 0., 0.], [0., 0.65, 0.], [0., 0., 0.65]]),
    ("Brighter", [[1.3, 0., 0.], [0., 1.3, 0.], [0., 0., 1.3]]),
];

fn create(
    root: &Path,
    id: &str,
    name: &str,
    key: MaterialKey,
    color: Matrix,
) -> Result<String, String> {
    let file = format!("{}.phgfx", name.trim());
    if !pocket_session::graphics_pack::valid_name(&file) {
        return Err("Use 1–64 letters (A–Z), digits, spaces, _ or -.".into());
    }
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "version": 1, "game": id, "material": key, "color": color
    }))
    .map_err(|e| e.to_string())?;
    pack::parse(&bytes)?;
    let dir = root.join("shaders");
    if dir.is_symlink() {
        return Err("Invalid shader directory".into());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_new(&dir.join(&file), &bytes)?;
    Ok(file)
}

pub(super) enum Action {
    ShowGame,
    Created(String),
}

fn label(key: &MaterialKey) -> String {
    let t = key.texture;
    format!(
        "{}×{} · {:08X} · unit {} · {:?}{}{}",
        t.width,
        t.height,
        t.crc32,
        key.unit,
        key.env,
        if key.alpha_test { " · alpha" } else { "" },
        if key.blend { " · blend" } else { "" }
    )
}

impl Inspector {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        input: &Sender<InputCommand>,
        root: &Path,
        id: &str,
    ) -> Option<Action> {
        ui.separator();
        ui.heading("Material Inspector");
        ui.weak("GLES 1.x GPU · Capture a 3D scene. Shared textures can affect several objects.");
        if let Some(rx) = &self.highlight {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.highlight = None;
                    return Some(Action::ShowGame);
                }
                Ok(Err(e)) => {
                    self.message = e;
                    self.highlight = None;
                }
                Err(TryRecvError::Disconnected) => self.highlight = None,
                Err(TryRecvError::Empty) => ui.ctx().request_repaint(),
            }
        }
        if pad::button(ui, "Capture materials").clicked() {
            let (tx, rx) = mpsc::channel();
            self.keys.clear();
            self.selected = 0;
            self.message.clear();
            self.scan = Some(rx);
            let _ = input.send(InputCommand::ScanMaterials(tx));
        }
        if let Some(rx) = &self.scan {
            loop {
                match rx.try_recv() {
                    Ok(key) => self.keys.push(key),
                    Err(TryRecvError::Disconnected) => {
                        self.scan = None;
                        if self.keys.is_empty() {
                            self.message =
                                "No eligible material. Capture during GLES 1.x GPU gameplay."
                                    .into();
                        }
                        break;
                    }
                    Err(TryRecvError::Empty) => {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                        break;
                    }
                }
            }
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        let Some(key) = self.keys.get(self.selected).copied() else {
            if self.scan.is_some() {
                ui.weak("Waiting for eligible 3D draws…");
            }
            return None;
        };
        ui.label(format!("{} material signatures", self.keys.len()));
        pad::ComboBox::from_id_source("material")
            .selected_text(label(&key))
            .show_ui(ui, |ui| {
                for (i, k) in self.keys.iter().enumerate() {
                    pad::selectable_value(ui, &mut self.selected, i, label(k));
                }
            });
        let key = self.keys[self.selected];
        if pad::button(ui, "Highlight in game (4 s)").clicked() {
            let (tx, rx) = mpsc::channel();
            self.highlight = Some(rx);
            let _ = input.send(InputCommand::HighlightMaterial(key, tx));
        }
        ui.label("Color effect");
        pad::ComboBox::from_id_source("effect")
            .selected_text(EFFECTS[self.effect].0)
            .show_ui(ui, |ui| {
                for (i, (title, _)) in EFFECTS.iter().enumerate() {
                    pad::selectable_value(ui, &mut self.effect, i, *title);
                }
            });
        pad::text_edit(ui, &mut self.name, "Pack name without extension");
        if pad::button(ui, "Create graphics pack").clicked() {
            match create(root, id, &self.name, key, EFFECTS[self.effect].1) {
                Ok(file) => {
                    self.message =
                        format!("Created {file}. Save the selection and restart the game.");
                    return Some(Action::Created(file));
                }
                Err(e) => self.message = e,
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn created_pack_is_portable_and_cannot_overwrite() {
        let root = tempfile::tempdir().unwrap();
        let data: serde_json::Value =
            serde_json::from_str(include_str!("../../../examples/shaders/ChicaneBlue.phgfx"))
                .unwrap();
        let key = serde_json::from_value(data["material"].clone()).unwrap();
        assert!(create(root.path(), "test", "../escape", key, EFFECTS[0].1).is_err());
        for (i, (_, color)) in EFFECTS.iter().enumerate() {
            let name = format!("Example {i}");
            let file = create(root.path(), "test", &name, key, *color).unwrap();
            let bytes = std::fs::read(root.path().join("shaders").join(file)).unwrap();
            assert_eq!(pack::parse(&bytes).unwrap().game, "test");
            assert!(create(root.path(), "test", &name, key, *color).is_err());
        }
    }
}
