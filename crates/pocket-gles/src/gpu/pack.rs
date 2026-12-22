//! Declarative material edits for one game session. No GLSL or paths supplied by the file.
use super::Renderer;
pub use super::{
    material::{CaptureSink, Captured, Sample},
    MaterialKey, TextureKey,
};
use std::cell::RefCell;

pub const MAX_RULES: usize = 512;
// Leave room for full GLES 1.1 combiner state and tuned colors on every rule.
pub const LIMIT: usize = MAX_RULES * 768;
pub const MAX_CAPTURE_MATERIALS: usize = 2048;
pub const MAX_IMAGE_SIDE: u32 = 2048;
pub const CAPTURE_BUDGET: usize = 64 * 1024 * 1024;
pub const IMAGE_BUDGET: usize = 128 * 1024 * 1024;
pub const MAX_BOOST: f32 = 5.;
pub const MAX_THRESHOLD: f32 = 0.95;

// Order is part of the portable pack format. (label, minimum, maximum, default, step)
pub const CONTROLS: [(&str, f32, f32, f32, f32); 8] = [
    ("Brightness", -0.5, 0.5, 0., 0.01),
    ("Contrast", 0., 2., 1., 0.01),
    ("Saturation", 0., 2., 1., 0.01),
    ("Hue", -180., 180., 0., 1.),
    ("Intensity", 0., 1., 1., 0.01),
    ("Red", 0., 2., 1., 0.01),
    ("Green", 0., 2., 1., 0.01),
    ("Blue", 0., 2., 1., 0.01),
];
pub type Adjustments = [f32; CONTROLS.len()];

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub material: MaterialKey,
    pub color: [[f32; 3]; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adjustments: Option<Adjustments>,
    /// Additive RGB at peak luminance, followed by the onset threshold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlights: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_tuning: Option<[f32; 2]>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    version: u8,
    game: String,
    material: Option<MaterialKey>,
    color: Option<[[f32; 3]; 3]>,
    mask: Option<[f32; 4]>,
    materials: Option<Vec<Rule>>,
}

pub struct Pack {
    pub game: String,
    rules: Vec<Rule>,
    images: Vec<(usize, super::Texture)>,
}

// Count every level, including the 1-pixel tail of rectangular images.
pub fn image_bytes(key: TextureKey, mut w: u32, mut h: u32) -> Result<usize, String> {
    if w == 0
        || h == 0
        || w > MAX_IMAGE_SIDE
        || h > MAX_IMAGE_SIDE
        || ![1, 2, 4]
            .into_iter()
            .any(|n| key.width.checked_mul(n) == Some(w) && key.height.checked_mul(n) == Some(h))
    {
        return Err(format!(
            "Use a PNG at 1×, 2× or 4× the original size, up to {MAX_IMAGE_SIDE} per side."
        ));
    }
    let mut total = 0;
    loop {
        total += (w * h * 4) as usize;
        if w == 1 && h == 1 {
            return Ok(total);
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
}

impl Pack {
    pub fn replace_texture(
        &mut self,
        index: usize,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
    ) -> Result<(), String> {
        let rule = self.rules.get(index).ok_or("Unknown material")?;
        let mut bytes = image_bytes(rule.material.texture, w, h)?;
        for (i, t) in &self.images {
            if *i == index {
                return Err("Duplicate replacement".into());
            }
            bytes += image_bytes(self.rules[*i].material.texture, t.width, t.height)?;
        }
        if bytes > IMAGE_BUDGET || rgba.len() != (w * h * 4) as usize {
            return Err("Invalid pixels or texture budget exceeded".into());
        }
        let mut texture = super::Texture::default();
        texture.generate_mipmap = true;
        texture.set_level(0, w, h, rgba);
        self.images.push((index, texture));
        Ok(())
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    fn install(&self, renderer: &mut Renderer) -> Result<(), String> {
        if self.images.is_empty() && self.rules.len() == 1 && self.rules[0].highlights.is_none() {
            let rule = &self.rules[0];
            return renderer.set_draw_override(None, Some(&rule.expression()), Some(rule.material));
        }
        Self::install_uniforms(&self.rules, renderer, false, &self.images)
    }

    fn install_uniforms(
        rules: &[Rule],
        renderer: &mut Renderer,
        tuning: bool,
        images: &[(usize, super::Texture)],
    ) -> Result<(), String> {
        // All materials share one program. Omit mask math entirely for unmasked packs.
        let mask = if rules.iter().any(|r| r.mask.is_some()) {
            "if (edits[3].w > 0.0) return mix(rgb, c, smoothstep(0.0, edits[3].w, dot(rgb, edits[3].xyz)));"
        } else {
            ""
        };
        // A fourth coefficient carries the constant brightness/contrast offset.
        let transform = if tuning || rules.iter().any(|r| r.adjustments.is_some()) {
            "vec4 v = vec4(rgb,1.0); vec3 c = vec3(dot(v,edits[0]),dot(v,edits[1]),dot(v,edits[2]));"
        } else {
            "vec3 c = vec3(dot(rgb,edits[0].xyz),dot(rgb,edits[1].xyz),dot(rgb,edits[2].xyz));"
        };
        // A single luminance curve for the whole pack, omitted from legacy programs.
        let highlights = if rules.iter().any(|r| r.highlights.is_some()) {
            "c += edits[4].rgb * smoothstep(edits[4].w, 1.0, dot(rgb, vec3(0.213, 0.715, 0.072)));"
        } else {
            ""
        };
        let count = if !highlights.is_empty() {
            5
        } else if !mask.is_empty() {
            4
        } else {
            3
        };
        let fragment = format!(
            "#define POCKET_SURFACE_RGB pocketRGB\n
            uniform vec4 edits[{count}];
            vec3 pocketRGB(vec3 rgb) {{
                {transform}
                {highlights}
                {mask}
                return c;
            }}
            {}",
            super::FRAGMENT
        );
        renderer.host.make_current()?;
        let program =
            unsafe { renderer.compile_draw_variant(super::VERTEX, &fragment, &["edits[0]"])? };
        let mut filter = super::material::Multi::new(rules, program.1["edits[0]"], count);
        if !images.is_empty() {
            filter.images.resize(rules.len(), None);
            for (i, image) in images {
                match renderer.upload_replacement(image) {
                    Ok(id) => filter.images[*i] = Some((rules[*i].material.unit, id)),
                    Err(e) => log::warn!("Using original texture for material {}: {e}", i + 1),
                }
            }
        }
        renderer.replace_override(Some(Box::new(super::DrawOverride {
            program,
            material: super::Selection::Many(Box::new(filter)),
        })));
        Ok(())
    }
}

pub type LiveControl = std::sync::mpsc::Sender<Option<Rule>>;
pub(super) enum Preview {
    Highlight(std::time::Instant),
    Tune {
        updates: std::sync::mpsc::Receiver<Option<Rule>>,
        original: bool,
    },
}

impl Renderer {
    // Separate sampler storage. Never put replacement bytes into the guest cache.
    fn upload_replacement(&self, image: &super::Texture) -> Result<u32, String> {
        use super::*;
        if !self.full_npot && !(image.width.is_power_of_two() && image.height.is_power_of_two()) {
            return Err("NPOT texture unsupported".into());
        }
        unsafe {
            check_native_error(&self.gl)?;
            let mut id = 0;
            (self.gl.GenTextures)(1, &mut id);
            if id == 0 {
                return Err("Texture allocation failed".into());
            }
            (self.gl.BindTexture)(GL_TEXTURE_2D, id);
            (self.gl.PixelStorei)(0x0cf5, 1);
            let result = upload_texture(
                &self.gl,
                &self.compressed_formats,
                image,
                true,
                self.native_max_level,
            )
            .and_then(|_| check_native_error(&self.gl));
            if let Err(e) = result {
                (self.gl.DeleteTextures)(1, &id);
                return Err(e);
            }
            Ok(id)
        }
    }

    pub(crate) fn original_pixels(
        &self,
        textures: &super::HashMap<u32, super::Texture>,
        key: TextureKey,
    ) -> Result<Vec<u8>, String> {
        for (&name, tex) in textures {
            if self.attachments.resident.contains(&name)
                || tex.gpu_copy.is_some()
                || tex.sampling_size() != (key.width, key.height)
                || TextureKey::from_texture(tex) != Some(key)
            {
                continue;
            }
            if let Some(pixels) = tex.rgba_level(tex.base_level) {
                return Ok(pixels.into_owned());
            }
        }
        Err("Original texture unavailable. Capture again in the same scene.".into())
    }

    pub fn tune_material(&mut self, rule: Rule) -> Result<LiveControl, String> {
        if self.draw_override.is_some() && self.preview.is_none() {
            return Err("Disable the graphics pack and restart before tuning.".into());
        }
        if self.goforce_5500 {
            return Err("GoForce 5500 supports texture replacement only.".into());
        }
        Pack::install_uniforms(&[rule], self, true, &[])?;
        let (control, updates) = std::sync::mpsc::channel();
        self.preview = Some(Preview::Tune {
            updates,
            original: false,
        });
        Ok(control)
    }

    // Only temporary overrides poll here. Dropping the tuner closes its channel,
    // including on navigation or cancellation. Original bypasses the edit entirely.
    pub(super) fn poll_preview(&mut self) -> Result<bool, String> {
        use std::sync::mpsc::TryRecvError;
        match &mut self.preview {
            None => return Ok(false),
            Some(Preview::Highlight(until)) if std::time::Instant::now() < *until => {
                return Ok(false)
            }
            Some(Preview::Highlight(_)) => {}
            Some(Preview::Tune { updates, original }) => loop {
                match updates.try_recv() {
                    Ok(None) => *original = true,
                    Ok(Some(rule)) => {
                        *original = false;
                        if let Some(super::Selection::Many(m)) =
                            self.draw_override.as_mut().map(|d| &mut d.material)
                        {
                            m.update_preview(rule);
                        }
                    }
                    Err(TryRecvError::Empty) => return Ok(*original),
                    Err(TryRecvError::Disconnected) => break,
                }
            },
        }
        self.set_draw_override(None, None, None)?;
        Ok(false)
    }

    pub fn scan_materials(&mut self, output: std::sync::mpsc::Sender<Sample>) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
        self.start_scan(super::material::Destination::Quick(until, output));
    }

    pub fn record_textures(&mut self, sink: CaptureSink) {
        self.start_scan(super::material::Destination::Extended(sink));
    }

    fn start_scan(&mut self, output: super::material::Destination) {
        self.material_scan = Some(Box::new(super::material::Scan {
            texture_only: self.goforce_5500,
            output,
            keys: Default::default(),
            textures: Default::default(),
        }));
    }

    /// Never replace an active game pack for a preview.
    pub fn highlight_material(&mut self, key: MaterialKey) -> Result<(), String> {
        if self.draw_override.is_some() && self.preview.is_none() {
            return Err("Disable the graphics pack and restart before highlighting.".into());
        }
        self.set_draw_override(None, Some("vec3(1.,0.,1.)"), Some(key))?;
        self.preview = Some(Preview::Highlight(
            std::time::Instant::now() + std::time::Duration::from_secs(4),
        ));
        Ok(())
    }
}

pub fn parse(bytes: &[u8]) -> Result<Pack, String> {
    if bytes.len() > LIMIT {
        return Err(format!("Graphics pack exceeds {} KiB", LIMIT / 1024));
    }
    let d: Descriptor = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let rules = match (d.version, d.material, d.color, d.mask, d.materials) {
        (1, Some(material), Some(color), mask, None) => vec![Rule {
            material,
            color,
            mask,
            adjustments: None,
            highlights: None,
            highlight_tuning: None,
        }],
        (2, None, None, None, Some(rules)) => rules,
        _ => return Err("Invalid graphics pack version or fields".into()),
    };
    if d.game.trim().is_empty() || !(1..=MAX_RULES).contains(&rules.len()) {
        return Err(format!("Specify a game and 1–{MAX_RULES} materials"));
    }
    let mut seen = std::collections::HashSet::with_capacity(rules.len());
    for (i, rule) in rules.iter().enumerate() {
        let k = rule.material;
        if k.texture_only != rules[0].material.texture_only
            || (k.texture_only
                && (k != MaterialKey::programmable(k.texture)
                    || rule.color != [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]
                    || rule.mask.is_some()
                    || rule.adjustments.is_some()
                    || rule.highlights.is_some()))
        {
            return Err("Texture-only packs require unmodified rules. Keep material effects in a separate pack.".into());
        }
        if k.unit >= 4
            || k.texture.width == 0
            || k.texture.height == 0
            || !rule
                .color
                .iter()
                .flatten()
                .chain(rule.mask.iter().flatten())
                .all(|v| (-8.0..=8.0).contains(v))
            || rule.adjustments.is_some_and(|values| {
                values
                    .into_iter()
                    .zip(CONTROLS)
                    .any(|(v, (_, lo, hi, _, _))| !(lo..=hi).contains(&v))
            })
            || rule.highlights.is_some_and(|h| {
                !h[..3].iter().all(|v| (0.0..=1.0).contains(v))
                    || !(0.0..=MAX_THRESHOLD).contains(&h[3])
            })
            || rule.highlight_tuning.is_some_and(|[gain, threshold]| {
                rule.highlights.is_none()
                    || !(0.0..=MAX_BOOST).contains(&gain)
                    || !(0.0..=MAX_THRESHOLD).contains(&threshold)
            })
            || rule.mask.is_some_and(|m| m[3] < 0.001)
        {
            return Err(format!("Invalid graphics pack material {}", i + 1));
        }
        if !seen.insert(k) {
            return Err(format!("Duplicate material {}", i + 1));
        }
    }
    Ok(Pack {
        game: d.game,
        images: Vec::new(),
        rules,
    })
}

impl Rule {
    // Fold hue rotation, saturation, contrast around mid-grey and RGB gains into
    // the base matrix once. Intensity blends the complete edit with the input.
    pub(super) fn rows(&self) -> [[f32; 4]; 5] {
        let [a, b, c] = self.color.map(|[x, y, z]| [x, y, z, 0.]);
        let mut rows = [
            a,
            b,
            c,
            self.mask.unwrap_or_default(),
            self.highlights.unwrap_or_default(),
        ];
        if let Some([gain, threshold]) = self.highlight_tuning {
            for channel in &mut rows[4][..3] {
                *channel *= gain;
            }
            rows[4][3] = threshold;
        }
        let Some([brightness, contrast, sat, hue, mix, r, g, b]) = self.adjustments else {
            return rows;
        };
        let (sin, cos) = hue.to_radians().sin_cos();
        // SVG hueRotate coefficients. At zero degrees this is the identity.
        let luma = [0.213, 0.715, 0.072];
        let axis = [
            [-0.213, -0.715, 0.928],
            [0.143, 0.140, -0.283],
            [-0.787, 0.715, 0.072],
        ];
        for (i, gain) in [r, g, b].into_iter().enumerate() {
            for j in 0..3 {
                let mut value = 0.;
                for k in 0..3 {
                    let rotation = if i == k { cos } else { 0. };
                    let weight = luma[k] * (1. - sat * cos) + sat * (rotation + sin * axis[i][k]);
                    value += weight * self.color[k][j];
                }
                rows[i][j] = mix * gain * contrast * value + if i == j { 1. - mix } else { 0. };
            }
            rows[4][i] *= mix;
            rows[i][3] = mix * gain * (brightness + 0.5 * (1. - contrast));
        }
        rows
    }

    /// Bake a color finish into a static GLES 2.0 image at authoring time.
    /// Use the same affine transform and luminance curve as pocketRGB.
    pub fn bake_rgb(&self, rgba: &mut [u8]) {
        let [red, green, blue, _, light] = self.rows();
        for pixel in rgba.chunks_exact_mut(4) {
            let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|c| c as f32 / 255.);
            let dot = |row: [f32; 4]| r * row[0] + g * row[1] + b * row[2] + row[3];
            let t = ((dot([0.213, 0.715, 0.072, 0.]) - light[3]) / (1. - light[3])).clamp(0., 1.);
            let glow = t * t * (3. - 2. * t);
            for (i, row) in [red, green, blue].into_iter().enumerate() {
                pixel[i] = ((dot(row) + glow * light[i]) * 255.).round() as u8;
            }
        }
    }

    fn expression(&self) -> String {
        let dot = |[r, g, b, offset]: [f32; 4]| {
            let mut value = format!("dot(rgb,vec3({r:?},{g:?},{b:?}))");
            if offset != 0. {
                value.push_str(&format!("+({offset:?})"));
            }
            value
        };
        let [r, g, b, ..] = self.rows();
        let mut rgb = format!("vec3({},{},{})", dot(r), dot(g), dot(b));
        if let Some([r, g, b, width]) = self.mask {
            rgb = format!(
                "mix(rgb,{rgb},smoothstep(0.0,{width:?},{}))",
                dot([r, g, b, 0.])
            );
        }
        rgb
    }
}

// Contexts can be recreated during restore. Never serialize the host selection.
thread_local! {
    static ACTIVE: RefCell<(Option<Pack>, bool)> = const { RefCell::new((None, false)) };
}

#[must_use]
pub struct Scope(
    (Option<Pack>, bool),
    std::marker::PhantomData<std::rc::Rc<()>>,
);

pub fn enter(pack: Option<Pack>, goforce_5500: bool) -> Scope {
    Scope(
        ACTIVE.replace((pack, goforce_5500)),
        std::marker::PhantomData,
    )
}

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.set(std::mem::take(&mut self.0));
    }
}

/// Borrow the already decoded PNG and its full mip pyramid only at upload time.
pub fn with_programmable_images<R>(f: impl FnOnce(&[Rule], &[(usize, crate::Texture)]) -> R) -> R {
    ACTIVE.with_borrow(|(p, _)| match p {
        Some(p) if p.rules[0].material.texture_only => f(&p.rules, &p.images),
        _ => f(&[], &[]),
    })
}

pub(super) fn apply(renderer: &mut Renderer) {
    ACTIVE.with_borrow(|(active, goforce)| {
        renderer.goforce_5500 = *goforce;
        let Some(p) = active else { return };
        if *goforce {
            if !p.rules[0].material.texture_only || p.images.is_empty() {
                return;
            }
            let mut replacements = Box::<super::material::Replacements>::default();
            for (i, image) in &p.images {
                match renderer.upload_replacement(image) {
                    Ok(id) => {
                        replacements.images.insert(p.rules[*i].material.texture, id);
                    }
                    Err(e) => log::warn!("Using original texture for rule {}: {e}", i + 1),
                }
            }
            renderer.replacements = Some(replacements);
        } else if !p.rules[0].material.texture_only {
            if let Err(e) = p.install(renderer) {
                log::warn!("Graphics pack disabled: {e}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str = include_str!("../../../../examples/shaders/ChicaneBlue.phgfx");

    #[cfg(unix)]
    #[test]
    #[ignore = "requires native GL and GLES"]
    fn pack_follows_new_renderers_only_within_the_game() {
        {
            let _scope = enter(Some(parse(SAMPLE.as_bytes()).unwrap()), false);
            assert!(Renderer::new(4, 4).unwrap().draw_override.is_some());
            assert!(Renderer::new_es_for_test(4, 4)
                .unwrap()
                .draw_override
                .is_some());
        }
        {
            let pack = parse(SAMPLE.as_bytes()).unwrap();
            let rule = pack.rules[0];
            let _scope = enter(Some(pack), true);
            let mut gpu = Renderer::new(4, 4).unwrap();
            assert!(gpu.draw_override.is_none());
            assert!(gpu.highlight_material(rule.material).is_err());
            assert!(gpu.tune_material(rule).is_err());
        }
        let gpu = Renderer::new(4, 4).unwrap();
        assert!(!gpu.goforce_5500 && gpu.draw_override.is_none());
    }

    #[test]
    fn adjustments_are_bounded_and_folded_before_rendering() {
        let mut r = parse(SAMPLE.as_bytes()).unwrap().rules[0];
        let base = r.rows();
        let mut values = CONTROLS.map(|c| c.3);
        r.adjustments = Some(values);
        assert_eq!(r.rows(), base);
        values[4] = 0.;
        r.adjustments = Some(values);
        assert_eq!(r.rows()[0], [1., 0., 0., 0.]);
        values[4] = 1.;
        values[1] = 0.;
        values[0] = -0.25;
        r.adjustments = Some(values);
        assert_eq!(r.rows()[0], [0., 0., 0., 0.25]);
        for (i, c) in CONTROLS.iter().enumerate() {
            let mut bad = values;
            bad[i] = c.2 + 1.;
            r.adjustments = Some(bad);
            let bytes =
                serde_json::to_vec(&serde_json::json!({"version":2,"game":"test","materials":[r]}))
                    .unwrap();
            assert!(parse(&bytes).is_err());
        }
    }

    #[test]
    fn highlights_are_bounded_and_follow_intensity() {
        let mut r = parse(SAMPLE.as_bytes()).unwrap().rules[0];
        let encode = |r: Rule| {
            serde_json::to_vec(&serde_json::json!({
                "version": 2, "game": "test", "materials": [r]
            }))
            .unwrap()
        };
        r.highlight_tuning = Some([2., 0.2]);
        assert!(parse(&encode(r)).is_err());
        r.highlights = Some([1., 0.6, 0.4, 0.95]);
        assert_eq!(r.rows()[4], [2., 1.2, 0.8, 0.2]);
        r.highlight_tuning = Some([5.1, 0.2]);
        assert!(parse(&encode(r)).is_err());
        r.highlight_tuning = Some([1., 1.]);
        assert!(parse(&encode(r)).is_err());
        r.highlight_tuning = None;
        assert_eq!(parse(&encode(r)).unwrap().rules(), &[r]);
        r.adjustments = Some([0., 1., 1., 0., 0.5, 1., 1., 1.]);
        assert_eq!(r.rows()[4], [0.5, 0.3, 0.2, 0.95]);
        for invalid in [[-0.1, 0., 0., 0.], [0., 1.1, 0., 0.], [1., 1., 1., 1.]] {
            r.highlights = Some(invalid);
            assert!(parse(&encode(r)).is_err());
        }
    }

    #[test]
    fn multi_pack_rejects_duplicate_or_invalid_rules_as_a_unit() {
        let first = parse(SAMPLE.as_bytes()).unwrap().rules[0];
        let mut second = first;
        second.material.blend = true;
        let encode = |rules: &[Rule]| {
            serde_json::to_vec(&serde_json::json!({"version":2,"game":"test","materials":rules}))
                .unwrap()
        };
        assert_eq!(
            parse(&encode(&[first, second])).unwrap().rules(),
            &[first, second]
        );
        assert!(parse(&encode(&[first, first])).is_err());
        assert!(parse(&encode(&[])).is_err());
        let mut invalid = second;
        invalid.color[2][1] = 9.;
        assert!(parse(&encode(&[first, invalid])).is_err());
        let list: Vec<_> = (0..=MAX_RULES)
            .map(|i| {
                let mut r = first;
                r.material.texture.crc32 = i as u32;
                r
            })
            .collect();
        assert!(parse(&encode(&list[..MAX_RULES])).is_ok());
        assert!(parse(&encode(&list)).is_err());
    }

    #[test]
    fn bounded_numeric_pack_is_scoped() {
        let p = parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(p.rules[0].material.texture.crc32, 0xb1eeb896);
        assert!(p.rules[0].expression().contains("smoothstep"));
        {
            let _game = enter(Some(p), false);
            {
                let _child = enter(None, false);
                ACTIVE.with_borrow(|(a, _)| assert!(a.is_none()));
            }
            ACTIVE.with_borrow(|(a, _)| assert_eq!(a.as_ref().unwrap().game, "GZGA200016"));
        }
        ACTIVE.with_borrow(|(a, _)| assert!(a.is_none()));
        for invalid in [
            SAMPLE.replace("0.12", "0"),
            SAMPLE.replace("0.12", "1e50"),
            SAMPLE.replace("\"unit\": 0", "\"unit\": 4"),
            SAMPLE.replace("\"version\": 1", "\"version\": 2"),
            SAMPLE.replace("\"game\"", "\"source\""),
            " ".repeat(LIMIT + 1),
        ] {
            assert!(parse(invalid.as_bytes()).is_err());
        }
    }
}
