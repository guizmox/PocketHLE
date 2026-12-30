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

pub(super) fn pbuffer_limit(profile: GlesDriver) -> u32 {
    if profile == GlesDriver::Intel2700G {
        2048
    } else {
        1024
    }
}

pub(super) const CONFIG_MSAA_2X: u32 = 0x4547_0007;
pub(super) const CONFIG_MSAA_4X: u32 = 0x4547_0008;
const INTEL_CONFIGS: &[u32] = &[CONFIG_HANDLE, CONFIG_MSAA_2X, CONFIG_MSAA_4X];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Rgb565,
    Rgba8888,
    ColorPbuffer,
}

/// Persistent handles identify storage even when the image is parked.
/// EGL IDs are display-local: RGBA and Intel MSAA reuse IDs 2 and 3.
pub(super) struct SurfaceSpec {
    pub(super) handle: u32,
    pub(super) id: i32,
    pub(super) samples: u32,
    format: Format,
}

impl SurfaceSpec {
    // Pure lookup: preparation can hold a mutable SURFACES borrow and a
    // snapshot need not belong to the currently installed display.
    pub(super) fn lookup(handle: u32) -> Option<Self> {
        let (id, format, samples) = match handle {
            CONFIG_HANDLE => (1, Format::Rgb565, 0),
            CONFIG_RGBA_HANDLE => (2, Format::Rgba8888, 0),
            CONFIG_RGBA_COLOR_PBUFFER => (3, Format::ColorPbuffer, 0),
            CONFIG_MSAA_2X => (2, Format::Rgb565, 2),
            CONFIG_MSAA_4X => (3, Format::Rgb565, 4),
            _ => return None,
        };
        Some(Self {
            handle,
            id,
            samples,
            format,
        })
    }

    pub(super) fn rgb565(&self) -> bool {
        self.format == Format::Rgb565
    }

    pub(super) fn pbuffer_only(&self) -> bool {
        self.format == Format::ColorPbuffer
    }
}

pub(super) struct Config {
    pub(super) spec: SurfaceSpec,
    profile: GlesDriver,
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
        if !Self::handles().contains(&handle) {
            return None;
        }
        Some(Self {
            spec: SurfaceSpec::lookup(handle)?,
            profile: driver(),
            depth: with_ctx(|c| c.state.depth_bits() as i32),
        })
    }

    pub(super) fn surface_types(&self) -> u32 {
        if self.spec.pbuffer_only() {
            EGL_PBUFFER_BIT
        } else if self.spec.rgb565() && self.profile != GlesDriver::Intel2700G {
            EGL_WINDOW_BIT | EGL_PBUFFER_BIT | EGL_PIXMAP_BIT
        } else {
            EGL_WINDOW_BIT | EGL_PBUFFER_BIT
        }
    }

    pub(super) fn attribute(&self, key: u32) -> Option<i32> {
        let rgba = !self.spec.rgb565();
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
            EGL_SAMPLES => self.spec.samples as i32,
            EGL_SAMPLE_BUFFERS => i32::from(self.spec.samples > 0),
            EGL_DEPTH_SIZE => {
                if self.spec.pbuffer_only() {
                    0
                } else {
                    self.depth
                }
            }
            EGL_SURFACE_TYPE => self.surface_types() as i32,
            EGL_CONFIG_ID => self.spec.id,
            EGL_RENDERABLE_TYPE => 1,
            EGL_CONFIG_CAVEAT | EGL_TRANSPARENT_TYPE => EGL_NONE as i32,
            EGL_NATIVE_RENDERABLE | BIND_TO_TEXTURE_RGB | BIND_TO_TEXTURE_RGBA => EGL_FALSE as i32,
            EGL_LEVEL | EGL_NATIVE_VISUAL_ID | EGL_NATIVE_VISUAL_TYPE => 0,
            TRANSPARENT_RED | TRANSPARENT_GREEN | TRANSPARENT_BLUE => 0,
            EGL_MAX_PBUFFER_WIDTH | EGL_MAX_PBUFFER_HEIGHT => pbuffer_limit(self.profile) as i32,
            EGL_MAX_PBUFFER_PIXELS => pbuffer_limit(self.profile).pow(2) as i32,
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
            self.spec.samples,
            self.spec.id,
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
            if self.profile != GlesDriver::Intel2700G {
                return Ok(id == self.spec.id);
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
    fn catalog_by_driver_and_requested_format() {
        use GlesDriver::*;
        let _guard = super::super::tests::guard();
        let rgb = &[CONFIG_HANDLE][..];
        let rgba = &[CONFIG_RGBA_HANDLE][..];
        let both = &[CONFIG_HANDLE, CONFIG_RGBA_HANDLE][..];
        let intel = &[CONFIG_HANDLE, CONFIG_MSAA_2X, CONFIG_MSAA_4X][..];
        let ar11 = &[CONFIG_HANDLE, CONFIG_RGBA_HANDLE, CONFIG_RGBA_COLOR_PBUFFER][..];
        for (profile, expected, limit) in [
            (Generic, [both, rgb, rgba], 1024),
            (Companion, [both, rgb, rgba], 1024),
            (Gizmondo, [rgb, rgb, rgb], 1024),
            (GoForce5500, [ar11, rgb, &ar11[1..]], 1024),
            (Intel2700G, [intel, intel, rgba], 2048),
        ] {
            for (format, handles) in [
                EglSurfaceFormat::Auto,
                EglSurfaceFormat::Rgb565Only,
                EglSurfaceFormat::Rgba8888Only,
            ]
            .into_iter()
            .zip(expected)
            {
                reset_for_session();
                set_driver(profile);
                set_egl_surface_format(format);
                assert_eq!(Config::handles(), handles, "{profile:?} {format:?}");
                let mut parked = Vec::new();
                for (handle, id, bits, samples, types) in [
                    (
                        CONFIG_HANDLE,
                        1,
                        16,
                        0,
                        if profile == Intel2700G { 5 } else { 7 },
                    ),
                    (CONFIG_RGBA_HANDLE, 2, 32, 0, 5),
                    (CONFIG_RGBA_COLOR_PBUFFER, 3, 32, 0, 1),
                    (CONFIG_MSAA_2X, 2, 16, 2, 5),
                    (CONFIG_MSAA_4X, 3, 16, 4, 5),
                ] {
                    let config = Config::from_handle(handle);
                    assert_eq!(config.is_some(), handles.contains(&handle));
                    if let Some(c) = config {
                        for (key, value) in [
                            (EGL_CONFIG_ID, id),
                            (EGL_BUFFER_SIZE, bits),
                            (EGL_SAMPLES, samples),
                            (EGL_SURFACE_TYPE, types),
                            (EGL_MAX_PBUFFER_WIDTH, limit),
                            (EGL_MAX_PBUFFER_HEIGHT, limit),
                            (EGL_MAX_PBUFFER_PIXELS, limit * limit),
                        ] {
                            assert_eq!(
                                c.attribute(key),
                                Some(value),
                                "{profile:?} {format:?} {handle:#x} {key:#x}"
                            );
                        }
                        // One resolved pixel and one pixel per sample. Use the
                        // independent expectations above, not the descriptor.
                        let rest = 4 * 1024 * 1024 - (1 + samples as u32);
                        let fits = |pixels| {
                            within_surface_budget(
                                [(pixels, 1, CONFIG_HANDLE), (1, 1, handle)].into_iter(),
                            )
                        };
                        assert!(fits(rest));
                        assert!(!fits(rest + 1));
                        let image = allocate_surface(4, 4, None, handle);
                        assert_ne!(image, EGL_NO_SURFACE);
                        parked.push((image, handle, bits, samples));
                    }
                }
                let saved = capture_egl_session().unwrap();
                reset_for_session();
                saved.restore().unwrap();
                assert_eq!(Config::handles(), handles);
                SURFACES.with(|slot| {
                    let display = slot.borrow();
                    for (id, handle, bits, samples) in parked {
                        let image = &display.images[&id];
                        let buffers = image.buffers.as_ref().unwrap();
                        assert_eq!(image.config, handle);
                        assert_eq!(buffers.target.rgb565, bits == 16);
                        assert_eq!(buffers.sample_count(), samples as u32);
                    }
                });
            }
        }
        reset_for_session();
    }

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
        assert_eq!(SurfaceSpec::lookup(CONFIG_RGBA_HANDLE).unwrap().samples, 0);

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
                .map(|c| c.spec.handle)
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
            spec: SurfaceSpec::lookup(CONFIG_HANDLE).unwrap(),
            profile: GlesDriver::Generic,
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
                spec: SurfaceSpec::lookup(CONFIG_HANDLE).unwrap(),
                profile: GlesDriver::Generic,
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
            spec: SurfaceSpec::lookup(CONFIG_HANDLE).unwrap(),
            profile: GlesDriver::Generic,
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
            spec: SurfaceSpec::lookup(CONFIG_HANDLE).unwrap(),
            profile: GlesDriver::Generic,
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
