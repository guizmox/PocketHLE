//! Desktop authoring for the same numeric, graphics pack format the session loader validates.
use crate::{controller_ui as pad, runner::InputCommand};
use crate::{
    file_dialog::Purpose,
    texture_pack::{self, Images},
};
use eframe::egui;
use pocket_core::winceapi::gles::pack::{self, MaterialKey, Rule, Sample};
use pocket_core::winceapi::gles::MATERIAL_PREVIEW_SIDE;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DURATIONS: &[(&str, u64)] = &[
    ("500 ms", 0),
    ("5 s", 5),
    ("15 s", 15),
    ("30 s", 30),
    ("60 s", 60),
    ("Manual", 0),
];

struct Recording {
    menu_open: bool,
    start: Instant,
    until: Option<Instant>,
    data: Arc<Mutex<pack::Captured>>,
}

struct PixelRequest {
    key: MaterialKey,
    // Without a destination the captured original becomes the draft image.
    export_to: Option<std::path::PathBuf>,
    reply: Receiver<Result<Vec<u8>, String>>,
}

#[derive(Default)]
pub(crate) struct Inspector {
    game: String,
    goforce: bool,
    capture_gles2: bool,
    images: Images,
    pub(crate) dialog: Option<(Purpose, String)>,
    pixels: Option<PixelRequest>,
    scan: Option<Receiver<Sample>>,
    duration: usize,
    recording: Option<Recording>,
    captured: Option<Arc<pack::Captured>>,
    exporting: Option<Receiver<String>>,
    importing: Option<Receiver<Result<(Vec<MaterialKey>, Images), String>>>,
    pending: Option<(Rule, Receiver<Result<pack::LiveControl, String>>)>,
    highlight: Option<Receiver<Result<(), String>>>,
    samples: Vec<(MaterialKey, Option<egui::TextureHandle>)>,
    selected: Option<MaterialKey>,
    enlarged: Option<(MaterialKey, bool, egui::TextureHandle)>,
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

// Resize once on entry, never while dragging or saving the full-resolution draft.
fn preview_image(image: &image::RgbaImage) -> image::RgbaImage {
    let (w, h) = image.dimensions();
    let side = w.max(h);
    if side <= MATERIAL_PREVIEW_SIDE {
        return image.clone();
    }
    let scale = |n: u32| ((n * MATERIAL_PREVIEW_SIDE + side / 2) / side).max(1);
    image::imageops::thumbnail(image, scale(w), scale(h))
}

fn slider_size(ui: &egui::Ui) -> egui::Vec2 {
    egui::vec2(ui.spacing().slider_width + 58., 40.)
}

fn texture_colors(ui: &mut egui::Ui, rule: &mut Rule) {
    let mut index = effect_index(rule).unwrap_or(0);
    ui.horizontal_wrapped(|ui| {
        pad::ComboBox::from_id_source("texture_finish")
            .selected_text(EFFECTS[index].0)
            .show_ui(ui, |ui| {
                for (i, (name, ..)) in EFFECTS.iter().enumerate() {
                    pad::selectable_value(ui, &mut index, i, *name);
                }
            });
        if pad::button(ui, "Reset colors").clicked() {
            index = 0;
            rule.adjustments = None;
        }
    });
    let (_, color, highlights) = EFFECTS[index];
    rule.color = color;
    if rule.highlights != highlights {
        rule.highlights = highlights;
        rule.highlight_tuning = None;
    }
    let defaults = pack::CONTROLS.map(|c| c.3);
    let mut values = rule.adjustments.unwrap_or(defaults);
    let mut light = rule
        .highlight_tuning
        .unwrap_or([1., highlights.unwrap_or_default()[3]]);
    let controls = pack::CONTROLS
        .into_iter()
        .chain(super::highlight_controls(*rule).into_iter().flatten());
    ui.horizontal_wrapped(|ui| {
        for ((label, min, max, _, step), v) in controls.zip(values.iter_mut().chain(&mut light)) {
            // Reserve a slider before wrapping. A vertical child alone can
            // expand beyond the inspector column on narrow windows.
            ui.allocate_ui_with_layout(
                slider_size(ui),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.label(label);
                    pad::slider(ui, egui::Slider::new(v, min..=max).step_by(step as f64));
                },
            );
        }
    });
    rule.adjustments = (values != defaults).then_some(values);
    rule.highlight_tuning = highlights.and_then(|h| (light != [1., h[3]]).then_some(light));
    ui.weak("Tune material previews the draft. Create a pack and restart to keep the result.");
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
    // can push a full descriptor over the pack size limit.
    #[derive(serde::Serialize)]
    struct Descriptor<'a> {
        version: u8,
        game: &'a str,
        #[serde(flatten)]
        single: Option<&'a Rule>,
        #[serde(skip_serializing_if = "Option::is_none")]
        materials: Option<&'a [Rule]>,
    }
    let portable: Vec<_> = rules.iter().copied().map(texture_pack::portable).collect();
    let (version, single, materials) = match portable.as_slice() {
        [r] if r.adjustments.is_none() && r.highlights.is_none() => (1, Some(r), None),
        many => (2, None, Some(many)),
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
    if key.texture_only {
        return format!("{}×{} · {:08X} · Texture", t.width, t.height, t.crc32);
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
        if purpose == Purpose::ImportCapture {
            let game = self.game.clone();
            let (tx, rx) = mpsc::channel();
            self.importing = Some(rx);
            std::thread::spawn(move || {
                let _ =
                    tx.send(texture_pack::import_capture(&path, &game).map_err(|e| e.to_string()));
            });
            return;
        }
        if purpose == Purpose::ExportCapture {
            let Some(data) = self.captured.clone() else {
                return;
            };
            let game = self.game.clone();
            let (tx, rx) = mpsc::channel();
            self.exporting = Some(rx);
            self.message = "Exporting textures…".into();
            std::thread::spawn(move || {
                let result = texture_pack::export_capture(&path, &game, &data)
                    .map(|_| {
                        format!(
                            "Exported {} textures to {}",
                            data.originals.len(),
                            path.display()
                        )
                    })
                    .unwrap_or_else(|e| e.to_string());
                let _ = tx.send(result);
            });
            return;
        }
        let Some(key) = self.selected else { return };
        if purpose == Purpose::ExportTexture {
            self.request_pixels(input, key, Some(path));
        } else if self.can_add(key) {
            self.message = match texture_pack::replace(&mut self.images, key, &path) {
                Ok(()) => {
                    self.enlarged = None;
                    if key.texture_only && !self.rules.iter().any(|r| r.material == key) {
                        self.assign(key);
                    }
                    "Replacement added to draft. Create a pack and restart to apply.".into()
                }
                Err(e) => e,
            };
        }
    }

    fn can_add(&mut self, key: MaterialKey) -> bool {
        if self
            .rules
            .first()
            .is_some_and(|r| r.material.texture_only != key.texture_only)
        {
            self.message = "Keep texture-only and material rules in separate packs.".into();
            return false;
        }
        if self.rules.len() >= pack::MAX_RULES && !self.rules.iter().any(|r| r.material == key) {
            self.message = "Pack is full.".into();
            return false;
        }
        true
    }

    fn request_pixels(
        &mut self,
        input: Option<&Sender<InputCommand>>,
        key: MaterialKey,
        path: Option<std::path::PathBuf>,
    ) {
        let (tx, rx) = mpsc::channel();
        let cached = self
            .captured
            .as_ref()
            .and_then(|data| data.originals.get(&key.texture));
        let requested = if let Some(bytes) = cached {
            tx.send(
                key.texture
                    .decode_upload(bytes)
                    .ok_or_else(|| "Cannot decode original".into()),
            )
            .is_ok()
        } else {
            input.is_some_and(|input| {
                input
                    .send(InputCommand::ExportTexture(key.texture, tx))
                    .is_ok()
            })
        };
        if requested {
            self.pixels = Some(PixelRequest {
                key,
                export_to: path,
                reply: rx,
            });
            self.message = "Reading original texture…".into();
        } else {
            self.message = "Run the game to read a texture.".into();
        }
    }

    // Only wait on shutdown. The worker replies after the ZIP has been finalized.
    pub(crate) fn finish_export(&mut self) {
        if let Some(rx) = self.exporting.take() {
            let _ = rx.recv();
        }
    }

    pub(crate) fn poll_export(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.exporting {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                result => {
                    self.message = result.unwrap_or_else(|_| "Export interrupted.".into());
                    self.exporting = None;
                }
            }
        }
        let Some(request) = self.pixels.take() else {
            return;
        };
        let pixels = match request.reply.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err("Game session ended.".into()),
            Err(TryRecvError::Empty) => {
                self.pixels = Some(request);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                return;
            }
        };
        let key = request.key;
        self.message = pixels
            .and_then(|rgba| {
                let t = key.texture;
                let image = image::RgbaImage::from_raw(t.width, t.height, rgba)
                    .ok_or("Invalid texture size")?;
                if let Some(path) = request.export_to {
                    texture_pack::save(&path, &image)?;
                    Ok(format!("Exported {}", path.display()))
                } else {
                    texture_pack::check_budget(&self.images, key, t.width, t.height)?;
                    self.images.insert(key, image);
                    self.assign(key);
                    Ok("Original added to draft. Edit colors below.".into())
                }
            })
            .unwrap_or_else(|e| e);
    }

    pub(crate) fn cancel_pending(&mut self) {
        self.pending = None;
    }

    pub(crate) fn take_capture(&mut self, game: &str) -> bool {
        self.game == game && std::mem::take(&mut self.capture_gles2)
    }

    fn clear_samples(&mut self) {
        self.captured = None;
        self.scan = None;
        self.samples.clear();
        self.selected = None;
        self.enlarged = None;
    }

    pub(crate) fn end_capture(&mut self) {
        self.cancel_recording();
        self.clear_samples();
        self.highlight = None;
        self.cancel_pending();
        self.message.clear();
    }

    pub(crate) fn finish_tuning(&mut self, rule: Rule) {
        if let Some(target) = self.rules.iter_mut().find(|r| r.material == rule.material) {
            *target = rule;
            self.select(rule.material);
            self.message = "Updated draft. Create a graphics pack to keep your changes.".into();
        }
    }

    fn load_capture(&mut self, keys: Vec<MaterialKey>, images: Images) {
        if self.goforce && keys.iter().any(|k| !k.texture_only) {
            self.message = "GoForce 5500 needs a texture-only capture.".into();
            return;
        }
        // Import only into an empty draft. Keep every signature for shared textures.
        if !self.rules.is_empty() {
            self.message = "Create or discard the current draft first.".into();
            return;
        }
        self.effect = 0;
        self.images = images;
        for &key in &keys {
            self.assign(key);
        }
        self.select(keys[0]);
        self.message = format!(
            "Imported {} material assignments. Name the pack and choose Create graphics pack.",
            keys.len()
        );
    }

    fn assign(&mut self, material: MaterialKey) {
        if !self.can_add(material) {
            return;
        }
        let (_, color, highlights) = EFFECTS[if material.texture_only {
            0
        } else {
            self.effect
        }];
        if let Some(r) = self.rules.iter_mut().find(|r| r.material == material) {
            r.color = color;
            if r.highlights != highlights {
                r.highlights = highlights;
                r.highlight_tuning = None;
            }
        } else {
            self.rules.push(Rule {
                material,
                color,
                highlights,
                highlight_tuning: None,
                mask: None,
                adjustments: None,
            });
        }
        self.message.clear();
    }

    fn select(&mut self, key: MaterialKey) {
        self.enlarged = None;
        self.selected = Some(key);
        if let Some(rule) = self.rules.iter().find(|r| r.material == key) {
            if let Some(i) = effect_index(rule) {
                self.effect = i;
            }
        }
    }

    // Keep only the selected image at inspection size. A quick scan retains thumbnails only.
    fn show_texture(&mut self, ui: &mut egui::Ui, key: MaterialKey) {
        let png = self.images.get(&key);
        let t = key.texture;
        if !matches!(&self.enlarged, Some((k, draft, _)) if *k == key && *draft == png.is_some()) {
            let image = png.map(preview_image).or_else(|| {
                let bytes = self.captured.as_ref()?.originals.get(&t)?;
                let rgba = image::RgbaImage::from_raw(t.width, t.height, t.decode_upload(bytes)?)?;
                Some(preview_image(&rgba))
            });
            let handle = if let Some(image) = image {
                let size = [image.width() as usize, image.height() as usize];
                ui.ctx().load_texture(
                    "selected texture",
                    egui::ColorImage::from_rgba_unmultiplied(size, &image),
                    egui::TextureOptions::NEAREST,
                )
            } else if let Some((_, Some(icon))) = self.samples.iter().find(|(k, _)| *k == key) {
                icon.clone()
            } else {
                return;
            };
            self.enlarged = Some((key, png.is_some(), handle));
        }
        if let Some((_, _, handle)) = &self.enlarged {
            let size = egui::vec2(t.width as f32, t.height as f32);
            let side = ui.available_width().min(MATERIAL_PREVIEW_SIDE as f32);
            // Keep the controls aligned when switching between portrait and square images.
            let size = size * (side / size.x.max(size.y));
            ui.add_sized([side, size.y], egui::Image::new((handle.id(), size)));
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
        if self.game != *id || self.goforce != draft.goforce {
            *self = Self {
                game: id.clone(),
                goforce: draft.goforce,
                // A background export owns its snapshot and outlives the selected game.
                exporting: self.exporting.take(),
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
        if self.pixels.as_ref().is_some_and(|p| p.export_to.is_none()) {
            ui.label("Reading original texture…");
            return None;
        }
        if let Some(rx) = &self.importing {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    ui.label("Checking texture changes…");
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                    return None;
                }
                Ok(Ok((keys, images))) => self.load_capture(keys, images),
                Ok(Err(message)) => self.message = message,
                Err(TryRecvError::Disconnected) => {
                    self.message = "Texture import interrupted.".into()
                }
            }
            self.importing = None;
        }
        if self.rules.is_empty()
            && pad::button(ui, "Import edited ZIP…")
                .on_hover_text(
                    "Restore changed PNGs and their original material assignments from a capture.",
                )
                .clicked()
        {
            self.dialog = Some((Purpose::ImportCapture, String::new()));
        }
        if !draft.pack.is_empty()
            && self.rules.is_empty()
            && pad::button(ui, "Edit a copy of selected pack").clicked()
        {
            match read_rules(root, id, &draft.pack).and_then(|rules| {
                if self.goforce && !rules[0].material.texture_only {
                    return Err("GoForce 5500 needs a texture-only pack.".into());
                }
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
        if self.goforce {
            ui.weak("GoForce 5500 · PNG replacements only. Shared textures affect all matching objects.");
        }
        if let Some(input) = input {
            if draft.offers_gles2 {
                ui.weak("Shared textures can affect several objects. For GLES 2.0, enable capture before launch.");
            } else if !self.goforce {
                ui.weak("Shared textures can affect several objects.");
            }
            if self.capture(ui, input) {
                return Some(Action::ShowGame);
            }
        } else if draft.offers_gles2 {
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
        // Keep room for two sliders next to the preview, or stack the editor.
        let min_width =
            MATERIAL_PREVIEW_SIDE as f32 + 2. * (slider_size(ui).x + ui.spacing().item_spacing.x);
        let layout = if ui.available_width() >= min_width {
            egui::Layout::left_to_right(egui::Align::Min)
        } else {
            egui::Layout::top_down(egui::Align::Min)
        };
        let action = ui
            .with_layout(layout, |ui| {
                if let Some(key) = self.selected {
                    self.show_texture(ui, key);
                }
                ui.vertical(|ui| self.edit_material(ui, input, root, id))
                    .inner
            })
            .inner;
        if !self.rules.is_empty() {
            ui.separator();
            self.show_rules(ui);
        }
        action
    }

    fn edit_material(
        &mut self,
        ui: &mut egui::Ui,
        input: Option<&Sender<InputCommand>>,
        root: &Path,
        id: &str,
    ) -> Option<Action> {
        if let Some(key) = self.selected {
            ui.label(label(&key));
            let assigned = self.rules.iter().position(|r| r.material == key);
            if self.goforce {
                ui.weak("Create a pack and restart to apply replacements.");
            } else if !key.texture_only {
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
                });
            } else if let Some(i) = assigned {
                texture_colors(ui, &mut self.rules[i]);
            } else if input.is_some()
                && self.pixels.is_none()
                && pad::button(ui, "Edit original colors").clicked()
                && self.can_add(key)
            {
                self.request_pixels(input, key, None);
                return None;
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(input) = input.filter(|_| !self.goforce) {
                    if let Some(i) = assigned {
                        if pad::button(ui, "Tune material")
                            .on_hover_text("Preview the draft in play. GLES 2.0 previews use up to 256 pixels per side.")
                            .clicked()
                        {
                            let (tx, rx) = mpsc::channel();
                            let rule = self.rules[i];
                            let image = self.images.get(&key).filter(|_| key.texture_only).map(preview_image);
                            self.pending = Some((rule, rx));
                            let _ = input.send(InputCommand::TuneMaterial(Box::new((rule, image)), tx));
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
                if input.is_some()
                    && self.pixels.is_none()
                    && pad::button(ui, "Export PNG").clicked()
                {
                    self.dialog = Some((
                        Purpose::ExportTexture,
                        format!("{:08X}.png", key.texture.crc32),
                    ));
                }
                if assigned.is_some() || key.texture_only {
                    if pad::button(ui, "Replace texture…").clicked() {
                        self.dialog = Some((Purpose::ImportTexture, String::new()));
                    }
                    if let Some(image) = self.images.get(&key) {
                        ui.label(format!("{}×{} · PNG", image.width(), image.height()));
                        if pad::button(ui, "Restore original").clicked() {
                            self.images.remove(&key);
                            if key.texture_only {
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
        ui.separator();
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
        if pad::button(ui, "Discard draft").clicked() {
            self.images.clear();
            self.rules.clear();
            self.name.clear();
            self.message.clear();
        }
        None
    }

    fn show_rules(&mut self, ui: &mut egui::Ui) {
        let mut remove = None;
        let mut select = None;
        for (i, r) in self.rules.iter().enumerate() {
            let effect = if self.goforce {
                "Texture"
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
        }
    }

    pub(crate) fn cancel_recording(&mut self) {
        self.recording = None;
    }

    pub(crate) fn recording_menu_open(&self) -> bool {
        self.recording.as_ref().is_some_and(|r| r.menu_open)
    }

    pub(crate) fn open_recording_menu(&mut self) -> bool {
        let Some(rec) = &mut self.recording else {
            return false;
        };
        rec.menu_open = true;
        true
    }

    pub(crate) fn recording_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(rec) = &mut self.recording else {
            return false;
        };
        let (count, bytes, full) = {
            let data = rec.data.lock().unwrap_or_else(|e| e.into_inner());
            (data.originals.len(), data.bytes, data.full)
        };
        let mut save = full || rec.until.is_some_and(|t| Instant::now() >= t);
        let mut cancel = false;
        ui.horizontal_wrapped(|ui| {
            let secs = rec.start.elapsed().as_secs();
            ui.label(format!(
                "Recording textures  {:02}:{:02}  ·  {}  ·  {:.1} / {} MiB",
                secs / 60,
                secs % 60,
                count,
                bytes as f32 / 1048576.,
                pack::CAPTURE_BUDGET / (1024 * 1024)
            ));
            let mut buttons = |ui: &mut egui::Ui| {
                save |= pad::button(ui, "Save").clicked();
                cancel = pad::button(ui, "Cancel").clicked();
            };
            if rec.menu_open {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                    rec.menu_open = false;
                    if let Some(id) = ui.memory(|m| m.focused()) {
                        ui.memory_mut(|m| m.surrender_focus(id));
                    }
                } else {
                    pad::page_scope(ui, "texture_capture_actions", buttons);
                }
            } else {
                buttons(ui);
                ui.weak("Menu / Start: capture actions");
            }
        });
        if !save && !cancel {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            return false;
        }
        let rec = self.recording.take().unwrap();
        if cancel {
            return true;
        }
        let data = std::mem::take(&mut *rec.data.lock().unwrap_or_else(|e| e.into_inner()));
        if data.originals.is_empty() {
            self.message = "No eligible textures in this scene.".into();
            return true;
        }
        self.clear_samples();
        let (tx, rx) = mpsc::channel();
        for &key in &data.materials {
            let _ = tx.send(Sample::captured(key, data.originals[&key.texture].clone()));
        }
        self.scan = Some(rx);
        self.message = if data.full {
            "Capture limit reached. Saved a partial set."
        } else {
            "Select a thumbnail to edit or export all originals."
        }
        .into();
        self.captured = Some(Arc::new(data));
        true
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
        let start = ui
            .horizontal_wrapped(|ui| {
                pad::ComboBox::from_id_source("capture_time")
                    .selected_text(DURATIONS[self.duration].0)
                    .show_ui(ui, |ui| {
                        for (i, (label, _)) in DURATIONS.iter().enumerate() {
                            pad::selectable_value(ui, &mut self.duration, i, *label);
                        }
                    });
                let start = pad::button(
                    ui,
                    if self.duration == 0 && !self.goforce {
                        "Capture materials"
                    } else {
                        "Capture textures"
                    },
                )
                .clicked();
                if let Some(data) = &self.captured {
                    ui.label(format!("{} textures", data.originals.len()));
                    if self.exporting.is_none() && pad::button(ui, "Export all…").clicked() {
                        self.dialog = Some((Purpose::ExportCapture, "Textures.zip".into()));
                    }
                }
                start
            })
            .inner;
        if start {
            if self.duration != 0 {
                let start = Instant::now();
                let secs = DURATIONS[self.duration].1;
                let until = (secs != 0).then(|| start + Duration::from_secs(secs));
                let data = Arc::default();
                let sink = pack::CaptureSink::new(&data, until);
                if input.send(InputCommand::RecordTextures(sink)).is_ok() {
                    self.recording = Some(Recording {
                        start,
                        until,
                        data,
                        menu_open: false,
                    });
                    return true;
                }
                self.message = "Game session ended.".into();
                return false;
            }
            self.clear_samples();
            let (tx, rx) = mpsc::channel();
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
                            self.message = "No eligible textures in this scene.".into();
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
            ui.separator();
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
        let edited = create(root, "demo", "Edited", &editor.rules, &editor.images).unwrap();
        let rules = read_rules(root, "demo", &edited).unwrap();
        assert_eq!(rules[0].color, EFFECTS[0].1);
        let baked = texture_pack::read(&root.join("shaders").join(edited), &rules).unwrap();
        assert_eq!(baked[&key].get_pixel(0, 0).0, [3, 2, 1, 200]);
        assert_eq!(editor.images[&key], pixels);
    }

    #[test]
    fn preview_is_bounded_and_leaves_the_draft_intact() {
        for (size, expected) in [
            ((128, 64), (128, 64)),
            ((1024, 256), (256, 64)),
            ((1, 2048), (1, 256)),
        ] {
            let source = image::RgbaImage::from_pixel(size.0, size.1, image::Rgba([1, 2, 3, 111]));
            let mut preview = preview_image(&source);
            assert_eq!(preview.dimensions(), expected);
            assert_eq!(preview.get_pixel(0, 0), source.get_pixel(0, 0));
            preview.as_mut()[0] = 200;
            assert_eq!(source.as_raw()[0], 1);
            assert_eq!(source.dimensions(), size);
        }
    }

    fn draft(id: &str) -> super::super::Draft {
        super::super::Draft {
            goforce: false,
            supports_packs: true,
            offers_gles2: true,
            id: id.into(),
            shader: String::new(),
            pack: String::new(),
            values: Default::default(),
        }
    }

    #[test]
    fn goforce_offers_png_tools_without_material_controls() {
        let mut draft = draft("");
        draft.goforce = true;
        draft.offers_gles2 = false;
        let mut editor = Inspector {
            goforce: true,
            ..Default::default()
        };
        let key = pack::parse(include_bytes!(
            "../../../examples/shaders/ChicaneBlue.phgfx"
        ))
        .unwrap()
        .rules()[0]
            .material;
        editor.load_capture(vec![key], Images::new());
        assert!(editor.rules.is_empty());
        let key = MaterialKey::programmable(key.texture);
        editor.load_capture(
            vec![key],
            Images::from([(key, image::RgbaImage::new(4, 4))]),
        );
        let (tx, _rx) = mpsc::channel();
        let output = egui::Context::default().run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, Some(&tx), Path::new("."), &draft);
            });
        });
        let visible = |label: &str| {
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
        };
        for label in ["Export PNG", "Replace texture…", "Capture textures"] {
            assert!(visible(label), "{label}");
        }
        for label in [
            "Highlight (4 s)",
            "Tune material",
            "Assign effect",
            "Reset colors",
        ] {
            assert!(!visible(label), "{label}");
        }
    }

    #[test]
    fn texture_controls_reflow_without_editing_the_draft() {
        let mut rule = pack::parse(include_bytes!(
            "../../../examples/shaders/ChicaneBlue.phgfx"
        ))
        .unwrap()
        .rules()[0];
        rule.material = MaterialKey::programmable(rule.material.texture);
        rule.material.texture.width = 64;
        rule.material.texture.height = 128;
        (_, rule.color, rule.highlights) = EFFECTS[9];
        let mut editor = Inspector::default();
        editor.rules.push(rule);
        editor
            .images
            .insert(rule.material, image::RgbaImage::new(64, 128));
        editor.select(rule.material);
        let draft = draft("");
        for (width, beside) in [(300., false), (540., false), (610., true), (844., true)] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 800.),
                )),
                ..Default::default()
            };
            let output = egui::Context::default().run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let available = ui.available_width();
                    editor.show(ui, None, Path::new("."), &draft);
                    assert!(
                        ui.min_rect().width() <= available + 1.,
                        "{width}: {:?}",
                        ui.min_rect()
                    );
                });
            });
            let title = label(&rule.material);
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == title => Some(t.pos),
                    _ => None,
                })
                .unwrap();
            assert_eq!(pos.x >= MATERIAL_PREVIEW_SIDE as f32, beside, "{width}");
            assert_eq!(editor.rules, [rule]);
        }
    }

    #[test]
    fn capture_actions_return_to_play_without_discarding_or_saving() {
        let ctx = egui::Context::default();
        let mut editor = Inspector::default();
        assert!(!editor.open_recording_menu());
        editor.recording = Some(Recording {
            start: Instant::now(),
            until: None,
            data: Arc::default(),
            menu_open: false,
        });
        assert!(editor.open_recording_menu());
        let mut nav = pad::Navigation::default();
        for control in ["", "DPadDown", "Escape"] {
            if !control.is_empty() {
                nav.press(control);
                nav.release(control);
            }
            let mut raw = egui::RawInput::default();
            nav.prepare_input(&ctx, &mut raw, true);
            let _ = ctx.run(raw, |ctx| {
                pad::begin_frame(ctx);
                egui::CentralPanel::default().show(ctx, |ui| assert!(!editor.recording_bar(ui)));
                nav.show(ctx);
            });
        }
        assert!(!editor.recording_menu_open());
        assert!(editor.recording.is_some());
        assert!(ctx.memory(|m| m.focused()).is_none());
    }
    #[test]
    fn timed_capture_returns_to_inspector_and_edits_without_live_pixels() {
        let ctx = egui::Context::default();
        let mut editor = Inspector::default();
        let data = Arc::default();
        let sink = pack::CaptureSink::new(&data, None);
        let rgba = [4, 3, 2, 128];
        let key = MaterialKey::programmable(pack::TextureKey::from_bytes(1, 1, 0x1908, &rgba));
        sink.record(key, 4, || Arc::from(rgba));
        editor.recording = Some(Recording {
            menu_open: false,
            start: Instant::now(),
            until: Some(Instant::now()),
            data,
        });
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(editor.recording_bar(ui));
            });
        });
        assert!(sink.expired());
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show_texture(ui, key);
                let original = editor.enlarged.as_ref().unwrap().2.id();
                editor.show_texture(ui, key);
                assert_eq!(editor.enlarged.as_ref().unwrap().2.id(), original);
                editor.images.insert(key, image::RgbaImage::new(2, 2));
                editor.show_texture(ui, key);
                assert_eq!(editor.enlarged.as_ref().unwrap().2.size(), [2, 2]);
                editor.images.clear();
                editor.show_texture(ui, key);
                assert_eq!(editor.enlarged.as_ref().unwrap().2.size(), [1, 1]);
            });
        });
        editor.request_pixels(None, key, None);
        editor.poll_export(&ctx);
        assert_eq!(editor.images[&key].as_raw(), &rgba);
        editor.end_capture();
        assert!(editor.captured.is_none());
        assert!(editor.enlarged.is_none());
    }

    #[test]
    fn capture_export_survives_switching_games() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("capture.zip");
        let ctx = egui::Context::default();
        let mut editor = Inspector {
            game: "first".into(),
            ..Default::default()
        };
        let rgba = [4, 3, 2, 128];
        let key = MaterialKey::programmable(pack::TextureKey::from_bytes(1, 1, 0x1908, &rgba));
        let mut data = pack::Captured::default();
        data.materials.push(key);
        data.originals.insert(key.texture, Arc::from(rgba));
        editor.captured = Some(Arc::new(data));
        editor.texture_file(Purpose::ExportCapture, path.clone(), None);
        let draft = draft("second");
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, None, home.path(), &draft);
            });
        });
        assert!(editor.captured.is_none());
        assert!(editor.exporting.is_some());
        editor.finish_export();
        assert!(texture_pack::import_capture(&path, "first")
            .unwrap_err()
            .to_string()
            .contains("No modified"));
    }

    #[test]
    fn captured_texture_colors_are_baked_once_per_entry() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let root = home.path();
        let mut editor = Inspector::default();
        let (tx, rx) = mpsc::channel();
        for n in [32, 192] {
            let rgba = [n, n, n, 123];
            let key = MaterialKey::programmable(pack::TextureKey::from_bytes(1, 1, 0x1908, &rgba));
            editor.request_pixels(Some(&tx), key, None);
            let InputCommand::ExportTexture(t, reply) = rx.recv().unwrap() else {
                panic!()
            };
            assert_eq!(t, key.texture);
            reply.send(Ok(rgba.to_vec())).unwrap();
            editor.poll_export(&egui::Context::default());
        }
        let first = editor.rules[0].material;
        let second = editor.rules[1].material;
        editor.rules[0].adjustments = Some([0., 1., 1., 0., 1., 2., 0., 1.]);
        editor.rules[1].highlights = Some([1., 0., 0., 0.2]);
        editor.rules[1].highlight_tuning = Some([2., 0.4]);
        let name = create(root, "demo", "Colors", &editor.rules, &editor.images).unwrap();
        let zip = root.join("export.zip");
        pocket_session::shader_archive::export_item(root, &name, &zip).unwrap();
        let copy = pocket_session::shader_archive::import_zip(other.path(), &zip).unwrap();
        let rules = read_rules(other.path(), "demo", &copy).unwrap();
        assert_eq!(rules.len(), 2);
        assert!(rules.iter().all(|r| texture_pack::portable(*r) == *r));
        let images = texture_pack::read(&other.path().join("shaders").join(copy), &rules).unwrap();
        assert_eq!(images[&first].as_raw(), &[64, 0, 32, 123]);
        assert_eq!(images[&second].as_raw(), &[255, 192, 192, 123]);
        assert_eq!(editor.images[&first].as_raw(), &[32, 32, 32, 123]);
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
                material.env = pocket_gles::raster::TexEnvMode::Combine(Default::default());
                material.texture.crc32 = 2_985_212_054 + i as u32;
                Rule {
                    material,
                    color,
                    highlights,
                    mask: None,
                    adjustments: Some([-0.12, 1.12, 1.32, -125., 0.95, 1.08, 1.13, 1.32]),
                    highlight_tuning: Some([3.15, 0.23]),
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
