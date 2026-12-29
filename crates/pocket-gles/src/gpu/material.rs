//! Optional draw selection. Never decode, read back or copy pixels to identify a texture.
use super::pack::{CAPTURE_BUDGET, MAX_CAPTURE_MATERIALS, MAX_IMAGE_SIDE};
use super::{
    HashMap, HashSet, PipelineState, TexEnvMode, Texture, TextureStage, GL_RGBA, MAX_TEXTURE_STAGES,
};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextureKey {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub crc32: u32,
}

impl TextureKey {
    pub fn decode_upload(self, bytes: &[u8]) -> Option<Vec<u8>> {
        if matches!(self.format, GL_RGBA | crate::GL_RGB) {
            crate::texture::decode_to_rgba(
                bytes,
                self.width,
                self.height,
                self.format,
                crate::GL_UNSIGNED_BYTE,
            )
        } else {
            crate::texture::decode_compressed_to_rgba(bytes, self.width, self.height, self.format)
        }
    }

    pub fn from_bytes(width: u32, height: u32, format: u32, bytes: &[u8]) -> Self {
        Self {
            width,
            height,
            format,
            crc32: crc32fast::hash(bytes),
        }
    }

    /// Fingerprint the sampled base level, independent of the guest name.
    /// Callers must exclude live render targets whose CPU pixels may be stale.
    pub fn from_texture(tex: &Texture) -> Option<Self> {
        if tex.gpu_copy.is_some() || !tex.is_complete() {
            return None;
        }
        let (width, height) = tex.sampling_size();
        let level = tex.base_level;
        let (format, bytes) = if let Some(c) = tex.compressed.get(&level) {
            (c.format, c.bytes.as_ref())
        } else if level == 0 {
            (GL_RGBA, tex.rgba.as_slice())
        } else {
            (GL_RGBA, tex.mipmaps.get(&level)?.2.as_slice())
        };
        Some(Self::from_bytes(width, height, format, bytes))
    }
}

/// A draw signature or a texture-only key shared by GLES 2.0 and GoForce 5500.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialKey {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub texture_only: bool,
    pub texture: TextureKey,
    pub unit: usize,
    pub env: TexEnvMode,
    pub alpha_test: bool,
    pub blend: bool,
}

impl MaterialKey {
    pub fn programmable(texture: TextureKey) -> Self {
        Self {
            texture,
            texture_only: true,
            unit: 0,
            env: TexEnvMode::Replace,
            alpha_test: false,
            blend: false,
        }
    }
}

impl super::Selection {
    // A replacement may be drawn before its original ever enters the GL cache.
    pub(super) fn retain_matches(&mut self, keep: impl Fn(&u32) -> bool) {
        match self {
            Self::All => {}
            Self::One(m) => m.cache.retain(|name, _| keep(name)),
            Self::Many(m) => m.cache.retain(|name, _| keep(name)),
        }
    }
}

pub(super) struct Matcher {
    key: MaterialKey,
    // Both hits and misses expire with the native texture or this override.
    cache: HashMap<u32, (u64, bool)>,
}

impl Matcher {
    pub(super) fn new(key: MaterialKey) -> Self {
        Self {
            key,
            cache: HashMap::new(),
        }
    }

    pub(super) fn forget(&mut self, name: u32) {
        self.cache.remove(&name);
    }

    pub(super) fn matches(
        &mut self,
        state: &PipelineState,
        stages: &[TextureStage],
        names: [u32; MAX_TEXTURE_STAGES],
        textures: &HashMap<u32, Texture>,
        resident: &HashSet<u32>,
    ) -> bool {
        let k = &self.key;
        if state.alpha_test != k.alpha_test
            || state.blend != k.blend
            || !stages.iter().any(|s| s.unit == k.unit && s.env == k.env)
        {
            return false;
        }
        let Some(&name) = names.get(k.unit) else {
            return false;
        };
        let Some(tex) = textures.get(&name) else {
            return false;
        };
        if tex.gpu_copy.is_some()
            || resident.contains(&name)
            || tex.sampling_size() != (k.texture.width, k.texture.height)
        {
            return false;
        }
        if let Some(&(revision, hit)) = self.cache.get(&name) {
            if revision == tex.revision {
                return hit;
            }
        }
        let hit = TextureKey::from_texture(tex) == Some(k.texture);
        self.cache.insert(name, (tex.revision, hit));
        hit
    }
}

// GoForce keeps the game's combiner and can replace several samplers in one draw.
// Cache misses too, until the guest changes or releases the image.
#[derive(Default)]
pub(super) struct Replacements {
    pub images: HashMap<TextureKey, u32>,
    pub cache: HashMap<u32, (u64, Option<u32>)>,
}

impl Replacements {
    pub fn lookup(&mut self, name: u32, tex: &Texture) -> Option<u32> {
        if let Some(&(revision, id)) = self.cache.get(&name) {
            if revision == tex.revision {
                return id;
            }
        }
        let id = TextureKey::from_texture(tex).and_then(|k| self.images.get(&k).copied());
        self.cache.insert(name, (tex.revision, id));
        id
    }
}

// The common single-rule matcher above keeps its fast state checks. For larger
// packs, index the rules once and hash a candidate only on a new texture revision.
pub(super) struct Multi {
    pub(super) images: Vec<Option<(usize, u32)>>,
    dimensions: HashSet<(usize, TexEnvMode, bool, bool, u32, u32)>,
    indices: HashMap<MaterialKey, usize>,
    cache: HashMap<u32, (u64, Option<TextureKey>)>,
    rows: Vec<[[f32; 4]; 5]>,
    selected: usize,
    location: i32,
    count: i32,
    uploaded: Option<usize>,
}

impl Multi {
    pub(super) fn new(rules: &[super::pack::Rule], location: i32, count: i32) -> Self {
        // bind() passes this many contiguous vec4s to GL from a single row set.
        assert!((3..=5).contains(&count));
        let mut dimensions = HashSet::new();
        let mut indices = HashMap::new();
        let mut rows = Vec::new();
        for (i, r) in rules.iter().enumerate() {
            let k = r.material;
            dimensions.insert((
                k.unit,
                k.env,
                k.alpha_test,
                k.blend,
                k.texture.width,
                k.texture.height,
            ));
            indices.insert(k, i);
            rows.push(r.rows());
        }
        Self {
            images: Vec::new(),
            dimensions,
            indices,
            rows,
            selected: 0,
            location,
            count,
            uploaded: None,
            cache: HashMap::new(),
        }
    }

    pub(super) fn forget(&mut self, name: u32) {
        self.cache.remove(&name);
    }

    pub(super) fn matches(
        &mut self,
        state: &PipelineState,
        stages: &[TextureStage],
        names: [u32; MAX_TEXTURE_STAGES],
        textures: &HashMap<u32, Texture>,
        resident: &HashSet<u32>,
    ) -> bool {
        // A draw may sample multiple targeted units. First rule in the file wins.
        let mut best = usize::MAX;
        for stage in stages {
            let name = names[stage.unit];
            let Some(tex) = textures.get(&name) else {
                continue;
            };
            let (w, h) = tex.sampling_size();
            if !self.dimensions.contains(&(
                stage.unit,
                stage.env,
                state.alpha_test,
                state.blend,
                w,
                h,
            )) || tex.gpu_copy.is_some()
                || resident.contains(&name)
            {
                continue;
            }
            let entry = self
                .cache
                .entry(name)
                .or_insert_with(|| (tex.revision, TextureKey::from_texture(tex)));
            if entry.0 != tex.revision {
                *entry = (tex.revision, TextureKey::from_texture(tex));
            }
            let Some(texture) = entry.1 else { continue };
            let key = MaterialKey {
                texture_only: false,
                texture,
                unit: stage.unit,
                env: stage.env,
                alpha_test: state.alpha_test,
                blend: state.blend,
            };
            if let Some(&i) = self.indices.get(&key) {
                best = best.min(i);
                if best == 0 {
                    break;
                }
            }
        }
        self.selected = best;
        best != usize::MAX
    }

    pub(super) fn update_preview(&mut self, rule: super::pack::Rule) {
        self.rows[0] = rule.rows();
        self.uploaded = None;
    }

    pub(super) fn bind(&mut self, renderer: &mut super::Renderer) -> Option<(usize, u32)> {
        if self.uploaded != Some(self.selected) {
            unsafe {
                renderer.uniform_4fv(
                    self.location,
                    self.count,
                    self.rows[self.selected].as_ptr().cast(),
                );
            }
            self.uploaded = Some(self.selected);
        }
        self.images.get(self.selected).copied().flatten()
    }
}

/// Inspector-only data. A compressed level shares immutable blocks until the UI
/// decodes it. Raw uploads are sampled here to avoid copying a full image.
pub struct Sample {
    pub key: MaterialKey,
    preview: Option<Preview>,
}

enum Preview {
    Upload(Arc<[u8]>),
    Pixels([usize; 2], Vec<u8>),
    Compressed(crate::texture::CompressedLevel),
}

impl Sample {
    pub fn programmable(texture: TextureKey, data: Arc<[u8]>) -> Self {
        Self::captured(MaterialKey::programmable(texture), data)
    }
    pub fn captured(key: MaterialKey, data: Arc<[u8]>) -> Self {
        Self {
            key,
            preview: Some(Preview::Upload(data)),
        }
    }
    pub fn thumbnail(self) -> Option<([usize; 2], Vec<u8>)> {
        match self.preview? {
            Preview::Pixels(size, data) => Some((size, data)),
            Preview::Upload(data) => {
                let key = self.key.texture;
                reduce(&key.decode_upload(&data)?, key.width, key.height)
            }
            Preview::Compressed(c) => {
                let rgba = crate::texture::decode_compressed_to_rgba(
                    &c.bytes, c.width, c.height, c.format,
                )?;
                reduce(&rgba, c.width, c.height)
            }
        }
    }
}

fn reduce(pixels: &[u8], w: u32, h: u32) -> Option<([usize; 2], Vec<u8>)> {
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || w.checked_mul(h)?.checked_mul(4)? > pixels.len() {
        return None;
    }
    let (tw, th) = (w.min(48), h.min(48));
    let mut out = Vec::with_capacity(tw * th * 4);
    for y in 0..th {
        for x in 0..tw {
            let i = ((y * h / th) * w + x * w / tw) * 4;
            out.extend_from_slice(&pixels[i..i + 4]);
        }
    }
    Some(([tw, th], out))
}

fn preview(tex: &Texture) -> Option<Preview> {
    let mut level = tex.base_level;
    let (mut w, mut h) = tex.sampling_size();
    // Prefer a small existing mip. Stop at a missing or inconsistent level.
    while w.max(h) >= 96 && level < tex.max_level {
        let next = ((w / 2).max(1), (h / 2).max(1));
        if tex.level_size(level + 1) != Some(next) {
            break;
        }
        level += 1;
        (w, h) = next;
    }
    let pixels = if level == 0 {
        &tex.rgba
    } else {
        &tex.mipmaps.get(&level)?.2
    };
    if !pixels.is_empty() {
        let (size, rgba) = reduce(pixels, w, h)?;
        return Some(Preview::Pixels(size, rgba));
    }
    let c = tex.compressed.get(&level)?;
    if c.width.max(c.height) > 512 || c.bytes.len() > 256 * 1024 {
        return None;
    }
    Some(Preview::Compressed(c.clone()))
}

/// Owned by the inspector. Renderers keep only weak handles, so cancellation,
/// navigation and shutdown need no round trip through the input queue.
#[derive(Default)]
pub struct Captured {
    pub originals: HashMap<TextureKey, Arc<[u8]>>,
    pub materials: Vec<MaterialKey>,
    pub bytes: usize,
    pub full: bool,
}

#[derive(Clone, Debug)]
pub struct CaptureSink {
    target: Weak<Mutex<Captured>>,
    until: Option<Instant>,
}

impl CaptureSink {
    pub fn new(target: &Arc<Mutex<Captured>>, until: Option<Instant>) -> Self {
        Self {
            target: Arc::downgrade(target),
            until,
        }
    }

    pub fn expired(&self) -> bool {
        self.target.strong_count() == 0 || self.until.is_some_and(|t| Instant::now() >= t)
    }

    pub fn record(&self, key: MaterialKey, len: usize, source: impl FnOnce() -> Arc<[u8]>) {
        let t = key.texture;
        if self.expired() || t.width.max(t.height) > MAX_IMAGE_SIDE {
            return;
        }
        let Some(target) = self.target.upgrade() else {
            return;
        };
        let mut batch = target.lock().unwrap_or_else(|e| e.into_inner());
        if batch.full || batch.materials.contains(&key) {
            return;
        }
        if batch.materials.len() >= MAX_CAPTURE_MATERIALS {
            batch.full = true;
            return;
        }
        if !batch.originals.contains_key(&t) {
            if len > CAPTURE_BUDGET - batch.bytes {
                batch.full = true;
                return;
            }
            batch.originals.insert(t, source());
            batch.bytes += len;
        }
        batch.materials.push(key);
    }
}

pub(super) enum Destination {
    Quick(Instant, std::sync::mpsc::Sender<Sample>),
    Extended(CaptureSink),
}

impl Destination {
    pub(super) fn expired(&self) -> bool {
        match self {
            Self::Quick(until, _) => Instant::now() >= *until,
            Self::Extended(sink) => sink.expired(),
        }
    }
}

/// No guest names leave the renderer.
pub(super) struct Scan {
    pub(super) texture_only: bool,
    pub(super) output: Destination,
    pub(super) keys: HashSet<MaterialKey>,
    pub(super) textures: HashMap<u32, (u64, Option<TextureKey>)>,
}

impl Scan {
    pub(super) fn observe(
        &mut self,
        state: &PipelineState,
        stages: &[TextureStage],
        names: [u32; MAX_TEXTURE_STAGES],
        textures: &HashMap<u32, Texture>,
        resident: &HashSet<u32>,
    ) {
        for stage in stages {
            let quick = matches!(self.output, Destination::Quick(..));
            if quick && (self.keys.len() >= 128 || self.textures.len() >= 256) {
                break;
            }
            let name = names[stage.unit];
            let Some(tex) = textures.get(&name) else {
                continue;
            };
            if resident.contains(&name) || tex.gpu_copy.is_some() {
                continue;
            }
            // The quick probe skips animated revisions. A long scan follows reused names.
            if !quick {
                if self.textures.len() >= 4096 {
                    self.textures.clear();
                }
                if self
                    .textures
                    .get(&name)
                    .is_some_and(|(r, _)| *r != tex.revision)
                {
                    self.textures.remove(&name);
                }
            }
            let (revision, texture) = *self
                .textures
                .entry(name)
                .or_insert_with(|| (tex.revision, TextureKey::from_texture(tex)));
            if revision != tex.revision {
                continue;
            }
            let Some(texture) = texture else { continue };
            let key = if self.texture_only {
                MaterialKey::programmable(texture)
            } else {
                MaterialKey {
                    texture_only: false,
                    texture,
                    unit: stage.unit,
                    env: stage.env,
                    alpha_test: state.alpha_test,
                    blend: state.blend,
                }
            };
            if !quick && texture.width.max(texture.height) > MAX_IMAGE_SIDE {
                continue;
            }
            if !quick && self.keys.len() > MAX_CAPTURE_MATERIALS {
                return;
            }
            if !self.keys.insert(key) {
                continue;
            }
            match &self.output {
                Destination::Quick(_, tx) => {
                    let _ = tx.send(Sample {
                        key,
                        preview: preview(tex),
                    });
                }
                Destination::Extended(sink) => {
                    let level = tex.base_level;
                    if let Some(c) = tex.compressed.get(&level) {
                        sink.record(key, c.bytes.len(), || c.bytes.clone());
                    } else {
                        let data = if level == 0 {
                            &tex.rgba
                        } else {
                            &tex.mipmaps[&level].2
                        };
                        sink.record(key, data.len(), || Arc::from(data.as_slice()));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{texture::Filter, GL_COMPRESSED_RGB_S3TC_DXT1_EXT, GL_TEXTURE_BASE_LEVEL_SGIS};

    #[test]
    fn capture_keeps_shared_sources_once_and_obeys_stop_and_budget() {
        let target = Arc::default();
        let data = [1u8; 4];
        let key = MaterialKey::programmable(TextureKey::from_bytes(1, 1, GL_RGBA, &data));
        let expired = CaptureSink::new(&target, Some(Instant::now()));
        expired.record(key, 4, || panic!("expired session"));
        let sink = CaptureSink::new(&target, None);
        let oversized = MaterialKey::programmable(TextureKey::from_bytes(
            MAX_IMAGE_SIDE + 1,
            1,
            GL_RGBA,
            &data,
        ));
        sink.record(oversized, 4, || panic!("oversized source"));
        sink.record(key, 4, || Arc::from(data));
        sink.record(key, 4, || panic!("duplicate"));
        sink.record(MaterialKey { blend: true, ..key }, 4, || {
            panic!("shared original")
        });
        let other = MaterialKey::programmable(TextureKey::from_bytes(1, 1, GL_RGBA, &[0; 4]));
        sink.record(other, super::super::pack::CAPTURE_BUDGET, || {
            panic!("over budget")
        });
        let batch = target.lock().unwrap();
        assert_eq!(
            (batch.materials.len(), batch.originals.len(), batch.bytes),
            (2, 1, 4)
        );
        assert!(batch.full);
        drop(batch);
        drop(target);
        assert!(sink.expired());
    }

    #[test]
    fn key_uses_base_level_and_keeps_compressed_storage() {
        let mut tex = Texture::default();
        assert_eq!(TextureKey::from_texture(&tex), None);
        tex.min_filter = Filter::Nearest;
        tex.set_compressed(0, 4, 4, GL_COMPRESSED_RGB_S3TC_DXT1_EXT, &[1; 8], vec![]);
        let key = TextureKey::from_texture(&tex).unwrap();
        assert_eq!(key.format, GL_COMPRESSED_RGB_S3TC_DXT1_EXT);
        assert_eq!(key.crc32, crc32fast::hash(&[1; 8]));
        assert!(tex.rgba.is_empty());
        tex.ensure_rgba();
        assert_eq!(TextureKey::from_texture(&tex), Some(key));
        tex.set_level(1, 2, 2, vec![7; 16]);
        assert_eq!(TextureKey::from_texture(&tex), Some(key));
        assert!(tex.set_parameter(GL_TEXTURE_BASE_LEVEL_SGIS, 1));
        let base = TextureKey::from_texture(&tex).unwrap();
        assert_eq!(
            (base.width, base.height, base.format, base.crc32),
            (2, 2, GL_RGBA, crc32fast::hash(&[7; 16]))
        );
    }

    #[test]
    fn previews_are_bounded_and_do_not_mutate_the_texture() {
        let mut tex = Texture::default();
        tex.min_filter = Filter::Nearest;
        tex.set_compressed(
            0,
            4,
            4,
            GL_COMPRESSED_RGB_S3TC_DXT1_EXT,
            &[0, 248, 0, 0, 0, 0, 0, 0],
            vec![],
        );
        let key = MaterialKey {
            texture_only: false,
            texture: TextureKey::from_texture(&tex).unwrap(),
            unit: 0,
            env: TexEnvMode::Modulate,
            alpha_test: false,
            blend: false,
        };
        let sample = Sample {
            key,
            preview: preview(&tex),
        };
        assert!(tex.rgba.is_empty());
        tex.set_level(0, 256, 64, vec![42; 256 * 64 * 4]);
        let (size, pixels) = sample.thumbnail().unwrap();
        assert_eq!(size, [4, 4]);
        assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
        let Some(Preview::Pixels([48, 48], rgba)) = preview(&tex) else {
            panic!()
        };
        assert_eq!(rgba, vec![42; 48 * 48 * 4]);
        tex.set_level(1, 128, 32, vec![77; 128 * 32 * 4]);
        assert!(matches!(preview(&tex),Some(Preview::Pixels([48,32],data)) if data[0]==77));
        assert!(reduce(&[], u32::MAX, u32::MAX).is_none());
    }

    #[test]
    fn texture_only_cache_tracks_hits_and_misses_by_revision() {
        let mut tex = Texture::default();
        tex.set_level(0, 1, 1, vec![1; 4]);
        let mut replacements = Replacements::default();
        replacements
            .images
            .insert(TextureKey::from_texture(&tex).unwrap(), 17);
        assert_eq!(replacements.lookup(3, &tex), Some(17));
        tex.set_level(0, 1, 1, vec![2; 4]);
        assert_eq!(replacements.lookup(3, &tex), None);
        assert_eq!(replacements.cache[&3], (tex.revision, None));
        tex.set_level(0, 1, 1, vec![1; 4]);
        assert_eq!(replacements.lookup(3, &tex), Some(17));
    }

    #[test]
    fn matching_tracks_revision_reuse_and_draw_state() {
        let mut tex = Texture::default();
        tex.set_level(0, 1, 1, vec![8; 4]);
        let key = MaterialKey {
            texture_only: false,
            texture: TextureKey::from_texture(&tex).unwrap(),
            unit: 1,
            env: TexEnvMode::Modulate,
            alpha_test: false,
            blend: false,
        };
        let mut matcher = Matcher::new(key);
        let stage = TextureStage {
            unit: 1,
            env: key.env,
            env_color: [0.; 4],
            lod_bias: 0.,
        };
        let mut textures = HashMap::from([(3, tex.clone()), (4, tex)]);
        let state = PipelineState::default();
        let none = HashSet::new();
        let check = |m: &mut Matcher, name, s, t: &HashMap<_, _>, r: &HashSet<_>| {
            m.matches(&state, &[s], crate::gpu::texture_names(&[0, name]), t, r)
        };
        assert!(!check(
            &mut matcher,
            3,
            TextureStage {
                env: TexEnvMode::Replace,
                ..stage
            },
            &textures,
            &none
        ));
        assert!(matcher.cache.is_empty());
        assert!(check(&mut matcher, 3, stage, &textures, &none));
        assert!(check(&mut matcher, 4, stage, &textures, &none));
        assert!(!check(
            &mut matcher,
            3,
            stage,
            &textures,
            &HashSet::from([3])
        ));
        let rule = |material| super::super::pack::Rule {
            material,
            color: [[0.; 3]; 3],
            mask: None,
            adjustments: None,
            highlights: None,
            highlight_tuning: None,
        };
        let mut multi = Multi::new(&[rule(key), rule(MaterialKey { unit: 0, ..key })], 0, 3);
        let probe = |m: &mut Multi, t: &HashMap<_, _>, r: &HashSet<_>| {
            m.matches(
                &state,
                &[TextureStage { unit: 0, ..stage }, stage],
                crate::gpu::texture_names(&[4, 3]),
                t,
                r,
            )
        };
        assert!(probe(&mut multi, &textures, &none));
        assert_eq!(multi.selected, 0);
        assert!(probe(&mut multi, &textures, &HashSet::from([3])));
        assert_eq!(multi.selected, 1);
        textures.get_mut(&3).unwrap().set_level(0, 1, 1, vec![2; 4]);
        assert!(!check(&mut matcher, 3, stage, &textures, &none));
        assert_eq!(matcher.cache[&3], (2, false));
        assert!(probe(&mut multi, &textures, &none));
        assert_eq!(multi.selected, 1);
        multi.forget(4);
        matcher.forget(4);
        let mut other = Texture::default();
        other.set_level(0, 1, 1, vec![2; 4]);
        textures.insert(4, other);
        assert!(!probe(&mut multi, &textures, &none));
        assert!(!check(&mut matcher, 4, stage, &textures, &none));
    }
}
