//! Desktop authoring for the same numeric, graphics pack format the session loader validates.
use crate::{controller_ui as pad, runner::InputCommand};
use crate::{
    file_dialog::Purpose,
    texture_pack::{self, Images},
};
use eframe::egui;
use pocket_core::winceapi::gles::pack::{self, MaterialKey, Rule, Sample};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

#[derive(Default)]
pub(crate) struct Inspector {
    game: String,
    capture_gles2: bool,
    images: Images,
    pub(crate) dialog: Option<(Purpose, String)>,
    export: Option<(
        std::path::PathBuf,
        pack::TextureKey,
        Receiver<Result<Vec<u8>, String>>,
    )>,
    scan: Option<Receiver<Sample>>,
    pending: Option<(Rule, Receiver<Result<pack::LiveControl, String>>)>,
    highlight: Option<Receiver<Result<(), String>>>,
    samples: Vec<(MaterialKey, Option<egui::TextureHandle>)>,
    selected: Option<MaterialKey>,
    rules: Vec<Rule>,
    effect: usize,
    name: String,
    message: String,
}

type Matrix = [[f32; 3]; 3];
const EFFECTS: &[(&str, Matrix, Option<[f32; 4]>)] = &[
    (
        "Original colors",
        [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        None,
    ),
    (
        "Swap red and blue",
        [[0., 0., 1.], [0., 1., 0.], [1., 0., 0.]],
        None,
    ),
    (
        "Warm tint",
        [[1.15, 0., 0.], [0., 1., 0.], [0., 0., 0.8]],
        None,
    ),
    (
        "Cool tint",
        [[0.8, 0., 0.], [0., 1., 0.], [0., 0., 1.15]],
        None,
    ),
    (
        "Darker",
        [[0.65, 0., 0.], [0., 0.65, 0.], [0., 0., 0.65]],
        None,
    ),
    (
        "Brighter",
        [[1.3, 0., 0.], [0., 1.3, 0.], [0., 0., 1.3]],
        None,
    ),
    (
        "Gloss paint",
        [[0.91, 0., 0.], [0., 0.91, 0.], [0., 0., 0.94]],
        Some([0.34, 0.35, 0.4, 0.27]),
    ),
    (
        "Polished steel",
        [[0.43, 0.26, 0.08], [0.17, 0.57, 0.09], [0.19, 0.33, 0.41]],
        Some([0.44, 0.48, 0.54, 0.32]),
    ),
    (
        "Wet asphalt",
        [[0.63, 0., 0.], [0., 0.7, 0.], [0., 0., 0.79]],
        Some([0.51, 0.61, 0.72, 0.16]),
    ),
    (
        "Water tint",
        [[0.4, 0.07, 0.], [0., 0.86, 0.16], [0., 0.24, 0.99]],
        Some([0.33, 0.46, 0.54, 0.38]),
    ),
    (
        "Foliage",
        [[0.88, 0., 0.], [0., 1.09, 0.], [0., 0., 0.77]],
        Some([0.18, 0.16, 0.04, 0.36]),
    ),
    (
        "Warm light",
        [[1., 0., 0.], [0., 0.91, 0.], [0., 0., 0.75]],
        Some([0.85, 0.54, 0.22, 0.14]),
    ),
    (
        "Tinted glass",
        [[0.55, 0., 0.], [0., 0.78, 0.], [0., 0., 0.85]],
        Some([0.39, 0.53, 0.58, 0.42]),
    ),
];

fn effect_index(rule: &Rule) -> Option<usize> {
    EFFECTS
        .iter()
        .position(|&(_, color, highlights)| color == rule.color && highlights == rule.highlights)
}

fn create(
    root: &Path,
    id: &str,
    name: &str,
    rules: &[Rule],
    images: &Images,
) -> Result<String, String> {
    let file = format!("{}.phgfx", name.trim());
    if !pocket_session::graphics_pack::valid_name(&file) {
        return Err("Use 1–64 letters (A–Z), digits, spaces, _ or -.".into());
    }
    // Serialize f32 values directly. A JSON Value widens them to f64 and
    // can push a valid 32-material descriptor over its 16 KiB limit.
    #[derive(serde::Serialize)]
    struct Descriptor<'a> {
        version: u8,
        game: &'a str,
        #[serde(flatten)]
        single: Option<&'a Rule>,
        #[serde(skip_serializing_if = "Option::is_none")]
        materials: Option<&'a [Rule]>,
    }
    let (version, single, materials) = match rules {
        [r] if r.adjustments.is_none() && r.highlights.is_none() => (1, Some(r), None),
        _ => (2, None, Some(rules)),
    };
    let bytes = serde_json::to_vec(&Descriptor {
        version,
        game: id,
        single,
        materials,
    })
    .map_err(|e| e.to_string())?;
    pack::parse(&bytes)?;
    let dir = root.join("shaders");
    if dir.is_symlink() {
        return Err("Invalid shader directory".into());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    texture_pack::create(&dir.join(&file), &bytes, rules, images)?;
    Ok(file)
}

pub(super) enum Action {
    ShowGame,
    Tune(Box<super::Tuner>),
    Created(String),
}

fn label(key: &MaterialKey) -> String {
    let t = key.texture;
    if key.gles2 {
        return format!("{}×{} · {:08X} · GLES 2.0", t.width, t.height, t.crc32);
    }
    format!(
        "{}×{} · {:08X} · unit {} · {}{}{}",
        t.width,
        t.height,
        t.crc32,
        key.unit,
        format!("{:?}", key.env)
            .split('(')
            .next()
            .unwrap_or_default(),
        if key.alpha_test { " · alpha" } else { "" },
        if key.blend { " · blend" } else { "" }
    )
}

fn read_rules(root: &Path, id: &str, name: &str) -> Result<Vec<Rule>, String> {
    pocket_session::graphics_pack::load(root, name, id)
        .map(|p| p.rules().to_vec())
        .map_err(|e| e.to_string())
}

impl Inspector {
    pub(crate) fn texture_file(
        &mut self,
        purpose: Purpose,
        path: std::path::PathBuf,
        input: Option<&Sender<InputCommand>>,
    ) {
        let Some(key) = self.selected else { return };
        if purpose == Purpose::ExportTexture {
            let (tx, rx) = mpsc::channel();
            if input.is_some_and(|input| {
                input
                    .send(InputCommand::ExportTexture(key.texture, tx))
                    .is_ok()
            }) {
                self.export = Some((path, key.texture, rx));
                self.message = "Reading original texture…".into();
            } else {
                self.message = "Run the game to export.".into();
            }
        } else {
            if self
                .rules
                .first()
                .is_some_and(|r| r.material.gles2 != key.gles2)
            {
                self.message = "Keep GLES 1.x and 2.0 in separate packs.".into();
                return;
            }
            if key.gles2
                && self.rules.len() >= pack::MAX_RULES
                && !self.rules.iter().any(|r| r.material == key)
            {
                self.message = "Pack is full.".into();
                return;
            }
            self.message = match texture_pack::replace(&mut self.images, key, &path) {
                Ok(()) => {
                    if key.gles2 {
                        self.assign(key);
                    }
                    "Replacement added to draft. Create a pack and restart to apply.".into()
                }
                Err(e) => e,
            };
        }
    }

    pub(crate) fn poll_export(&mut self, ctx: &egui::Context) {
        let Some((path, key, rx)) = &self.export else {
            return;
        };
        let pixels = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err("Game session ended.".into()),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                return;
            }
        };
        self.message = pixels
            .and_then(|rgba| {
                let image = image::RgbaImage::from_raw(key.width, key.height, rgba)
                    .ok_or("Invalid texture size")?;
                texture_pack::save(path, &image)
            })
            .map(|_| format!("Exported {}", path.display()))
            .unwrap_or_else(|e| e);
        self.export = None;
    }

    pub(crate) fn cancel_pending(&mut self) {
        if self.pending.is_some() {
            self.pending = None;
        }
    }

    pub(crate) fn take_capture(&mut self, game: &str) -> bool {
        self.game == game && std::mem::take(&mut self.capture_gles2)
    }

    pub(crate) fn end_capture(&mut self) {
        self.samples.clear();
        self.scan = None;
        self.highlight = None;
        self.cancel_pending();
        self.selected = None;
        self.message.clear();
    }

    pub(crate) fn finish_tuning(&mut self, rule: Rule) {
        if let Some(target) = self.rules.iter_mut().find(|r| r.material == rule.material) {
            *target = rule;
            self.select(rule.material);
            self.message = "Updated draft. Create a graphics pack to keep your changes.".into();
        }
    }

    fn assign(&mut self, material: MaterialKey) {
        if self
            .rules
            .first()
            .is_some_and(|r| r.material.gles2 != material.gles2)
        {
            self.message = "Keep GLES 1.x and 2.0 in separate packs.".into();
            return;
        }
        let (_, color, highlights) = EFFECTS[if material.gles2 { 0 } else { self.effect }];
        if let Some(r) = self.rules.iter_mut().find(|r| r.material == material) {
            r.color = color;
            if r.highlights != highlights {
                r.highlights = highlights;
                r.highlight_tuning = None;
            }
        } else if self.rules.len() < pack::MAX_RULES {
            self.rules.push(Rule {
                material,
                color,
                highlights,
                highlight_tuning: None,
                mask: None,
                adjustments: None,
            });
        } else {
            self.message = format!("Maximum {} materials per pack.", pack::MAX_RULES);
            return;
        }
        self.message.clear();
    }

    fn select(&mut self, key: MaterialKey) {
        self.selected = Some(key);
        if let Some(rule) = self.rules.iter().find(|r| r.material == key) {
            if let Some(i) = effect_index(rule) {
                self.effect = i;
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        input: Option<&Sender<InputCommand>>,
        root: &Path,
        draft: &super::Draft,
    ) -> Option<Action> {
        let id = &draft.id;
        if self.game != *id {
            *self = Self {
                game: id.clone(),
                ..Self::default()
            };
        }
        ui.separator();
        ui.heading("Material Inspector");

        if let Some((rule, rx)) = self.pending.take() {
            match rx.try_recv() {
                Ok(Ok(control)) => {
                    return Some(Action::Tune(Box::new(super::Tuner::for_material(
                        rule, control,
                    ))))
                }
                Ok(Err(e)) => self.message = e,
                Err(TryRecvError::Disconnected) => self.message = "Game session ended.".into(),
                Err(TryRecvError::Empty) => {
                    self.pending = Some((rule, rx));
                    ui.ctx().request_repaint();
                    ui.label("Starting material preview…");
                    return None;
                }
            }
        }
        if !draft.pack.is_empty()
            && self.rules.is_empty()
            && pad::button(ui, "Edit a copy of selected pack").clicked()
        {
            match read_rules(root, id, &draft.pack).and_then(|rules| {
                let images = texture_pack::read(&root.join("shaders").join(&draft.pack), &rules)?;
                Ok((rules, images))
            }) {
                Ok((rules, images)) => {
                    self.images = images;
                    self.rules = rules;
                    self.select(self.rules[0].material);
                    self.message.clear();
                    self.name.clear();
                }
                Err(e) => self.message = e,
            }
        }
        if let Some(input) = input {
            ui.weak(
                "Shared textures can affect several objects. For GLES 2.0, enable capture before launch.",
            );
            if self.capture(ui, input) {
                return Some(Action::ShowGame);
            }
        } else {
            pad::checkbox(
                ui,
                &mut self.capture_gles2,
                "Capture GLES 2.0 textures on next launch",
            );
            ui.weak("Start without a snapshot, then return here and choose Capture materials.");
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        if let Some(key) = self.selected {
            ui.label(label(&key));
            let assigned = self.rules.iter().position(|r| r.material == key);
            if !key.gles2 {
                ui.horizontal_wrapped(|ui| {
                    pad::ComboBox::from_id_source("effect")
                        .selected_text(EFFECTS[self.effect].0)
                        .show_ui(ui, |ui| {
                            for (i, (title, ..)) in EFFECTS.iter().enumerate() {
                                pad::selectable_value(ui, &mut self.effect, i, *title);
                            }
                        });
                    if pad::button(
                        ui,
                        if assigned.is_some() {
                            "Update effect"
                        } else {
                            "Assign effect"
                        },
                    )
                    .clicked()
                    {
                        self.assign(key);
                    }
                    if let Some(input) = input {
                        if let Some(i) = assigned {
                            if pad::button(ui, "Tune material")
                                .on_hover_text(
                                    "Preview the assigned effect. Update the base first if needed.",
                                )
                                .clicked()
                            {
                                let (tx, rx) = mpsc::channel();
                                let rule = self.rules[i];
                                self.pending = Some((rule, rx));
                                let _ = input.send(InputCommand::TuneMaterial(Box::new(rule), tx));
                                self.message.clear();
                                ui.ctx().request_repaint();
                            }
                        }
                        if pad::button(ui, "Highlight (4 s)").clicked() {
                            let (tx, rx) = mpsc::channel();
                            self.highlight = Some(rx);
                            let _ = input.send(InputCommand::HighlightMaterial(key, tx));
                        }
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                if input.is_some()
                    && self.export.is_none()
                    && pad::button(ui, "Export PNG").clicked()
                {
                    self.dialog = Some((
                        Purpose::ExportTexture,
                        format!("{:08X}.png", key.texture.crc32),
                    ));
                }
                if assigned.is_some() || key.gles2 {
                    if pad::button(ui, "Replace texture…").clicked() {
                        self.dialog = Some((Purpose::ImportTexture, String::new()));
                    }
                    if let Some(image) = self.images.get(&key) {
                        ui.label(format!("{}×{} · PNG", image.width(), image.height()));
                        if pad::button(ui, "Restore original").clicked() {
                            self.images.remove(&key);
                            if key.gles2 {
                                self.rules.retain(|r| r.material != key);
                            }
                            self.message.clear();
                        }
                    }
                } else {
                    ui.weak("Assign an effect to replace this texture.");
                }
            });
        }
        if self.rules.is_empty() {
            return None;
        }
        ui.label(format!(
            "Pack draft · {} / {} materials",
            self.rules.len(),
            pack::MAX_RULES
        ));
        ui.weak(if self.images.is_empty() {
            "Create a new file before saving the game selection."
        } else {
            "Textures apply on restart. Export the created pack as a ZIP to share them."
        });
        if pad::button(ui, "Discard draft").clicked() {
            self.images.clear();
            self.rules.clear();
            self.name.clear();
            self.message.clear();
            return None;
        }
        let mut remove = None;
        let mut select = None;
        for (i, r) in self.rules.iter().enumerate() {
            let effect = if r.material.gles2 {
                "GLES 2.0"
            } else {
                effect_index(r).map_or("Custom", |i| EFFECTS[i].0)
            };
            ui.push_id(i, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let title = format!(
                        "{} · {:08X} · {}{}{}",
                        i + 1,
                        r.material.texture.crc32,
                        effect,
                        if r.adjustments.is_some() {
                            " · tuned"
                        } else {
                            ""
                        },
                        if r.mask.is_some() { " · masked" } else { "" }
                    );
                    if pad::button(ui, title)
                        .on_hover_text(label(&r.material))
                        .clicked()
                    {
                        select = Some(r.material);
                    }
                    if self.images.contains_key(&r.material) {
                        ui.label("PNG");
                    }
                    if pad::button(ui, "Remove").clicked() {
                        remove = Some(i);
                    }
                })
            });
        }
        if let Some(k) = select {
            self.select(k);
        }
        if let Some(i) = remove {
            self.images.remove(&self.rules.remove(i).material);
            self.message.clear();
            return None;
        }
        pad::text_edit(ui, &mut self.name, "New pack name without extension");
        if pad::button(ui, "Create graphics pack").clicked() {
            match create(root, id, &self.name, &self.rules, &self.images) {
                Ok(file) => {
                    self.message =
                        format!("Created {file}. Save the selection and restart the game.");
                    self.images.clear();
                    self.rules.clear();
                    self.name.clear();
                    return Some(Action::Created(file));
                }
                Err(e) => self.message = e,
            }
        }
        None
    }

    fn capture(&mut self, ui: &mut egui::Ui, input: &Sender<InputCommand>) -> bool {
        if let Some(rx) = &self.highlight {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.highlight = None;
                    return true;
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
            self.samples.clear();
            self.selected = None;
            self.message.clear();
            self.scan = Some(rx);
            let _ = input.send(InputCommand::ScanMaterials(tx));
        }
        let mut select = None;
        if let Some(rx) = &self.scan {
            // Bound decompression and UI uploads per repaint. No work on normal gameplay frames.
            for _ in 0..3 {
                match rx.try_recv() {
                    Ok(sample) => {
                        let key = sample.key;
                        let image = sample.thumbnail().map(|(size, rgba)| {
                            ui.ctx().load_texture(
                                "material",
                                egui::ColorImage::from_rgba_unmultiplied(size, &rgba),
                                egui::TextureOptions::LINEAR,
                            )
                        });
                        self.samples.push((key, image));
                        if self.selected.is_none() {
                            select.get_or_insert(key);
                        }
                        ui.ctx().request_repaint();
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.scan = None;
                        if self.samples.is_empty() {
                            self.message =
                                "No eligible textures. For GLES 2.0, enable capture before starting the game."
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
        if !self.samples.is_empty() {
            egui::ScrollArea::vertical()
                .id_source("material_samples")
                .max_height(136.)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (i, (key, image)) in self.samples.iter().enumerate() {
                            let selected = self.selected == Some(*key);
                            let response = if let Some(image) = image {
                                let icon = egui::Image::new((image.id(), egui::vec2(48., 48.)));
                                pad::add_enabled(
                                    ui,
                                    true,
                                    egui::ImageButton::new(icon).selected(selected),
                                )
                            } else {
                                pad::add_enabled(
                                    ui,
                                    true,
                                    egui::Button::new(format!("#{}", i + 1))
                                        .min_size(egui::vec2(48., 48.))
                                        .selected(selected),
                                )
                            };
                            if response.on_hover_text(label(key)).clicked() {
                                select = Some(*key);
                            }
                        }
                    })
                });
        }
        if let Some(key) = select {
            self.select(key);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn programmable_texture_draft_round_trips_without_color_rules() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let root = home.path();
        let key = MaterialKey::programmable(pack::TextureKey::from_bytes(4, 4, 0x1908, &[0; 64]));
        let mut editor = Inspector::default();
        editor.game = "demo".into();
        editor.capture_gles2 = true;
        assert!(!editor.take_capture("other"));
        assert!(editor.take_capture("demo"));
        assert!(!editor.take_capture("demo"));
        editor.effect = 1;
        editor.select(key);
        let source = root.join("HD.png");
        editor.texture_file(Purpose::ImportTexture, source.clone(), None);
        assert!(editor.rules.is_empty());
        let pixels = image::RgbaImage::from_pixel(16, 16, image::Rgba([1, 2, 3, 200]));
        texture_pack::save(&source, &pixels).unwrap();
        editor.texture_file(Purpose::ImportTexture, source, None);
        assert_eq!(editor.rules[0].color, EFFECTS[0].1);
        let name = create(root, "demo", "Pack", &editor.rules, &editor.images).unwrap();
        let zip = root.join("pack.zip");
        pocket_session::shader_archive::export_item(root, &name, &zip).unwrap();
        let copy = pocket_session::shader_archive::import_zip(other.path(), &zip).unwrap();
        let rules = read_rules(other.path(), "demo", &copy).unwrap();
        assert_eq!(rules, editor.rules);
        assert_eq!(
            texture_pack::read(&other.path().join("shaders").join(copy), &rules).unwrap()[&key],
            pixels
        );
        editor.rules[0].color = EFFECTS[1].1;
        assert!(create(root, "demo", "Invalid", &editor.rules, &editor.images).is_err());
    }

    #[test]
    fn created_pack_is_portable_and_cannot_overwrite() {
        let root = tempfile::tempdir().unwrap();
        let data: serde_json::Value =
            serde_json::from_str(include_str!("../../../examples/shaders/ChicaneBlue.phgfx"))
                .unwrap();
        let key = serde_json::from_value(data["material"].clone()).unwrap();
        assert!(create(root.path(), "test", "../escape", &[], &Images::new()).is_err());
        for (i, (_, color, highlights)) in EFFECTS.iter().copied().enumerate() {
            let name = format!("Example {i}");
            let rules = [Rule {
                material: key,
                color,
                highlights,
                highlight_tuning: None,
                mask: None,
                adjustments: None,
            }];
            assert_eq!(effect_index(&rules[0]), Some(i));
            let file = create(root.path(), "test", &name, &rules, &Images::new()).unwrap();
            assert_eq!(read_rules(root.path(), "test", &file).unwrap(), rules);
            assert!(create(root.path(), "test", &name, &rules, &Images::new()).is_err());
        }
    }

    #[test]
    fn all_material_slots_fit_with_tuned_highlights() {
        let home = tempfile::tempdir().unwrap();
        let base = pack::parse(include_bytes!(
            "../../../examples/shaders/ChicaneBlue.phgfx"
        ))
        .unwrap();
        let (_, color, highlights) = EFFECTS
            .iter()
            .find(|e| e.0 == "Polished steel")
            .copied()
            .unwrap();
        let rules: Vec<_> = (0..pack::MAX_RULES)
            .map(|i| {
                let mut material = base.rules()[0].material;
                material.texture.crc32 += i as u32;
                Rule {
                    material,
                    color,
                    highlights,
                    mask: None,
                    adjustments: Some([0.12, 1.1, 1.3, 25., 0.9, 1.1, 1.1, 1.3]),
                    highlight_tuning: Some([3.1, 0.23]),
                }
            })
            .collect();
        let file = create(home.path(), "game", "Steel", &rules, &Images::new()).unwrap();
        assert_eq!(read_rules(home.path(), "game", &file).unwrap(), rules);
    }

    #[test]
    fn editing_gloss_preserves_the_mask_and_can_clear_highlights() {
        let pack = pack::parse(include_bytes!(
            "../../../examples/shaders/ChicaneGloss.phgfx"
        ))
        .unwrap();
        let mut editor = Inspector::default();
        editor.rules = pack.rules().to_vec();
        let key = editor.rules[0].material;
        editor.select(key);
        assert_eq!(EFFECTS[editor.effect].0, "Gloss paint");
        let base = editor.rules[0];
        let (tx, rx) = mpsc::channel();
        let mut tuner = super::super::Tuner::for_material(base, tx);
        assert_eq!(tuner.adjusted_rule(), Some(base));
        tuner.values.insert("Highlight boost".into(), 5.into());
        tuner.values.insert("Highlight threshold".into(), 0.into());
        assert!(tuner.update_material());
        let tuned = tuner.adjusted_rule().unwrap();
        assert_eq!(rx.recv().unwrap(), Some(tuned));
        assert_eq!(tuned.highlight_tuning, Some([5., 0.]));
        let mut reopened = super::super::Tuner::for_material(tuned, mpsc::channel().0);
        assert_eq!(reopened.adjusted_rule(), Some(tuned));
        reopened.values.clear();
        assert_eq!(reopened.adjusted_rule(), Some(base));
        editor.finish_tuning(tuned);
        editor.effect = 0;
        editor.assign(key);
        assert_eq!(editor.rules[0].highlights, None);
        assert_eq!(editor.rules[0].highlight_tuning, None);
        assert_eq!(editor.rules[0].mask, pack.rules()[0].mask);
        assert_eq!(editor.rules[1], pack.rules()[1]);
    }

    #[test]
    fn material_tuning_round_trips_one_rule_and_keeps_its_mask() {
        let dir = tempfile::tempdir().unwrap();
        let base = pack::parse(include_bytes!(
            "../../../examples/shaders/ChicaneBlue.phgfx"
        ))
        .unwrap()
        .rules()[0];
        let (control, rx) = mpsc::channel();
        let mut tuner = super::super::Tuner::for_material(base, control);
        assert_eq!(tuner.adjusted_rule(), Some(base));
        tuner.values.insert("Hue".into(), 90.into());
        assert!(tuner.update_material());
        let tuned = tuner.adjusted_rule().unwrap();
        assert_eq!(rx.recv().unwrap(), Some(tuned));
        tuner.original = true;
        assert!(tuner.update_material());
        assert_eq!(rx.recv().unwrap(), None);
        assert_eq!(tuner.adjusted_rule(), Some(tuned));
        drop(tuner);
        assert!(rx.recv().is_err());
        let mut editor = Inspector::default();
        editor.rules.push(base);
        editor.finish_tuning(tuned);
        let name = create(
            dir.path(),
            "game",
            "Adjusted",
            &editor.rules,
            &editor.images,
        )
        .unwrap();
        let loaded = read_rules(dir.path(), "game", &name).unwrap();
        assert_eq!(loaded, [tuned]);
        assert_eq!(loaded[0].mask, base.mask);
        let mut reopened = super::super::Tuner::for_material(loaded[0], mpsc::channel().0);
        assert_eq!(reopened.adjusted_rule(), Some(tuned));
        reopened.values.clear();
        assert_eq!(reopened.adjusted_rule(), Some(base));
    }

    #[test]
    fn draft_updates_by_signature_and_reopens_without_losing_masks() {
        let dir = tempfile::tempdir().unwrap();
        let pack = pack::parse(include_bytes!(
            "../../../examples/shaders/ChicaneBlue.phgfx"
        ))
        .unwrap();
        let mut editor = Inspector::default();
        editor.rules = pack.rules().to_vec();
        let key = editor.rules[0].material;
        editor.effect = 2;
        editor.assign(key);
        editor.assign(MaterialKey { blend: true, ..key });
        assert_eq!(editor.rules.len(), 2);
        assert_eq!(editor.rules[0].mask, pack.rules()[0].mask);
        assert_eq!(editor.rules[0].color, EFFECTS[2].1);
        let name = create(dir.path(), "game", "Two", &editor.rules, &editor.images).unwrap();
        assert_eq!(read_rules(dir.path(), "game", &name).unwrap(), editor.rules);
        assert!(read_rules(dir.path(), "other", &name).is_err());
    }
}
