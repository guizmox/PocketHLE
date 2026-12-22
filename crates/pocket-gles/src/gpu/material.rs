//! Optional draw selection. Never decode, read back or copy pixels to identify a texture.
use super::{HashMap, HashSet, PipelineState, TexEnvMode, Texture, TextureStage, GL_RGBA};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextureKey {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub crc32: u32,
}

impl TextureKey {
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
        Some(Self {
            width,
            height,
            format,
            crc32: crc32fast::hash(bytes),
        })
    }
}

/// A draw signature, not a unique object ID. Other texture units may be active.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialKey {
    pub texture: TextureKey,
    pub unit: usize,
    pub env: TexEnvMode,
    pub alpha_test: bool,
    pub blend: bool,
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
        names: [u32; 6],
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

/// Short, explicit diagnostic on the owning GL thread. No guest names leave the renderer.
pub(super) struct Scan {
    pub(super) until: std::time::Instant,
    pub(super) output: std::sync::mpsc::Sender<MaterialKey>,
    pub(super) keys: Vec<MaterialKey>,
    pub(super) textures: HashMap<u32, (u64, Option<TextureKey>)>,
}

impl Scan {
    pub(super) fn observe(
        &mut self,
        state: &PipelineState,
        stages: &[TextureStage],
        names: [u32; 6],
        textures: &HashMap<u32, Texture>,
        resident: &HashSet<u32>,
    ) {
        for stage in stages {
            if self.keys.len() >= 128 || self.textures.len() >= 256 {
                break;
            }
            let name = names[stage.unit];
            let Some(tex) = textures.get(&name) else {
                continue;
            };
            if resident.contains(&name) || tex.gpu_copy.is_some() {
                continue;
            }
            // Sample each guest name once. Skip animated replacements during this scan.
            let (revision, texture) = *self
                .textures
                .entry(name)
                .or_insert_with(|| (tex.revision, TextureKey::from_texture(tex)));
            if revision != tex.revision {
                continue;
            }
            let Some(texture) = texture else { continue };
            let key = MaterialKey {
                texture,
                unit: stage.unit,
                env: stage.env,
                alpha_test: state.alpha_test,
                blend: state.blend,
            };
            if !self.keys.contains(&key) {
                self.keys.push(key);
                let _ = self.output.send(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{texture::Filter, GL_COMPRESSED_RGB_S3TC_DXT1_EXT, GL_TEXTURE_BASE_LEVEL_SGIS};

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
    fn matching_tracks_revision_reuse_and_draw_state() {
        let mut tex = Texture::default();
        tex.set_level(0, 1, 1, vec![8; 4]);
        let key = MaterialKey {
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
            m.matches(&state, &[s], [0, name, 0, 0, 0, 0], t, r)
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
        textures.get_mut(&3).unwrap().set_level(0, 1, 1, vec![2; 4]);
        assert!(!check(&mut matcher, 3, stage, &textures, &none));
        assert_eq!(matcher.cache[&3], (2, false));
        matcher.forget(4);
        let mut other = Texture::default();
        other.set_level(0, 1, 1, vec![2; 4]);
        textures.insert(4, other);
        assert!(!check(&mut matcher, 4, stage, &textures, &none));
    }
}
