//! Virtual RGB565/RGBA8 configurations, shared by selection and queries.
//! EGL 1.1 tables 3.1/3.3; renderable-type queries retain ES 1.x compatibility.
use super::*;
use pocket_gles::*;

const DONT_CARE: i32 = -1;
const BIND_TO_TEXTURE_RGB: u32 = 0x3039;
const BIND_TO_TEXTURE_RGBA: u32 = 0x303a;
const MIN_SWAP_INTERVAL: u32 = 0x303b;
const MAX_SWAP_INTERVAL: u32 = 0x303c;
const TRANSPARENT_RED: u32 = 0x3037;
const TRANSPARENT_GREEN: u32 = 0x3036;
const TRANSPARENT_BLUE: u32 = 0x3035;
const SLOW_CONFIG: i32 = 0x3050;
const NON_CONFORMANT_CONFIG: i32 = 0x3051;
const TRANSPARENT_RGB: i32 = 0x3052;

pub(super) fn pbuffer_limit() -> u32 {
    if driver() == GlesDriver::Intel2700G {
        2048
    } else {
        1024
    }
}

pub(super) const CONFIG_MSAA_2X: u32 = 0x4547_0007;
pub(super) const CONFIG_MSAA_4X: u32 = 0x4547_0008;
const INTEL_CONFIGS: &[u32] = &[CONFIG_HANDLE, CONFIG_MSAA_2X, CONFIG_MSAA_4X];

pub(super) fn samples(config: u32) -> u32 {
    match config {
        CONFIG_MSAA_2X => 2,
        CONFIG_MSAA_4X => 4,
        _ => 0,
    }
}

pub(super) fn rgb565(config: u32) -> bool {
    matches!(config, CONFIG_HANDLE | CONFIG_MSAA_2X | CONFIG_MSAA_4X)
}

pub(super) struct Config {
    handle: u32,
    depth: i32,
}
impl Config {
    pub(super) fn handles() -> &'static [u32] {
        let format = SURFACES.with(|s| s.borrow().effective_surface_format());
        let profile = driver();
        if profile == GlesDriver::Intel2700G && format == EglSurfaceFormat::Rgb565Only {
            return INTEL_CONFIGS;
        }
        match (format, profile.supports_ar11()) {
            (EglSurfaceFormat::Rgb565Only, _) => &[CONFIG_HANDLE],
            (EglSurfaceFormat::Rgba8888Only, true) => {
                &[CONFIG_RGBA_HANDLE, CONFIG_RGBA_COLOR_PBUFFER]
            }
            (EglSurfaceFormat::Rgba8888Only, false) => &[CONFIG_RGBA_HANDLE],
            (EglSurfaceFormat::Auto, true) => {
                &[CONFIG_HANDLE, CONFIG_RGBA_HANDLE, CONFIG_RGBA_COLOR_PBUFFER]
            }
            (EglSurfaceFormat::Auto, false) => &[CONFIG_HANDLE, CONFIG_RGBA_HANDLE],
        }
    }

    pub(super) fn from_handle(handle: u32) -> Option<Self> {
        Self::handles().contains(&handle).then(|| Self {
            handle,
            depth: with_ctx(|c| c.state.depth_bits() as i32),
        })
    }

    // IDs are display-local. The RGB565 and RGBA variants sharing the
    // same ID are never exposed together.
    pub(super) fn id(handle: u32) -> i32 {
        match handle {
            CONFIG_RGBA_COLOR_PBUFFER | CONFIG_MSAA_4X => 3,
            CONFIG_RGBA_HANDLE | CONFIG_MSAA_2X => 2,
            _ => 1,
        }
    }

    pub(super) fn attribute(&self, key: u32) -> Option<i32> {
        let rgba = !rgb565(self.handle);
        let pbuffer_only = self.handle == CONFIG_RGBA_COLOR_PBUFFER;
        Some(match key {
            EGL_BUFFER_SIZE => {
                if rgba {
                    32
                } else {
                    16
                }
            }
            EGL_RED_SIZE | EGL_BLUE_SIZE => {
                if rgba {
                    8
                } else {
                    5
                }
            }
            EGL_GREEN_SIZE => {
                if rgba {
                    8
                } else {
                    6
                }
            }
            EGL_ALPHA_SIZE => {
                if rgba {
                    8
                } else {
                    0
                }
            }
            EGL_STENCIL_SIZE => 0,
            EGL_SAMPLES => samples(self.handle) as i32,
            EGL_SAMPLE_BUFFERS => i32::from(samples(self.handle) > 0),
            EGL_DEPTH_SIZE => {
                if pbuffer_only {
                    0
                } else {
                    self.depth
                }
            }
            EGL_SURFACE_TYPE if driver() == GlesDriver::Intel2700G => {
                (EGL_WINDOW_BIT | EGL_PBUFFER_BIT) as i32
            }
            EGL_SURFACE_TYPE if pbuffer_only => EGL_PBUFFER_BIT as i32,
            EGL_SURFACE_TYPE => {
                (EGL_WINDOW_BIT | EGL_PBUFFER_BIT | if rgba { 0 } else { EGL_PIXMAP_BIT }) as i32
            }
            EGL_CONFIG_ID => Self::id(self.handle),
            EGL_RENDERABLE_TYPE => 1,
            EGL_CONFIG_CAVEAT | EGL_TRANSPARENT_TYPE => EGL_NONE as i32,
            EGL_NATIVE_RENDERABLE | BIND_TO_TEXTURE_RGB | BIND_TO_TEXTURE_RGBA => EGL_FALSE as i32,
            EGL_LEVEL | EGL_NATIVE_VISUAL_ID | EGL_NATIVE_VISUAL_TYPE => 0,
            TRANSPARENT_RED | TRANSPARENT_GREEN | TRANSPARENT_BLUE => 0,
            EGL_MAX_PBUFFER_WIDTH | EGL_MAX_PBUFFER_HEIGHT => pbuffer_limit() as i32,
            EGL_MAX_PBUFFER_PIXELS => pbuffer_limit().pow(2) as i32,
            // The modeled LCD always observes the existing one-refresh pacing.
            MIN_SWAP_INTERVAL | MAX_SWAP_INTERVAL => 1,
            _ => return None,
        })
    }

    /// EGL 1.1 section 3.4.1: prefer more bits in explicitly requested
    /// nonzero color components, then the smaller overall color buffer.
    /// Prefer the fewest samples meeting the request before comparing IDs.
    pub(super) fn sort_key(&self, pairs: &[(u32, i32)]) -> (std::cmp::Reverse<i32>, i32, u32, i32) {
        let attrs: HashMap<_, _> = pairs.iter().copied().collect();
        let color_bits = [EGL_RED_SIZE, EGL_GREEN_SIZE, EGL_BLUE_SIZE, EGL_ALPHA_SIZE]
            .into_iter()
            .filter(|key| attrs.get(key).is_some_and(|&value| value > 0))
            .map(|key| self.attribute(key).unwrap())
            .sum();
        (
            std::cmp::Reverse(color_bits),
            self.attribute(EGL_BUFFER_SIZE).unwrap(),
            samples(self.handle),
            Self::id(self.handle),
        )
    }

    pub(super) fn matches(&self, pairs: &[(u32, i32)]) -> Result<bool, u32> {
        let mut attrs = HashMap::new();
        for &(key, value) in pairs {
            if self.attribute(key).is_none() {
                return Err(EGL_BAD_ATTRIBUTE);
            }
            if value == DONT_CARE && key != EGL_LEVEL {
                attrs.insert(key, value);
                continue;
            }
            let valid = match key {
                EGL_LEVEL => value != DONT_CARE,
                EGL_CONFIG_CAVEAT => {
                    matches!(value, SLOW_CONFIG | NON_CONFORMANT_CONFIG) || value == EGL_NONE as i32
                }
                EGL_TRANSPARENT_TYPE => value == EGL_NONE as i32 || value == TRANSPARENT_RGB,
                EGL_NATIVE_RENDERABLE | BIND_TO_TEXTURE_RGB | BIND_TO_TEXTURE_RGBA => {
                    matches!(value, 0 | 1)
                }
                EGL_SURFACE_TYPE => value >= 0 && value & !7 == 0,
                // Known later API bits may be requested but cannot match ES 1.x.
                EGL_RENDERABLE_TYPE => value >= 0 && value & !0x4f == 0,
                EGL_NATIVE_VISUAL_TYPE
                | EGL_NATIVE_VISUAL_ID
                | EGL_MAX_PBUFFER_WIDTH
                | EGL_MAX_PBUFFER_HEIGHT
                | EGL_MAX_PBUFFER_PIXELS => true,
                _ => value >= 0,
            };
            if !valid {
                return Err(EGL_BAD_ATTRIBUTE);
            }
            attrs.insert(key, value);
        }
        // The X51v EGL 1.0 driver tests CONFIG_ID alongside all requested
        // attributes. Later EGL implementations let an explicit ID override them.
        if let Some(&id) = attrs.get(&EGL_CONFIG_ID).filter(|&&v| v != DONT_CARE) {
            if driver() != GlesDriver::Intel2700G {
                return Ok(id == Self::id(self.handle));
            }
        }
        attrs.entry(EGL_LEVEL).or_insert(0);
        attrs
            .entry(EGL_SURFACE_TYPE)
            .or_insert(EGL_WINDOW_BIT as i32);
        attrs.entry(EGL_TRANSPARENT_TYPE).or_insert(EGL_NONE as i32);
        let window = attrs[&EGL_SURFACE_TYPE] != DONT_CARE
            && attrs[&EGL_SURFACE_TYPE] & EGL_WINDOW_BIT as i32 != 0;
        let transparent = attrs[&EGL_TRANSPARENT_TYPE] == TRANSPARENT_RGB;
        for (&key, &want) in &attrs {
            if want == DONT_CARE {
                continue;
            }
            if matches!(
                key,
                EGL_MAX_PBUFFER_WIDTH
                    | EGL_MAX_PBUFFER_HEIGHT
                    | EGL_MAX_PBUFFER_PIXELS
                    | EGL_NATIVE_VISUAL_ID
            ) || key == EGL_NATIVE_VISUAL_TYPE && !window
                || matches!(key, TRANSPARENT_RED | TRANSPARENT_GREEN | TRANSPARENT_BLUE)
                    && !transparent
            {
                continue;
            }
            let have = self.attribute(key).unwrap();
            let matched = match key {
                EGL_BUFFER_SIZE | EGL_RED_SIZE | EGL_GREEN_SIZE | EGL_BLUE_SIZE
                | EGL_ALPHA_SIZE | EGL_DEPTH_SIZE | EGL_STENCIL_SIZE | EGL_SAMPLE_BUFFERS
                | EGL_SAMPLES => have >= want,
                EGL_SURFACE_TYPE | EGL_RENDERABLE_TYPE => have & want == want,
                _ => have == want,
            };
            if !matched {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

type Attributes = Vec<(u32, i32)>;
/// None denotes EGL_BAD_ATTRIBUTE. Page-in failures leave through the dispatcher.
pub(super) fn read_pairs(
    ctx: &mut CallCtx<'_>,
    mut ptr: u32,
) -> Result<Option<Attributes>, KernelError> {
    let mut out = Vec::new();
    if ptr == 0 {
        return Ok(Some(out));
    }
    for _ in 0..256 {
        let Some(key) = optional(ctx.cpu.read_u32_le(ptr))? else {
            return Ok(None);
        };
        if key == EGL_NONE {
            return Ok(Some(out));
        }
        let Some(next) = ptr.checked_add(8) else {
            return Ok(None);
        };
        let Some(value) = optional(ctx.cpu.read_u32_le(ptr + 4))? else {
            return Ok(None);
        };
        out.push((key, value as i32));
        ptr = next;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn goforce_4500_offers_only_rgb565_for_stuntcar_request() {
        let _g = super::super::tests::guard();
        reset_for_test(8, 8);
        set_driver(GlesDriver::Gizmondo);
        assert_eq!(Config::handles(), &[CONFIG_HANDLE]);
        let config = Config::from_handle(CONFIG_HANDLE).unwrap();
        assert_eq!(config.attribute(EGL_ALPHA_SIZE), Some(0));
        assert_eq!(
            config.matches(&[
                (EGL_RED_SIZE, 5),
                (EGL_GREEN_SIZE, 6),
                (EGL_BLUE_SIZE, 5),
                (EGL_ALPHA_SIZE, DONT_CARE),
                (EGL_DEPTH_SIZE, 16),
                (EGL_STENCIL_SIZE, DONT_CARE),
            ]),
            Ok(true)
        );
        assert!(Config::from_handle(CONFIG_RGBA_HANDLE).is_none());
        set_driver(GlesDriver::Generic);
        assert!(Config::from_handle(CONFIG_RGBA_HANDLE).is_some());
    }

    #[test]
    fn intel2700g_auto_uses_native_rgb565_and_allows_manual_override() {
        let _g = super::super::tests::guard();
        reset_for_session();
        set_driver(GlesDriver::Intel2700G);
        assert_eq!(Config::handles(), INTEL_CONFIGS);
        assert_eq!(
            Config::from_handle(CONFIG_HANDLE)
                .unwrap()
                .attribute(EGL_ALPHA_SIZE),
            Some(0)
        );
        set_egl_surface_format(EglSurfaceFormat::Rgba8888Only);
        assert_eq!(Config::handles(), &[CONFIG_RGBA_HANDLE]);
        assert!(Config::from_handle(CONFIG_MSAA_2X).is_none());
        assert_eq!(samples(CONFIG_RGBA_HANDLE), 0);

        let parent = suspend();
        reset_for_session();
        assert_eq!(Config::handles(), &[CONFIG_HANDLE, CONFIG_RGBA_HANDLE]);
        resume(parent);
        set_egl_surface_format(EglSurfaceFormat::Auto);
        assert_eq!(Config::handles(), INTEL_CONFIGS);
        reset_for_session();
    }

    #[test]
    fn intel2700g_filters_and_orders_native_sample_counts() {
        let _g = super::super::tests::guard();
        reset_for_session();
        set_driver(GlesDriver::Intel2700G);
        let mut configs: Vec<_> = Config::handles()
            .iter()
            .rev()
            .map(|&h| Config::from_handle(h).unwrap())
            .collect();
        configs.sort_by_key(|config| config.sort_key(&[]));
        for (config, (id, count)) in configs.iter().zip([(1, 0), (2, 2), (3, 4)]) {
            assert_eq!(config.attribute(EGL_CONFIG_ID), Some(id));
            assert_eq!(config.attribute(EGL_SAMPLES), Some(count));
            assert_eq!(
                config.attribute(EGL_SAMPLE_BUFFERS),
                Some(i32::from(count > 0))
            );
            assert_eq!(config.attribute(EGL_BUFFER_SIZE), Some(16));
            assert_eq!(config.attribute(EGL_DEPTH_SIZE), Some(24));
            assert_eq!(config.attribute(EGL_STENCIL_SIZE), Some(0));
            assert_eq!(config.attribute(EGL_SURFACE_TYPE), Some(5));
        }
        let matches = |key, min| {
            configs
                .iter()
                .filter(|c| c.matches(&[(key, min)]).unwrap())
                .map(|c| c.handle)
                .collect::<Vec<_>>()
        };
        assert_eq!(matches(EGL_SAMPLES, 0), INTEL_CONFIGS);
        assert_eq!(
            matches(EGL_SAMPLE_BUFFERS, 1),
            [CONFIG_MSAA_2X, CONFIG_MSAA_4X]
        );
        assert_eq!(matches(EGL_SAMPLES, 3), [CONFIG_MSAA_4X]);
        assert!(matches(EGL_SAMPLES, 5).is_empty());
        assert_eq!(matches(EGL_CONFIG_ID, 2), [CONFIG_MSAA_2X]);
        for attrs in [
            [(EGL_CONFIG_ID, 2), (EGL_SAMPLES, 4)],
            [(EGL_SAMPLES, 4), (EGL_CONFIG_ID, 2)],
            [(EGL_CONFIG_ID, 1), (EGL_SAMPLE_BUFFERS, 1)],
        ] {
            assert!(configs.iter().all(|c| !c.matches(&attrs).unwrap()));
        }
        set_driver(GlesDriver::Generic);
        assert!(Config::from_handle(CONFIG_MSAA_4X).is_none());
        reset_for_session();
    }

    #[test]
    fn goforce_5500_color_pbuffer_is_separate_from_window_configs() {
        let _g = super::super::tests::guard();
        reset_for_test(8, 8);
        assert!(Config::from_handle(CONFIG_RGBA_COLOR_PBUFFER).is_none());
        set_driver(GlesDriver::GoForce5500);
        let config = Config::from_handle(CONFIG_RGBA_COLOR_PBUFFER).unwrap();
        assert_eq!(config.attribute(EGL_DEPTH_SIZE), Some(0));
        assert_eq!(config.attribute(EGL_ALPHA_SIZE), Some(8));
        assert_eq!(config.matches(&[]), Ok(false));
        assert_eq!(
            config.matches(&[(EGL_SURFACE_TYPE, EGL_PBUFFER_BIT as i32)]),
            Ok(true)
        );
        set_driver(GlesDriver::Generic);
    }

    #[test]
    fn matching_uses_minimum_exact_mask_and_dont_care_rules() {
        let c = Config {
            depth: 16,
            handle: CONFIG_HANDLE,
        };
        for (pairs, want) in [
            (vec![], true),
            (
                vec![
                    (EGL_RED_SIZE, 5),
                    (EGL_GREEN_SIZE, 6),
                    (EGL_BLUE_SIZE, 5),
                    (EGL_DEPTH_SIZE, 16),
                ],
                true,
            ),
            (vec![(EGL_RED_SIZE, 8)], false),
            (vec![(EGL_ALPHA_SIZE, 1)], false),
            (vec![(EGL_STENCIL_SIZE, 8)], false),
            (vec![(EGL_SAMPLES, 2)], false),
            (vec![(EGL_SAMPLE_BUFFERS, 1)], false),
            (vec![(EGL_LEVEL, 1)], false),
            (vec![(EGL_NATIVE_RENDERABLE, 1)], false),
            (vec![(EGL_CONFIG_CAVEAT, SLOW_CONFIG)], false),
            (vec![(EGL_SURFACE_TYPE, 7)], true),
            (vec![(EGL_RENDERABLE_TYPE, 4)], false),
            (
                vec![(EGL_RED_SIZE, DONT_CARE), (EGL_STENCIL_SIZE, DONT_CARE)],
                true,
            ),
            (vec![(EGL_TRANSPARENT_TYPE, TRANSPARENT_RGB)], false),
            (vec![(BIND_TO_TEXTURE_RGB, 1)], false),
        ] {
            assert_eq!(c.matches(&pairs), Ok(want), "{pairs:?}");
        }
        assert_eq!(
            Config {
                depth: 24,
                handle: CONFIG_HANDLE,
            }
            .matches(&[(EGL_DEPTH_SIZE, 24)]),
            Ok(true)
        );
        assert_eq!(c.matches(&[(EGL_DEPTH_SIZE, 24)]), Ok(false));
    }
    #[test]
    fn id_override_and_query_only_attributes_follow_selection_rules() {
        let c = Config {
            depth: 16,
            handle: CONFIG_HANDLE,
        };
        assert_eq!(
            c.matches(&[(EGL_CONFIG_ID, 1), (EGL_STENCIL_SIZE, 8)]),
            Ok(true)
        );
        assert_eq!(c.matches(&[(EGL_CONFIG_ID, 2)]), Ok(false));
        assert_eq!(
            c.matches(&[(EGL_MAX_PBUFFER_WIDTH, 9999), (EGL_NATIVE_VISUAL_ID, 99)]),
            Ok(true)
        );
        assert_eq!(
            c.matches(&[(EGL_SURFACE_TYPE, 1), (EGL_NATIVE_VISUAL_TYPE, 99)]),
            Ok(true)
        );
        assert_eq!(c.matches(&[(TRANSPARENT_RED, 99)]), Ok(true));
        assert_eq!(c.matches(&[(EGL_RED_SIZE, 8), (EGL_RED_SIZE, 5)]), Ok(true));
    }
    #[test]
    fn invalid_names_values_and_level_dont_care_are_errors() {
        let c = Config {
            depth: 16,
            handle: CONFIG_HANDLE,
        };
        for pair in [
            (0xdead, 0),
            (EGL_RED_SIZE, -2),
            (EGL_LEVEL, -1),
            (EGL_NATIVE_RENDERABLE, 2),
            (EGL_CONFIG_CAVEAT, 0),
            (EGL_TRANSPARENT_TYPE, 0),
            (EGL_SURFACE_TYPE, 8),
            (EGL_RENDERABLE_TYPE, 0x100),
            (BIND_TO_TEXTURE_RGBA, 2),
        ] {
            assert_eq!(c.matches(&[pair]), Err(EGL_BAD_ATTRIBUTE), "{pair:?}");
        }
        assert_eq!(
            c.matches(&[(EGL_CONFIG_ID, 1), (0xdead, 0)]),
            Err(EGL_BAD_ATTRIBUTE)
        );
    }
}
