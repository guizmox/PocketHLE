//! Installed shaders are private copies. Never remove an import source by path.
use crate::{
    controller_ui,
    external_shader::{read_file, validate},
};
use eframe::egui;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn valid_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    ext.eq_ignore_ascii_case("glsl")
        && (1..=64).contains(&stem.len())
        && !stem.starts_with(' ')
        && stem
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'_' | b'-'))
}

fn install(root: &Path, path: &Path) -> Result<String, String> {
    use std::io::Write;
    let bytes = read_file(path)?;
    validate(&bytes)?;
    let dir = root.join("shaders");
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid shader name")?;
    if !valid_name(name) {
        return Err("Use a simple .glsl filename (up to 64 characters)".into());
    }
    if !dir.exists() {
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    }
    if dir.is_symlink() || !dir.is_dir() {
        return Err("Invalid shader directory".into());
    }
    let destination = dir.join(name);
    let mut output = std::fs::File::create_new(&destination).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            "Shader already exists. Rename the file to keep both.".to_owned()
        } else {
            e.to_string()
        }
    })?;
    if let Err(e) = output.write_all(&bytes) {
        drop(output);
        let _ = std::fs::remove_file(destination);
        return Err(e.to_string());
    }
    Ok(format!("Imported {name} · Ctrl+F9 during play"))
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
    Ok(file)
}

#[derive(Default)]
pub struct ShaderLibrary {
    names: Vec<String>,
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
        self.error = installed(root).map(|files| self.names = files).err();
    }

    pub fn import(&mut self, root: &Path, path: &Path) -> String {
        let result = install(root, path);
        self.refresh(root);
        result.unwrap_or_else(|e| format!("Shader import failed: {e}"))
    }

    pub fn show(&mut self, ui: &mut egui::Ui, root: &Path) -> Option<Action> {
        ui.heading("Shaders");
        ui.label("Shared across games. Changes apply immediately. Load a shader during play with Ctrl+F9.");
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
                        ui.label("Remove this copy for all games?");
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
        let result = remove(root, &confirmed?);
        self.refresh(root);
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
