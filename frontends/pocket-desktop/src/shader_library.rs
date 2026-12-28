//! Installed shaders are private copies. Never remove an import source by path.
#[path = "material_inspector.rs"]
mod material_inspector;
use crate::{controller_ui, external_shader::read_file};
use eframe::egui;
use pocket_core::winceapi::gles::pack;
use pocket_library::shader_preset::{Parameter, Values};
use pocket_session::essentials;
use pocket_session::graphics_pack::{is_pack, target, valid_name};
use pocket_session::shader_archive::{
    read_installed, remove, validate_effect as validate, write_new,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn install(root: &Path, path: &Path) -> Result<String, String> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        let name =
            pocket_session::shader_archive::import_zip(root, path).map_err(|e| e.to_string())?;
        return Ok(if let Some(stem) = name.strip_suffix(".zip") {
            format!("Imported {stem}. Choose both matching entries for the game and restart.")
        } else if is_pack(&name) {
            format!("Imported {name}. Select for the matching game, then restart it.")
        } else {
            format!("Imported {name}. Select it as a display shader.")
        });
    }
    let bytes = read_file(path)?;
    let dir = root.join("shaders");
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid shader name")?;
    if !valid_name(name) {
        return Err("Use 1–64 ASCII letters, digits, spaces, _ or - before .glsl, .glslp or .phgfx. No leading space.".into());
    }
    if !dir.exists() {
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    }
    if dir.is_symlink() || !dir.is_dir() {
        return Err("Invalid shader directory".into());
    }
    let destination = dir.join(name);
    if is_pack(name) && crate::texture_pack::directory(&destination).exists() {
        return Err("Local texture directory exists. Choose a new pack name.".into());
    }
    if name.to_ascii_lowercase().ends_with(".glslp") {
        let (preset, originals) = crate::external_shader::read_import(path, &bytes)?;
        pocket_session::shader_archive::install_preset(root, name, &preset, &originals)?;
    } else {
        if is_pack(name) {
            crate::texture_pack::validate_standalone(&bytes)?;
        } else {
            validate(&bytes)?;
        }
        write_new(&destination, &bytes)?;
    }
    let next = if is_pack(name) {
        "Select for the matching game, then restart it."
    } else {
        "Select for a game to test on this GPU."
    };
    Ok(format!("Imported {name}. {next}"))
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

pub struct Tuner {
    params: Vec<Parameter>,
    pub values: Values,
    pub original: bool,
    material: Option<(pack::Rule, pack::LiveControl)>,
}

pub enum TuneAction {
    Save,
    Cancel,
    Update,
    None,
}

// The presenter owns the game rectangle. Only lay out the space around it.
fn regions(bounds: egui::Rect, screen: egui::Rect) -> [egui::Rect; 3] {
    let mut bar = bounds;
    bar.max.y = screen.top().min(bounds.top() + 36.0);
    let mut left = bounds;
    left.min.y = bar.bottom() + 4.0;
    let mut right = left;
    left.max.x = screen.left() - 6.0;
    right.min.x = screen.right() + 6.0;
    [left, bar, right]
}

/// Distribute only spare height. Wrapped labels stay with their sliders and
/// a short viewport keeps the natural row heights for scrolling.
fn slider_column(
    ui: &mut egui::Ui,
    params: &[Parameter],
    mut slider: impl FnMut(&mut egui::Ui, &Parameter),
) {
    if params.is_empty() {
        return;
    }
    let labels: Vec<_> = params
        .iter()
        .map(|p| {
            egui::WidgetText::from(p.label.as_str()).into_galley(
                ui,
                Some(true),
                ui.available_width(),
                egui::TextStyle::Body,
            )
        })
        .collect();
    let spacing = ui.spacing().item_spacing.y;
    let slider_height = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Body));
    let padding = 2.;
    let gap = spacing + padding;
    let used = labels
        .iter()
        .map(|l| l.size().y + spacing + slider_height)
        .sum::<f32>()
        + gap * (params.len() - 1) as f32;
    let extra = (ui.available_height() - used).max(0.) / params.len() as f32;
    ui.add_space(extra / 2.);
    for (i, (param, label)) in params.iter().zip(labels).enumerate() {
        if i != 0 {
            ui.add_space(padding + extra);
        }
        ui.label(label);
        slider(ui, param);
    }
}

fn highlight_controls(rule: pack::Rule) -> Option<[(&'static str, f32, f32, f32, f32); 2]> {
    rule.highlights.map(|h| {
        [
            ("Highlight boost", 0., pack::MAX_BOOST, 1., 0.05),
            ("Highlight threshold", 0., pack::MAX_THRESHOLD, h[3], 0.01),
        ]
    })
}

impl Tuner {
    fn for_material(rule: pack::Rule, control: pack::LiveControl) -> Self {
        let params: Vec<_> = pack::CONTROLS
            .into_iter()
            .chain(highlight_controls(rule).into_iter().flatten())
            .map(|(name, min, max, default, step)| Parameter {
                id: name.into(),
                label: name.into(),
                min,
                max,
                default,
                step,
            })
            .collect();
        let mut values = Values::new();
        let saved = rule
            .adjustments
            .unwrap_or_else(|| pack::CONTROLS.map(|c| c.3));
        for (p, n) in params.iter().zip(
            saved
                .into_iter()
                .chain(rule.highlight_tuning.into_iter().flatten()),
        ) {
            if n != p.default {
                values.insert(
                    p.id.clone(),
                    serde_json::Number::from_f64(n as f64).unwrap(),
                );
            }
        }
        Self {
            params,
            values,
            original: false,
            material: Some((rule, control)),
        }
    }

    pub fn is_material(&self) -> bool {
        self.material.is_some()
    }

    fn material_values(&self) -> pack::Adjustments {
        std::array::from_fn(|i| self.params[i].value(&self.values))
    }

    pub fn adjusted_rule(&self) -> Option<pack::Rule> {
        let (rule, _) = self.material.as_ref()?;
        let values = self.material_values();
        let adjustments = (values != pack::CONTROLS.map(|c| c.3)).then_some(values);
        let highlight_tuning = rule.highlights.and_then(|h| {
            let [boost, threshold] =
                std::array::from_fn(|i| self.params[pack::CONTROLS.len() + i].value(&self.values));
            ([boost, threshold] != [1., h[3]]).then_some([boost, threshold])
        });
        Some(pack::Rule {
            adjustments,
            highlight_tuning,
            ..*rule
        })
    }

    pub fn update_material(&self) -> bool {
        let Some((_, control)) = &self.material else {
            return false;
        };
        control
            .send(if self.original {
                None
            } else {
                self.adjusted_rule()
            })
            .is_ok()
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        bounds: egui::Rect,
        screen: egui::Rect,
    ) -> TuneAction {
        let mut action = TuneAction::None;
        let material = self.is_material();
        let [left, bar, right] = regions(bounds, screen);
        let inline = left.width().min(right.width()) < 88.0;
        let slider =
            |ui: &mut egui::Ui, p: &Parameter, values: &mut Values, action: &mut TuneAction| {
                let mut v = p.value(values);
                if controller_ui::slider(
                    ui,
                    egui::Slider::new(&mut v, p.min..=p.max)
                        .step_by(p.step as f64)
                        .drag_value_speed(p.step as f64),
                )
                .changed()
                {
                    if let Some(number) = serde_json::Number::from_f64(v as f64) {
                        values.insert(p.id.clone(), number);
                        *action = TuneAction::Update;
                    }
                }
            };
        ui.allocate_ui_at_rect(bar, |ui| {
            ui.set_clip_rect(bar.intersect(ui.clip_rect()));
            egui::ScrollArea::horizontal()
                .id_source("tune_bar")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let gaps = 3.0 * ui.spacing().item_spacing.x;
                        let width = ((bar.width() - gaps) / 4.0).clamp(74.0, 100.0);
                        let size = egui::vec2(width, bar.height().min(34.0));
                        if !inline {
                            ui.add_space(((bar.width() - gaps - 4.0 * width) / 2.0).max(0.0));
                        }
                        if controller_ui::sized_button(
                            ui,
                            size,
                            if material { "Apply" } else { "Save" },
                        )
                        .on_hover_text(if material {
                            "Apply to the pack draft"
                        } else {
                            "Save shader settings and return to play"
                        })
                        .clicked()
                        {
                            action = TuneAction::Save;
                        }
                        if controller_ui::sized_button(ui, size, "Defaults").clicked() {
                            self.values.clear();
                            self.original = false;
                            action = TuneAction::Update;
                        }
                        if controller_ui::add_sized_enabled(
                            ui,
                            true,
                            size,
                            egui::Checkbox::new(&mut self.original, "Original"),
                        )
                        .on_hover_text(if material {
                            "Bypass this material edit"
                        } else {
                            "Keep the filter, bypass the shader"
                        })
                        .changed()
                            && material
                        {
                            action = TuneAction::Update;
                        }
                        if controller_ui::sized_button(ui, size, "Cancel").clicked() {
                            action = TuneAction::Cancel;
                        }
                        if inline {
                            for p in &self.params {
                                ui.label(&p.label);
                                slider(ui, p, &mut self.values, &mut action);
                            }
                        }
                    });
                });
        });
        if !inline {
            let (first, last) = self.params.split_at(self.params.len().div_ceil(2));
            for (index, (area, params)) in [(left, first), (right, last)].into_iter().enumerate() {
                let area = area.shrink2(egui::vec2(4.0, 0.0));
                ui.allocate_ui_at_rect(area, |ui| {
                    ui.set_clip_rect(area.intersect(ui.clip_rect()));
                    egui::ScrollArea::vertical()
                        .id_source(("tune", name, index))
                        .show(ui, |ui| {
                            ui.spacing_mut().slider_width = (ui.available_width() - 66.0).max(24.0);
                            slider_column(ui, params, |ui, p| {
                                slider(ui, p, &mut self.values, &mut action)
                            });
                        });
                });
            }
        }
        action
    }
}

pub struct Draft {
    goforce: bool,
    pub supports_packs: bool,
    offers_gles2: bool,
    pub id: String,
    pub shader: String,
    pub pack: String,
    pub values: Values,
}

impl Draft {
    pub fn open(game: &pocket_library::GameEntry, root: &Path, previous: Option<Self>) -> Self {
        let profile = game.effective_pocketpc_profile(root);
        let goforce = pocket_session::graphics_pack::goforce_5500(root, game);
        let supports_packs = profile.has_3d();
        let offers_gles2 = !goforce
            && profile.allows_driver_choice()
            && !pocket_library::is_gizmondo_game(game, root);
        // Keep edits across a preview but refresh capabilities after settings changes.
        if let Some(draft) = previous.filter(|draft| draft.id == game.id) {
            return Self {
                goforce,
                supports_packs,
                offers_gles2,
                ..draft
            };
        }
        Self {
            goforce,
            supports_packs,
            offers_gles2,
            id: game.id.clone(),
            shader: game.settings.display_shader.clone(),
            pack: game.settings.graphics_pack.clone(),
            values: game.settings.shader_parameters.clone(),
        }
    }
}

#[derive(Default)]
pub struct ShaderLibrary {
    pub tuner: Option<Tuner>,
    pub draft: Option<Draft>,
    pub return_from_highlight: bool,
    pub bypass: bool,
    pub inspector: material_inspector::Inspector,
    pub exporting: Option<Export>,
    names: Vec<String>,
    targets: std::collections::HashMap<String, String>,
    preset_name: String,
    preset_message: String,
    controls: Option<(String, Result<Vec<Parameter>, String>)>,
    confirm: Option<String>,
    error: Option<String>,
}

pub enum Export {
    Item(String),
    Complete,
}

pub enum Action {
    Import,
    Export(Export),
    Removed(PathBuf, Option<PathBuf>),
}

impl ShaderLibrary {
    pub fn inspect(
        &mut self,
        ui: &mut egui::Ui,
        input: Option<&std::sync::mpsc::Sender<crate::runner::InputCommand>>,
        root: &Path,
        draft: &mut Draft,
    ) -> bool {
        if !draft.supports_packs {
            return false;
        }
        match self.inspector.show(ui, input, root, draft) {
            Some(material_inspector::Action::Created(file)) => {
                self.refresh(root);
                draft.pack = file;
            }
            Some(material_inspector::Action::Tune(tuner)) => {
                self.tuner = Some(*tuner);
                return true;
            }
            Some(material_inspector::Action::ShowGame) => return true,
            None => {}
        }
        false
    }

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

    pub fn export(&mut self, root: &Path, path: &Path) -> Result<(), String> {
        let name = match self.exporting.take().ok_or("Select a file first")? {
            Export::Item(name) => name,
            Export::Complete => {
                let draft = self.draft.as_ref().ok_or("Select a game first")?;
                let stem = path
                    .file_stem()
                    .and_then(|n| n.to_str())
                    .ok_or("Invalid ZIP name")?;
                return pocket_session::shader_archive::export_complete(
                    root,
                    &draft.id,
                    &draft.pack,
                    &draft.shader,
                    &draft.values,
                    stem,
                    path,
                )
                .map_err(|e| e.to_string());
            }
        };
        pocket_session::shader_archive::export_item(root, &name, path)
    }

    pub fn choose(
        &mut self,
        ui: &mut egui::Ui,
        id: &str,
        root: &Path,
        draft: &mut Draft,
        live: bool,
    ) {
        if self.error.is_some() {
            return;
        }
        for (label, selection, pack) in [
            ("Display shader", &mut draft.shader, false),
            ("Graphics pack", &mut draft.pack, true),
        ] {
            if pack && !draft.supports_packs {
                ui.weak("Graphics packs require a processor profile with 3D support.");
                continue;
            }
            let before = selection.clone();
            let available = |name: &String| {
                if pack {
                    self.targets.get(name).is_some_and(|game| game == id)
                } else {
                    !is_pack(name)
                }
            };
            if !(self.names.contains(selection) || essentials::contains(selection))
                || !available(selection)
            {
                selection.clear();
            }
            ui.label(label);
            controller_ui::ComboBox::from_id_source(label)
                .selected_text(if selection.is_empty() {
                    "Off"
                } else {
                    essentials::label(selection)
                })
                .show_ui(ui, |ui| {
                    controller_ui::selectable_value(ui, selection, String::new(), "Off");
                    if !pack {
                        ui.weak("PocketHLE-Reborn Essentials");
                        for &name in essentials::NAMES {
                            controller_ui::selectable_value(
                                ui,
                                selection,
                                name.to_owned(),
                                essentials::label(name),
                            );
                        }
                        if self.names.iter().any(available) {
                            ui.weak("My shaders");
                        }
                    }
                    for name in self.names.iter().filter(|n| available(n)) {
                        controller_ui::selectable_value(ui, selection, name.clone(), name.as_str());
                    }
                });
            if !pack {
                if *selection != before {
                    draft.values.clear();
                    self.preset_message.clear();
                    self.preset_name.clear();
                    self.controls = None;
                }
                self.preset_actions(ui, root, selection, &draft.values, live);
            }
        }
        if draft.supports_packs {
            ui.weak("Restart the game after changing the graphics pack.");
        }
    }

    fn preset_actions(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        selection: &str,
        values: &Values,
        live: bool,
    ) {
        if !selection.to_ascii_lowercase().ends_with(".glslp") {
            return;
        }
        if !self
            .controls
            .as_ref()
            .is_some_and(|(key, _)| key == selection)
        {
            let path = root.join("shaders").join(selection);
            let result = read_installed(&path).map(|(preset, _)| preset.parameters);
            self.controls = Some((selection.to_owned(), result));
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
        if controller_ui::add_enabled(ui, live, egui::Button::new("Tune Shader")).clicked() {
            self.tuner = Some(Tuner {
                params: params.clone(),
                values: values.clone(),
                original: false,
                material: None,
            });
        }
        if !live {
            ui.weak("Open Shaders during gameplay to tune this preset.");
        }
        ui.horizontal_wrapped(|ui| {
            controller_ui::text_edit(
                ui,
                &mut self.preset_name,
                "New preset name without extension",
            );
            if controller_ui::button(ui, "Save as preset").clicked() {
                self.preset_message = match pocket_session::shader_archive::save_preset(
                    root,
                    selection,
                    &self.preset_name,
                    values,
                ) {
                    Ok(name) => {
                        self.refresh(root);
                        self.preset_name.clear();
                        format!("Created {name} in Shared library. Game selection unchanged.")
                    }
                    Err(e) => e,
                };
            }
        });
        if !self.preset_message.is_empty() {
            ui.label(&self.preset_message);
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        library: &mut pocket_library::Library,
    ) -> Option<Action> {
        ui.heading("Shared library");
        ui.weak("Import custom PocketHLE-Reborn shaders (.glsl) or compatible Libretro presets (.glslp).");
        if controller_ui::button(ui, "Import shader or graphics pack").clicked() {
            self.confirm = None;
            return Some(Action::Import);
        }
        if let Some(error) = &self.error {
            ui.label(error);
        } else if self.names.is_empty() {
            ui.weak("Essentials are available under Display shader. No imports yet.");
        }
        let mut confirmed = None;
        let mut export = None;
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
                    } else {
                        if controller_ui::button(ui, "Export…").clicked() {
                            export = Some(name.clone());
                        }
                        if controller_ui::button(ui, "Remove…").clicked() {
                            self.confirm = Some(name.clone());
                        }
                    }
                });
            });
        }
        if let Some(name) = export {
            return Some(Action::Export(Export::Item(name)));
        }
        let name = confirmed?;
        let result = remove(library, &name);
        self.refresh(library.root());
        match result {
            Ok(retained) => Some(Action::Removed(
                library.root().join("shaders").join(name),
                retained,
            )),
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

    fn controller_frame(
        ctx: &egui::Context,
        nav: &mut controller_ui::Navigation,
        control: &str,
        draw: impl FnOnce(&mut egui::Ui),
    ) -> egui::FullOutput {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800., 480.),
            )),
            ..Default::default()
        };
        if !control.is_empty() {
            nav.press(control);
            nav.release(control);
        }
        nav.prepare_input(ctx, &mut raw, true);
        ctx.run(raw, |ctx| {
            controller_ui::begin_frame(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                controller_ui::page_scope(ui, "shader_test", draw);
            });
            nav.show(ctx);
        })
    }

    #[test]
    fn processor_restrictions_preserve_display_shaders_and_dormant_pack_selection() {
        use pocket_library::{gpu_profile::PocketPcProfile, GamePlatform};
        let mut game: pocket_library::GameEntry = serde_json::from_value(serde_json::json!({
            "id": "game", "display_name": "Test", "executable": "extracted/probe.exe",
            "source_cab": "probe.cab", "platform": "pocket_pc"
        }))
        .unwrap();
        game.settings.graphics_pack = "Saved.phgfx".into();
        let mut previous = None;
        for profile in PocketPcProfile::all() {
            game.settings.pocketpc_profile = profile;
            let mut library = ShaderLibrary::default();
            // The installed pack is listed only when the game has 3D support.
            if profile.has_3d() {
                let name = &game.settings.graphics_pack;
                library.names.push(name.clone());
                library.targets.insert(name.clone(), game.id.clone());
            }
            let mut draft = Draft::open(&game, Path::new(""), previous);
            let output = controller_frame(
                &egui::Context::default(),
                &mut controller_ui::Navigation::default(),
                "",
                |ui| {
                    library.choose(ui, "game", Path::new(""), &mut draft, false);
                    library.inspect(ui, None, Path::new(""), &mut draft);
                },
            );
            let visible = |label: &str| {
                output
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
            };
            assert!(visible("Display shader"));
            assert_eq!(visible("Graphics pack"), profile.has_3d());
            assert_eq!(
                visible("Capture GLES 2.0 textures on next launch"),
                profile.allows_driver_choice()
            );
            assert_eq!(draft.pack, "Saved.phgfx");
            previous = Some(draft);
        }
        game.platform = Some(GamePlatform::Gizmondo);
        let console = Draft::open(&game, Path::new(""), previous);
        assert!(console.supports_packs);
        assert!(!console.offers_gles2);
    }

    #[test]
    fn shader_list_scrolls_to_focused_row_before_confirming() {
        let ctx = egui::Context::default();
        let mut nav = controller_ui::Navigation::default();
        let mut library = ShaderLibrary::default();
        let mut draft = Draft {
            goforce: false,
            supports_packs: true,
            offers_gles2: true,
            id: "game".into(),
            shader: String::new(),
            pack: String::new(),
            values: Values::new(),
        };
        let mut frame = |nav: &mut controller_ui::Navigation, control: &str, draft: &mut Draft| {
            controller_frame(&ctx, nav, control, |ui| {
                ui.spacing_mut().combo_height = 90.;
                egui::ScrollArea::vertical().show(ui, |ui| {
                    library.choose(ui, "game", Path::new(""), draft, false);
                    controller_ui::scroll_focus(ui);
                });
            })
        };
        frame(&mut nav, "", &mut draft);
        let owner = ctx.memory(|m| m.focused()).unwrap();
        for control in ["South", "", "", "DPadUp", "RightTrigger2", "DPadRight"] {
            frame(&mut nav, control, &mut draft);
        }
        assert!(controller_ui::menu_open(&ctx));
        assert!(draft.shader.is_empty());
        for _ in 0..24 {
            frame(&mut nav, "", &mut draft);
        }
        let output = frame(&mut nav, "", &mut draft);
        let row = ctx
            .read_response(ctx.memory(|m| m.focused()).unwrap())
            .unwrap();
        assert!(row.interact_rect.contains(row.rect.center()), "{row:?}");
        assert!(output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,egui::Shape::Rect(r)
            if r.stroke.color==egui::Color32::from_rgb(80,190,255)
            && r.rect.contains(row.rect.center()) && s.clip_rect.contains(row.rect.center())
            && s.clip_rect.height() <= row.rect.height()+4.)));
        frame(&mut nav, "South", &mut draft);
        assert_eq!(draft.shader, *essentials::NAMES.last().unwrap());
        assert_eq!(ctx.memory(|m| m.focused()), Some(owner));
        for control in ["South", "", "", "DPadDown"] {
            frame(&mut nav, control, &mut draft);
        }
        assert!(nav.back(&ctx));
        frame(&mut nav, "", &mut draft);
        assert_eq!(draft.shader, *essentials::NAMES.last().unwrap());
        assert_eq!(ctx.memory(|m| m.focused()), Some(owner));
    }

    #[test]
    fn tuner_distributes_each_column_and_keeps_slider_size() {
        let ctx = egui::Context::default();
        let mut tuner = Tuner {
            params: Vec::new(),
            values: Values::new(),
            original: false,
            material: None,
        };
        let mut draw = |count: usize, height: f32| {
            tuner.params = (0..count)
                .map(|i| Parameter {
                    id: i.to_string(),
                    label: format!("Gain {i}"),
                    min: 0.,
                    max: 10.,
                    default: 5.,
                    step: 1.,
                })
                .collect();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800., height),
                )),
                ..Default::default()
            };
            let mut columns = [egui::Rect::NOTHING; 2];
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let bounds = ui.max_rect();
                    let screen = bounds.shrink2(egui::vec2(160., 40.));
                    let [left, _, right] = regions(bounds, screen);
                    columns = [left, right];
                    tuner.show(ui, "test", bounds, screen);
                });
            });
            let mut labels = [Vec::new(), Vec::new()];
            let mut rails = Vec::new();
            for s in out.shapes {
                match s.shape {
                    egui::Shape::Text(t) if t.galley.text().starts_with("Gain ") => {
                        let col = usize::from(t.pos.x > 400.);
                        assert!(columns[col].contains(t.pos));
                        labels[col].push(t.pos.y - columns[col].top());
                    }
                    egui::Shape::Rect(r)
                        if r.rect.width() > 60.
                            && r.rect.height() < 12.
                            && r.rect.top() > columns[0].top() =>
                    {
                        rails.push(r.rect.size())
                    }
                    _ => {}
                }
            }
            (columns[0].height(), labels, rails)
        };
        let (_, _, single) = draw(1, 640.);
        assert_eq!(single.len(), 1);
        for count in [1, 5, 6, 19, 20] {
            let (height, columns, rails) = draw(count, 760.);
            assert_eq!(rails.len(), count);
            assert!(rails.iter().all(|size| *size == single[0]));
            for (labels, expected) in columns.iter().zip([count.div_ceil(2), count / 2]) {
                assert_eq!(labels.len(), expected);
                for (i, y) in labels.iter().enumerate() {
                    let center = (i as f32 + 0.5) * height / expected as f32;
                    assert!((center - y).abs() < 24., "{count} controls: {labels:?}");
                }
            }
        }
        let (_, columns, _) = draw(20, 240.);
        for ys in columns {
            assert!(ys.len() >= 2 && ys.len() < 10);
            assert!(ys.windows(2).all(|pair| pair[1] - pair[0] >= 32.));
        }
    }

    #[test]
    fn tuner_vertical_navigation_and_horizontal_adjustment_are_independent() {
        let ctx = egui::Context::default();
        let mut nav = controller_ui::Navigation::default();
        let mut tuner = Tuner {
            params: ["gain", "contrast"]
                .into_iter()
                .map(|name| Parameter {
                    id: name.into(),
                    label: name.into(),
                    min: 0.,
                    max: 10.,
                    default: 5.,
                    step: 1.,
                })
                .collect(),
            values: Values::new(),
            original: false,
            material: None,
        };
        let mut frame = |control: &str| {
            controller_frame(&ctx, &mut nav, control, |ui| {
                let bounds = ui.max_rect();
                tuner.show(ui, "test", bounds, bounds.shrink(140.));
            });
            [0, 1].map(|i| tuner.params[i].value(&tuner.values))
        };
        for control in ["", "DPadDown", "DPadDown", "DPadDown", "DPadDown"] {
            assert_eq!(frame(control), [5., 5.]);
        }
        let slider = ctx.memory(|m| m.focused());
        assert_eq!(frame("DPadRight"), [6., 5.]);
        assert_eq!(ctx.memory(|m| m.focused()), slider);
        assert_eq!(frame("DPadDown"), [6., 5.]);
        assert_ne!(ctx.memory(|m| m.focused()), slider);
        assert_eq!(frame("LeftStickLeft"), [6., 4.]);
        assert_eq!(frame("DPadUp"), [6., 4.]);
        assert_eq!(ctx.memory(|m| m.focused()), slider);
        assert_eq!(frame("DPadLeft"), [5., 4.]);
        assert_eq!(frame("DPadUp"), [5., 4.]);
        assert_ne!(ctx.memory(|m| m.focused()), slider);
    }

    fn remove(root: &Path, name: &str) -> Result<Option<PathBuf>, String> {
        super::remove(&mut pocket_library::Library::open(root).unwrap(), name)
    }

    #[test]
    fn essentials_match_android_assets_and_save_as_independent_presets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../shared-assets/essentials");
        let mut names: Vec<_> = fs::read_dir(assets)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.ends_with(".glslp"))
            .map(|n| format!("@{n}"))
            .collect();
        names.sort_by_key(|name| (name.ends_with(" Depth.glslp"), name.clone()));
        assert_eq!(names, essentials::NAMES);
        for id in names {
            assert!(!valid_name(&id));
            let (preset, sources) = read_installed(&root.join("shaders").join(&id)).unwrap();
            let slider = preset.parameters.first().unwrap();
            let mut values = Values::new();
            values.insert(
                slider.id.clone(),
                serde_json::Number::from_f64(slider.max as f64).unwrap(),
            );
            let copy = pocket_session::shader_archive::save_preset(
                root,
                &id,
                essentials::label(&id),
                &values,
            )
            .unwrap();
            let (variant, files) = read_installed(&root.join("shaders").join(copy)).unwrap();
            assert_eq!(variant.parameters[0].default, slider.max);
            assert_eq!(files, sources);
        }
        assert!(read_installed(&root.join("shaders/@Unknown.glslp")).is_err());
    }

    #[test]
    fn tuning_columns_leave_the_game_visible() {
        for (w, h) in [(1257., 630.), (600., 360.), (390., 800.), (520., 320.)] {
            for dpi in [1.0, 1.25, 2.0] {
                for zoom in [1, 2] {
                    let origin = egui::pos2(0., 128.);
                    let mut bounds = egui::Rect::from_min_size(origin, egui::vec2(w, h));
                    let layout =
                        crate::gizmondo_layout::calculate([w, h], [320, 240], dpi, Some(zoom));
                    let s = layout.screen;
                    let image = egui::Rect::from_min_size(
                        origin + egui::vec2(s.x, s.y),
                        egui::vec2(s.w, s.h),
                    );
                    bounds.min.y += layout.functions[0].y;
                    let [left, bar, right] = regions(bounds, image);
                    for area in [left, bar, right] {
                        assert!(area.is_positive() && bounds.contains_rect(area));
                        assert!(!area.intersect(image).is_positive());
                    }
                }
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
        let archive = root.join("pack.zip");
        ui.exporting = Some(Export::Item(name.into()));
        ui.export(root, &archive).unwrap();
        let exported = fs::read(&archive).unwrap();
        assert!(exported.starts_with(b"PK"));
        ui.exporting = Some(Export::Item(name.into()));
        assert!(ui.export(root, &archive).is_err());
        assert_eq!(fs::read(&archive).unwrap(), exported);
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
    fn pack_images_round_trip_and_are_removed_with_the_pack() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let name = "Test.phgfx";
        let shaders = root.join("shaders");
        fs::create_dir(&shaders).unwrap();
        let file = shaders.join(name);
        let bytes = include_bytes!("../../../examples/shaders/ChicaneBlue.phgfx");
        let p = pack::parse(bytes).unwrap();
        let key = p.rules()[0].material;
        let images = crate::texture_pack::Images::from([(key, image::RgbaImage::new(256, 256))]);
        crate::texture_pack::create(&file, bytes, p.rules(), &images).unwrap();
        let mut ui = ShaderLibrary::default();
        ui.exporting = Some(Export::Item(name.into()));
        let zip = root.join("complete.zip");
        ui.export(root, &zip).unwrap();
        assert!(install(root, &zip).is_err());
        remove(root, name).unwrap();
        install(root, &zip).unwrap();
        assert_eq!(crate::texture_pack::read(&file, p.rules()).unwrap(), images);
        remove(root, name).unwrap();
        assert!(!crate::texture_pack::directory(&file).exists());
    }

    #[test]
    fn missing_source_identifies_the_file_before_install() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("LCD.glslp");
        fs::write(&path, "shaders=1\nshader0=shaders/grid.glsl").unwrap();
        assert!(install(dir.path(), &path)
            .unwrap_err()
            .contains("shaders/grid.glsl"));
        assert!(installed(dir.path()).unwrap().is_empty());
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
        assert!(read_installed(&file).is_err());
        let zip = root.join("wrong.zip");
        assert!(pocket_session::shader_archive::export_item(root, "Linear.glslp", &zip).is_err());
        assert!(!zip.exists());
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
