//! Installed shaders are private copies. Never remove an import source by path.
use crate::{
    controller_ui,
    external_shader::{read_file, validate},
};
use eframe::egui;
use pocket_library::shader_preset::{copy_name, Parameter, Values, MAX_PASSES};
use pocket_session::graphics_pack::{is_pack, target, valid_name};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn install(root: &Path, path: &Path) -> Result<String, String> {
    let bytes = read_file(path)?;
    let dir = root.join("shaders");
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid shader name")?;
    if !valid_name(name) {
        return Err("Use a simple .glsl, .glslp or .phgfx filename (up to 64 characters)".into());
    }
    if !dir.exists() {
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    }
    if dir.is_symlink() || !dir.is_dir() {
        return Err("Invalid shader directory".into());
    }
    let destination = dir.join(name);
    if name.to_ascii_lowercase().ends_with(".glslp") {
        let (preset, originals) = crate::external_shader::read_preset(path, &bytes)?;
        let descriptor = preset.descriptor(name)?;
        let sources = dir.join(".sources");
        if !sources.exists() {
            fs::create_dir(&sources).map_err(|e| e.to_string())?;
        }
        if sources.is_symlink() || !sources.is_dir() {
            return Err("Invalid source directory".into());
        }
        // Publish the descriptor last. Only roll back files created by this import.
        let mut created = Vec::new();
        let result = (|| {
            for (index, bytes) in originals.iter().enumerate() {
                let copy = sources.join(copy_name(name, index));
                write_new(&copy, bytes)?;
                created.push(copy);
            }
            write_new(&destination, descriptor.as_bytes())
        })();
        if let Err(e) = result {
            for file in created {
                let _ = fs::remove_file(file);
            }
            return Err(e);
        }
    } else {
        if is_pack(name) {
            target(&bytes)?;
        } else {
            validate(&bytes)?;
        }
        write_new(&destination, &bytes)?;
    }
    Ok(format!(
        "Imported {name} · Select it in Game Options → Shaders"
    ))
}

fn write_new(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut output = std::fs::File::create_new(destination).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            "Shader already exists. Rename the file to keep both.".to_owned()
        } else {
            e.to_string()
        }
    })?;
    if let Err(e) = output.write_all(bytes) {
        drop(output);
        let _ = std::fs::remove_file(destination);
        return Err(e.to_string());
    }
    Ok(())
}

fn installed(root: &Path) -> Result<Vec<String>, String> {
    let dir = root.join("shaders");
    if !dir.exists() {
        return Ok(Vec::new());
    }
    if dir.is_symlink() {
        return Err("Invalid shader directory".into());
    }
    let mut list = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if valid_name(&name) && entry.file_type().is_ok_and(|t| t.is_file()) {
            list.push(name);
        }
    }
    list.sort_by_cached_key(|name| name.to_ascii_lowercase());
    Ok(list)
}

fn remove(root: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = root.join("shaders");
    let file = dir.join(name);
    if !valid_name(name) || dir.is_symlink() || file.is_symlink() || !file.is_file() {
        return Err("Shader file unavailable".into());
    }
    fs::remove_file(&file).map_err(|e| e.to_string())?;
    let sources = dir.join(".sources");
    if name.to_ascii_lowercase().ends_with(".glslp") && !sources.is_symlink() {
        for i in 0..MAX_PASSES {
            let copy = sources.join(copy_name(name, i));
            if copy.is_file() && !copy.is_symlink() {
                if let Err(e) = fs::remove_file(copy) {
                    log::warn!("Failed to clean up preset source: {e}");
                }
            }
        }
    }
    Ok(file)
}

pub struct Tuner {
    params: Vec<Parameter>,
    pub values: Values,
    pub original: bool,
}

pub enum TuneAction {
    Save,
    Cancel,
    Update,
    None,
}

fn regions(room: egui::Rect) -> [egui::Rect; 3] {
    let mut image = room;
    let (mut left, mut right) = (room, room);
    if room.width() < 600.0 || room.height() > room.width() {
        image.max.y = room.center().y;
        left.min.y = image.bottom() + 4.0;
        right.min.y = left.top();
        left.max.x = room.center().x - 4.0;
        right.min.x = room.center().x + 4.0;
    } else {
        let side = (room.width() * 0.21).clamp(160.0, 300.0);
        left.max.x = room.left() + side;
        right.min.x = room.right() - side;
        image.min.x = left.right() + 6.0;
        image.max.x = right.left() - 6.0;
    }
    [left, image, right]
}

impl Tuner {
    pub fn show(&mut self, ui: &mut egui::Ui, name: &str) -> (egui::Rect, TuneAction) {
        let mut action = TuneAction::None;
        ui.add(egui::Label::new(format!("Tune Shader · {name}")).truncate(true));
        ui.horizontal_wrapped(|ui| {
            let gaps = 3.0 * ui.spacing().item_spacing.x;
            let width = ((ui.available_width() - gaps) / 4.0).clamp(74.0, 100.0);
            let size = egui::vec2(width, 34.0);
            ui.add_space(((ui.available_width() - gaps - 4.0 * width) / 2.0).max(0.0));
            if ui
                .add_sized(size, egui::Button::new("Save"))
                .on_hover_text("Save Game Options and return to play")
                .clicked()
            {
                action = TuneAction::Save;
            }
            if ui.add_sized(size, egui::Button::new("Defaults")).clicked() {
                self.values.clear();
                self.original = false;
                action = TuneAction::Update;
            }
            ui.add_sized(size, egui::Checkbox::new(&mut self.original, "Original"))
                .on_hover_text("Keep the filter, bypass the shader");
            if ui.add_sized(size, egui::Button::new("Cancel")).clicked() {
                action = TuneAction::Cancel;
            }
        });
        ui.separator();
        let [left, image, right] = regions(ui.available_rect_before_wrap());
        let (first, last) = self.params.split_at(self.params.len().div_ceil(2));
        for (index, (area, params)) in [(left, first), (right, last)].into_iter().enumerate() {
            ui.allocate_ui_at_rect(area, |ui| {
                ui.set_clip_rect(area.intersect(ui.clip_rect()));
                egui::ScrollArea::vertical()
                    .id_source(("tune", name, index))
                    .show(ui, |ui| {
                        ui.spacing_mut().slider_width = (ui.available_width() - 66.0).max(40.0);
                        for p in params {
                            let mut v = p.value(&self.values);
                            ui.label(&p.label);
                            if ui
                                .add(
                                    egui::Slider::new(&mut v, p.min..=p.max)
                                        .step_by(p.step as f64)
                                        .drag_value_speed(p.step as f64),
                                )
                                .changed()
                            {
                                if let Some(number) = serde_json::Number::from_f64(v as f64) {
                                    self.values.insert(p.id.clone(), number);
                                    action = TuneAction::Update;
                                }
                            }
                            ui.add_space(2.0);
                        }
                    });
            });
        }
        (image, action)
    }
}

#[derive(Default)]
pub struct ShaderLibrary {
    pub tuner: Option<Tuner>,
    names: Vec<String>,
    targets: std::collections::HashMap<String, String>,
    controls: Option<(String, Result<Vec<Parameter>, String>)>,
    confirm: Option<String>,
    error: Option<String>,
}

pub enum Action {
    Import,
    Removed(PathBuf),
}

impl ShaderLibrary {
    pub fn refresh(&mut self, root: &Path) {
        self.confirm = None;
        self.names.clear();
        self.targets.clear();
        self.controls = None;
        self.error = installed(root).map(|files| self.names = files).err();
        for name in self.names.iter().filter(|n| is_pack(n)) {
            if let Ok(game) = read_file(&root.join("shaders").join(name)).and_then(|b| target(&b)) {
                self.targets.insert(name.clone(), game);
            }
        }
    }

    pub fn import(&mut self, root: &Path, path: &Path) -> String {
        let result = install(root, path);
        self.refresh(root);
        result.unwrap_or_else(|e| format!("Shader import failed: {e}"))
    }

    pub fn choose(
        &mut self,
        ui: &mut egui::Ui,
        id: &str,
        root: &Path,
        selection: &mut String,
        values: &mut Values,
        live: bool,
    ) {
        let before = selection.clone();
        ui.heading("Shaders");
        if let Some(error) = &self.error {
            ui.label(error);
            return;
        }
        let available =
            |name: &String| !is_pack(name) || self.targets.get(name).is_some_and(|game| game == id);
        if !self.names.contains(selection) || !available(selection) {
            selection.clear();
        }
        let label = if selection.is_empty() {
            "Off"
        } else {
            selection.as_str()
        };
        controller_ui::ComboBox::from_id_source("game_display_shader")
            .selected_text(label)
            .show_ui(ui, |ui| {
                controller_ui::selectable_value(ui, selection, String::new(), "Off");
                for name in self.names.iter().filter(|n| available(n)) {
                    controller_ui::selectable_value(ui, selection, name.clone(), name.as_str());
                }
            });
        if !self.names.iter().any(available) {
            ui.weak("Import files in Emulator Options → Shaders.");
        }
        if before != *selection {
            values.clear();
            self.controls = None;
        }
        if is_pack(selection) {
            ui.weak("3D graphics pack · Restart the game to apply or remove.");
            return;
        }
        if !selection.to_ascii_lowercase().ends_with(".glslp") {
            return;
        }
        if !self
            .controls
            .as_ref()
            .is_some_and(|(key, _)| key == selection)
        {
            let path = root.join("shaders").join(&*selection);
            let result = read_file(&path)
                .and_then(|bytes| crate::external_shader::read_preset(&path, &bytes))
                .map(|(preset, _)| preset.parameters);
            self.controls = Some((selection.clone(), result));
        }
        let Some((_, result)) = &self.controls else {
            return;
        };
        let params = match result {
            Ok(p) => p,
            Err(e) => {
                ui.label(e);
                return;
            }
        };
        if params.is_empty() {
            return;
        }
        if !live {
            ui.weak("Tune this preset during gameplay.");
        } else if controller_ui::button(ui, "Tune Shader").clicked() {
            self.tuner = Some(Tuner {
                params: params.clone(),
                values: values.clone(),
                original: false,
            });
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        library: &mut pocket_library::Library,
    ) -> Option<Action> {
        ui.heading("Shaders");
        ui.label("Manage shared files here. Choose an effect in Game Options → Shaders.");
        if controller_ui::button(ui, "Import shader…").clicked() {
            self.confirm = None;
            return Some(Action::Import);
        }
        if let Some(error) = &self.error {
            ui.label(error);
        } else if self.names.is_empty() {
            ui.weak("No shaders installed.");
        }
        let mut confirmed = None;
        for name in &self.names {
            ui.push_id(name, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(name);
                    if self.confirm.as_ref() == Some(name) {
                        ui.label("Remove and disable for all games?");
                        if controller_ui::button(ui, "Cancel").clicked() {
                            self.confirm = None;
                        }
                        if controller_ui::button(ui, "Confirm removal").clicked() {
                            confirmed = Some(name.clone());
                        }
                    } else if controller_ui::button(ui, "Remove…").clicked() {
                        self.confirm = Some(name.clone());
                    }
                });
            });
        }
        let name = confirmed?;
        let result = library
            .clear_display_shader(&name)
            .map_err(|e| e.to_string())
            .and_then(|_| remove(library.root(), &name));
        self.refresh(library.root());
        match result {
            Ok(file) => Some(Action::Removed(file)),
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuning_columns_leave_the_game_visible() {
        for (w, h) in [(1280., 720.), (600., 360.), (390., 800.), (520., 320.)] {
            let room = egui::Rect::from_min_size(egui::pos2(8., 46.), egui::vec2(w, h));
            let [left, image, right] = regions(room);
            for area in [left, image, right] {
                assert!(area.is_positive() && room.contains_rect(area));
            }
            assert_eq!(left.size(), right.size());
            assert!(!image.intersects(left) && !image.intersects(right) && !left.intersects(right));
            if w < 600.0 {
                assert_eq!(image.width(), w);
            } else {
                assert_eq!(image.height(), h);
            }
        }
    }

    #[test]
    fn graphics_pack_is_private_and_filtered_by_game() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let name = "ChicaneBlue.phgfx";
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/shaders")
            .join(name);
        install(root, &path).unwrap();
        let mut ui = ShaderLibrary::default();
        ui.refresh(root);
        assert_eq!(ui.targets[name], "GZGA200016");
        assert!(install(root, &path).is_err());
        remove(root, name).unwrap();
        ui.refresh(root);
        assert!(ui.targets.is_empty() && path.is_file());
        let bad = root.join(name);
        fs::write(&bad, b"{}").unwrap();
        assert!(install(root, &bad).is_err());
        assert!(installed(root).unwrap().is_empty());
    }

    #[test]
    fn incomplete_or_conflicting_preset_leaves_no_partial_install() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let preset = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/shaders/Retro/DetailColor.glslp");
        let copies = root.join("shaders/.sources");
        fs::create_dir_all(&copies).unwrap();
        let conflict = copies.join("DetailColor.glslp.1.glsl");
        fs::write(&conflict, "keep").unwrap();
        assert!(install(root, &preset).is_err());
        assert_eq!(fs::read_to_string(&conflict).unwrap(), "keep");
        assert!(!copies.join("DetailColor.glslp.glsl").exists());
        assert!(installed(root).unwrap().is_empty());
        fs::remove_file(conflict).unwrap();
        install(root, &preset).unwrap();
        remove(root, "DetailColor.glslp").unwrap();
        assert_eq!(fs::read_dir(copies).unwrap().count(), 0);
    }

    #[test]
    fn presets_keep_independent_copies_and_never_delete_a_referenced_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/shaders/Retro");
        for name in ["Linear.glslp", "Nearest.glslp"] {
            install(root, &examples.join(name)).unwrap();
            assert!(install(root, &examples.join(name)).is_err());
        }
        let library = root.join("shaders");
        let file = library.join("Linear.glslp");
        let other = library.join("Nearest.glslp");
        let pass = library.join(".sources/Linear.glslp.glsl");
        let keep = library.join(".sources/Nearest.glslp.glsl");
        assert_eq!(
            fs::read(&pass).unwrap(),
            fs::read(examples.join("shaders/Copy.glsl")).unwrap()
        );
        fs::copy(&other, &file).unwrap();
        remove(root, "Linear.glslp").unwrap();
        assert!(!pass.exists());
        assert!(keep.is_file());
        assert_eq!(installed(root).unwrap(), ["Nearest.glslp"]);
        install(root, &examples.join("Linear.glslp")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn preset_cannot_follow_a_link_out_of_its_pack() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Demo.glslp");
        fs::write(&path, "shaders=1\nshader0=linked/Copy.glsl").unwrap();
        std::os::unix::fs::symlink(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/shaders/Retro/shaders"),
            dir.path().join("linked"),
        )
        .unwrap();
        assert!(install(dir.path(), &path).is_err());
    }

    #[test]
    fn removal_only_touches_an_installed_copy() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let src = root.join("Demo.glsl");
        let text = "// Keep attribution\nvec3 pocketEffect(vec3 c, vec2 uv, vec2 t) { return c; }";
        fs::write(&src, text).unwrap();
        install(root, &src).unwrap();
        assert_eq!(installed(root).unwrap(), ["Demo.glsl"]);
        fs::write(&src, text.replace("return c", "return 1.0-c")).unwrap();
        assert!(install(root, &src).is_err());
        assert_eq!(
            fs::read_to_string(root.join("shaders/Demo.glsl")).unwrap(),
            text
        );
        assert!(remove(root, "../Demo.glsl").is_err());
        assert!(remove(root, "other.txt").is_err());
        remove(root, "Demo.glsl").unwrap();
        assert!(src.exists());
        assert!(installed(root).unwrap().is_empty());
    }
    #[cfg(unix)]
    #[test]
    fn directory_link_cannot_redirect_removal() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("Demo.glsl");
        fs::write(&file, "keep").unwrap();
        std::os::unix::fs::symlink(root.path(), root.path().join("shaders")).unwrap();
        assert!(remove(root.path(), "Demo.glsl").is_err());
        assert!(file.is_file());
    }
}
