//! A standalone presenter. The game, captures and FPS counters never see the sample.
use crate::{controller_ui, reconstruction::Reconstruction, runner::FrameSnapshot};
use eframe::{egui, glow};
use pocket_library::{shader_preset::Values, RotationPref};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const SAMPLE: &[u8] = include_bytes!("../../shared-assets/shaders/preview.png");

fn sample() -> Result<FrameSnapshot, String> {
    let image = image::load_from_memory(SAMPLE)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Ok(FrameSnapshot {
        image_id: FrameSnapshot::next_image_id(),
        presentation_stats: Default::default(),
        width,
        height,
        texture_width: width,
        texture_height: height,
        rgba: image.into_raw(),
        rgb565: None,
        text_input: false,
        shared: None,
        deferred: None,
        backlight: 11,
    })
}

struct Frozen {
    frame: FrameSnapshot,
    rotation: RotationPref,
}

impl Frozen {
    fn capture((frame, rotation): (&FrameSnapshot, RotationPref)) -> Option<Arc<Self>> {
        if frame.width == 0
            || frame.height == 0
            || frame.texture_width == 0
            || frame.texture_height == 0
        {
            return None;
        }
        let mut frame = frame.cpu_only().ok()?;
        frame.presentation_stats = Default::default();
        Some(Arc::new(Self { frame, rotation }))
    }
}

struct Selection {
    frozen: Option<Arc<Frozen>>,
    root: PathBuf,
    name: String,
    filter: i32,
    values: Values,
}

#[derive(Default)]
struct State {
    renderer: Option<Reconstruction>,
    selection: Option<Arc<Selection>>,
    error: Option<String>,
}

impl State {
    fn destroy(&mut self, gl: &glow::Context) {
        if let Some(mut renderer) = self.renderer.take() {
            renderer.destroy(gl);
        }
        self.selection = None;
        self.error = None;
    }

    fn draw(
        &mut self,
        gl: &glow::Context,
        selection: &Arc<Selection>,
        original: bool,
    ) -> Result<(), String> {
        if self
            .selection
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, selection))
        {
            if self.selection.as_ref().is_some_and(|old| {
                old.filter != selection.filter
                    || old.name != selection.name
                    || old.root != selection.root
            }) {
                // A failed candidate must never display a different shader under its name.
                self.destroy(gl);
            }
            self.selection = Some(selection.clone());
            self.error = None;
            if self.renderer.is_none() {
                let frame = match &selection.frozen {
                    Some(game) => &game.frame,
                    None => &sample()?,
                };
                let mut renderer = Reconstruction::new(gl, None, Default::default(), false)?;
                renderer.queue(frame, selection.filter);
                self.renderer = Some(renderer);
            }
            if let Some(renderer) = &mut self.renderer {
                renderer
                    .external
                    .select(&selection.root, &selection.name, &selection.values);
            }
        }
        if let Some(renderer) = &mut self.renderer {
            let rotation = selection
                .frozen
                .as_ref()
                .map_or(RotationPref::None, |game| game.rotation);
            renderer.paint_image(
                gl,
                crate::app::rotation_transform(rotation),
                selection.filter,
                original,
            );
            if let Some(message) = renderer.external.take_notice() {
                if renderer.external.depth_location().is_some() {
                    return Err(
                        "Depth unavailable in preview. Showing the game filter only.".into(),
                    );
                }
                if !renderer.external.is_active() {
                    return Err(message);
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Preview {
    open: bool,
    original: bool,
    selection: Option<Arc<Selection>>,
    state: Arc<Mutex<State>>,
}

impl Preview {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        name: &str,
        values: &Values,
        filter: i32,
        game: Option<(&FrameSnapshot, RotationPref)>,
    ) {
        if name.is_empty()
            || (game.is_none() && self.selection.as_ref().is_some_and(|s| s.frozen.is_some()))
        {
            self.close(ui.ctx());
            return;
        }
        controller_ui::checkbox(ui, &mut self.open, "Preview shader");
        if !self.open {
            self.close(ui.ctx());
            return;
        }
        let reset = self
            .selection
            .as_ref()
            .is_none_or(|old| old.name != name || old.filter != filter || old.root != root);
        if reset {
            self.original = false;
        }
        controller_ui::checkbox(ui, &mut self.original, "Show without shader");
        // Freeze once. Shader and slider changes must compare the same source.
        let frozen = match &self.selection {
            Some(old) => old.frozen.clone(),
            None => game.and_then(Frozen::capture),
        };
        let aspect = frozen.as_ref().map_or(4. / 3., |game| {
            let ratio = game.frame.width as f32 / game.frame.height as f32;
            if game.rotation.is_quarter_turn() {
                ratio.recip()
            } else {
                ratio
            }
        });
        let width = ui.available_width().clamp(1., 480.).min(360. * aspect);
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(width, width / aspect), egui::Sense::hover());
        if reset
            || self
                .selection
                .as_ref()
                .is_none_or(|old| old.values != *values)
        {
            self.selection = Some(Arc::new(Selection {
                frozen,
                root: root.to_owned(),
                name: name.to_owned(),
                values: values.clone(),
                filter,
            }));
        } else if let Some(error) = &self.state.lock().unwrap_or_else(|e| e.into_inner()).error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if !ui.is_rect_visible(rect) {
            return;
        }
        let Some(selection) = self.selection.clone() else {
            return;
        };
        let original = self.original;
        let state = self.state.clone();
        let ctx = ui.ctx().clone();
        ui.painter().add(egui::PaintCallback {
            rect,
            callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |_, painter| {
                let gl = painter.gl();
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(message) = state.draw(gl, &selection, original) {
                    state.error = Some(message);
                    ctx.request_repaint();
                }
            })),
        });
    }

    pub fn close(&mut self, ctx: &egui::Context) {
        self.open = false;
        if self.selection.take().is_none() {
            return;
        }
        let state = self.state.clone();
        // Like session cleanup, deletion needs the paint thread's current context.
        ctx.layer_painter(egui::LayerId::background())
            .add(egui::PaintCallback {
                rect: ctx.screen_rect(),
                callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |_, painter| {
                    state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .destroy(painter.gl());
                })),
            });
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .destroy(gl);
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn check_comparison(gl: &glow::Context) {
    use glow::HasContext;
    let read = || unsafe {
        let mut pixels = vec![0; 320 * 240 * 4];
        gl.read_pixels(
            0,
            0,
            320,
            240,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(&mut pixels),
        );
        assert_eq!(gl.get_error(), glow::NO_ERROR);
        pixels
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/shaders");
    for path in ["PocketLCD.glsl", "Retro/DetailColor.glslp"] {
        crate::shader_library::install(root, &examples.join(path)).unwrap();
    }
    let selection = |name: &str, values| {
        Arc::new(Selection {
            frozen: None,
            root: root.into(),
            name: name.into(),
            values,
            filter: 1,
        })
    };
    let mut state = State::default();
    let lcd = selection("PocketLCD.glsl", Values::new());
    state.draw(gl, &lcd, true).unwrap();
    let plain = read();
    state.draw(gl, &lcd, false).unwrap();
    assert!(read() != plain);
    let preset = selection("DetailColor.glslp", Values::new());
    state.draw(gl, &preset, false).unwrap();
    let enhanced = read();
    assert!(enhanced != plain);
    state.draw(gl, &preset, true).unwrap();
    assert!(read() == plain);
    state.draw(gl, &preset, false).unwrap();
    assert!(read() == enhanced);
    // Below 0.5, the preset falls back to its default saturation.
    let invalid = selection(
        "DetailColor.glslp",
        Values::from([("SATURATION".into(), 0.into())]),
    );
    state.draw(gl, &invalid, false).unwrap();
    assert!(read() == enhanced);
    let changed = selection(
        "DetailColor.glslp",
        Values::from([(
            "SATURATION".into(),
            serde_json::Number::from_f64(0.5).unwrap(),
        )]),
    );
    state.draw(gl, &changed, true).unwrap();
    assert!(read() == plain);
    state.draw(gl, &changed, false).unwrap();
    assert!(read() != enhanced);
    let missing = selection("Missing.glsl", Values::new());
    assert!(state.draw(gl, &missing, false).is_err());
    assert!(read() == plain);
    state.destroy(gl);
    assert!(state.renderer.is_none());

    // Freeze before changing the source. Neither shader selection nor bypass may
    // replace this image with the next game frame or the demonstration scene.
    let mut game = sample().unwrap();
    game.rgba.fill(128);
    let mut live = selection("PocketLCD.glsl", Values::new());
    Arc::get_mut(&mut live).unwrap().frozen = Frozen::capture((&game, RotationPref::Cw90));
    game.rgba.clear();
    assert!(Frozen::capture((&game, RotationPref::None)).is_none());
    state.draw(gl, &live, true).unwrap();
    let frozen = read();
    assert!(frozen.chunks_exact(4).all(|p| p[0] == 128));
    state.draw(gl, &live, false).unwrap();
    assert!(read() != frozen);
    state.draw(gl, &live, true).unwrap();
    assert!(read() == frozen);
    state.destroy(gl);
}
