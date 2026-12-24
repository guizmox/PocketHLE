//! Fullscreen geometry is computed in physical pixels, independently of UI DPI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegerFit {
    pub factor: u32,
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}
pub fn integer_fit(available: [u32; 2], native: [u32; 2]) -> IntegerFit {
    integer_fit_capped(available, native, u32::MAX)
}
pub fn integer_fit_capped(available: [u32; 2], native: [u32; 2], maximum: u32) -> IntegerFit {
    let [w, h] = [native[0].max(1), native[1].max(1)];
    let factor = (available[0] / w)
        .min(available[1] / h)
        .max(1)
        .min(maximum.max(1));
    let width = w * factor;
    let height = h * factor;
    IntegerFit {
        factor,
        width,
        height,
        left: available[0].saturating_sub(width) / 2,
        top: available[1].saturating_sub(height) / 2,
    }
}
/// Zoom the guest inside the existing window. Allow a partial step if ×2 won't fit.
pub fn windowed_fit(available: [u32; 2], panel: [u32; 2], double: bool) -> [u32; 4] {
    let target = panel.map(|v| v.saturating_mul(if double { 2 } else { 1 }));
    let [aw, ah] = available;
    let [w, h] = target;
    if w > aw || h > ah {
        aspect_fit(available, panel)
    } else {
        [(aw - w) / 2, (ah - h) / 2, w, h]
    }
}

/// Keep the image directly below Exit and Rotate, even in a tall window.
pub fn direct_keyboard_fit(available: [u32; 2], panel: [u32; 2], double: bool) -> [u32; 4] {
    let [left, _, width, height] = windowed_fit(available, panel, double);
    [left, 0, width, height]
}

/// Preserve integer zoom when the source fits, otherwise reduce proportionally.
pub fn presentation_fit_capped(available: [u32; 2], rendered: [u32; 2], maximum: u32) -> [u32; 4] {
    let fit = integer_fit_capped(available, rendered, maximum);
    if fit.width > available[0] || fit.height > available[1] {
        aspect_fit(available, rendered)
    } else {
        [fit.left, fit.top, fit.width, fit.height]
    }
}

/// Fullscreen zoom uses whole steps of the QVGA or WQVGA panel in either
/// orientation, even when the rendered texture is an internal multiple.
pub fn panel_fullscreen_fit(available: [u32; 2], rendered: [u32; 2]) -> IntegerFit {
    let base = [[320, 240], [240, 320], [400, 240], [240, 400]]
        .into_iter()
        .find(|&[w, h]| {
            rendered[0] >= w
                && rendered[1] >= h
                && rendered[0].is_multiple_of(w)
                && rendered[1].is_multiple_of(h)
                && rendered[0] / w == rendered[1] / h
        })
        .unwrap_or(rendered);
    integer_fit(available, base)
}
/// Largest aspect-preserving rectangle, including fractional up/downscaling.
pub fn aspect_fit(available: [u32; 2], native: [u32; 2]) -> [u32; 4] {
    let [w, h] = [native[0].max(1) as u64, native[1].max(1) as u64];
    let [aw, ah] = available.map(u64::from);
    let (width, height) = if aw * h <= ah * w {
        (aw, aw * h / w)
    } else {
        (ah * w / h, ah)
    };
    [
        ((aw - width) / 2) as u32,
        ((ah - height) / 2) as u32,
        width as u32,
        height as u32,
    ]
}

pub const EXIT_WIDTH: f32 = 48.0;
pub const ROTATE_WIDTH: f32 = 28.0;

pub fn host_actions_padding(available: f32, gap: f32) -> f32 {
    ((available - EXIT_WIDTH - gap - ROTATE_WIDTH) / 2.0).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_keyboard_centers_the_system_buttons() {
        for width in [240.0, 481.0, 1280.0] {
            for gap in [5.0, 8.0] {
                let left = host_actions_padding(width, gap);
                let right = width - (left + EXIT_WIDTH + gap + ROTATE_WIDTH);
                assert_eq!(left, right);
            }
        }
        assert_eq!(host_actions_padding(60.0, 8.0), 0.0);
    }

    #[test]
    fn deck_fullscreen_uses_whole_qvga_steps_at_every_render_resolution() {
        for rendered in [[320, 240], [640, 480], [960, 720], [1280, 960]] {
            let fit = panel_fullscreen_fit([1280, 800], rendered);
            assert_eq!(
                [fit.left, fit.top, fit.width, fit.height],
                [160, 40, 960, 720]
            );
            assert_eq!(fit.factor, 3);
        }
        for rendered in [[240, 320], [480, 640], [720, 960]] {
            let fit = panel_fullscreen_fit([1280, 800], rendered);
            assert_eq!(
                [fit.left, fit.top, fit.width, fit.height],
                [400, 80, 480, 640]
            );
        }
        let fit = panel_fullscreen_fit([1920, 1080], [640, 480]);
        assert_eq!([fit.width, fit.height], [1280, 960]);
        assert_eq!(
            panel_fullscreen_fit([1280, 800], [400, 240]),
            integer_fit([1280, 800], [400, 240])
        );
        assert_eq!(aspect_fit([200, 150], [640, 480]), [0, 0, 200, 150]);
        assert_eq!(aspect_fit([0, 0], [320, 240]), [0, 0, 0, 0]);
    }

    #[test]
    fn deck_fullscreen_uses_wqvga_steps_in_both_orientations() {
        for rendered in [[240, 400], [480, 800], [960, 1600]] {
            let fit = panel_fullscreen_fit([1280, 800], rendered);
            assert_eq!(
                [fit.left, fit.top, fit.width, fit.height],
                [400, 0, 480, 800]
            );
            let fit = panel_fullscreen_fit([1280, 799], rendered);
            assert_eq!([fit.width, fit.height], [240, 400]);
        }
        for rendered in [[400, 240], [800, 480], [1600, 960]] {
            let fit = panel_fullscreen_fit([1280, 800], rendered);
            assert_eq!(
                [fit.left, fit.top, fit.width, fit.height],
                [40, 40, 1200, 720]
            );
        }
    }

    #[test]
    fn oversized_rendered_images_downscale_without_clipping_or_stretching() {
        for rendered in [[640, 480], [960, 720], [1280, 960], [1920, 1440]] {
            assert_eq!(
                presentation_fit_capped([600, 400], rendered, 4),
                [33, 0, 533, 400]
            );
        }
        for rendered in [[480, 640], [720, 960], [960, 1280]] {
            assert_eq!(
                presentation_fit_capped([400, 600], rendered, 4),
                [0, 33, 400, 533]
            );
        }
        assert_eq!(
            presentation_fit_capped([2000, 1500], [1280, 960], 4),
            [360, 270, 1280, 960]
        );
        assert_eq!(
            presentation_fit_capped([1280, 800], [320, 240], 4),
            [160, 40, 960, 720]
        );
    }

    #[test]
    fn landscape_modes_choose_the_largest_whole_factor() {
        for (size, factor, image) in [
            ([1920, 1080], 4, [1280, 960]),
            ([2560, 1440], 6, [1920, 1440]),
            ([3840, 2160], 9, [2880, 2160]),
            ([3440, 1440], 6, [1920, 1440]),
            ([1080, 1920], 3, [960, 720]),
        ] {
            let fit = integer_fit(size, [320, 240]);
            assert_eq!(fit.factor, factor);
            assert_eq!([fit.width, fit.height], image);
            assert!(fit.width <= size[0] && fit.height <= size[1]);
            assert_eq!(fit.width * 3, fit.height * 4);
            assert!((factor + 1) * 320 > size[0] || (factor + 1) * 240 > size[1]);
        }
    }
    #[test]
    fn pocketpc_caps_integer_scale_and_preserves_rotated_native_geometry() {
        for native in [[240, 320], [320, 240], [480, 640], [640, 480]] {
            for available in [
                [1280, 800],
                [1920, 1080],
                [3840, 2160],
                [700, 400],
                [200, 200],
            ] {
                let fit = integer_fit_capped(available, native, 4);
                assert!((1..=4).contains(&fit.factor));
                assert_eq!(fit.width, native[0] * fit.factor);
                assert_eq!(fit.height, native[1] * fit.factor);
            }
        }
        assert_eq!(integer_fit_capped([7680, 4320], [240, 320], 4).factor, 4);
        assert_eq!(integer_fit([7680, 4320], [320, 240]).factor, 18);
    }
    #[test]
    fn centering_stays_on_physical_pixels_and_never_uses_fractional_scale() {
        let fit = integer_fit([1921, 1081], [320, 240]);
        assert_eq!(
            fit,
            IntegerFit {
                factor: 4,
                left: 320,
                top: 60,
                width: 1280,
                height: 960
            }
        );
        // At 125% DPI these dimensions become 1024x768 UI points,
        // still exactly 1280x960 physical pixels, rather than a 3x image.
        assert_eq!(fit.width as f32 / 1.25, 1024.0);
        assert_eq!(integer_fit([319, 239], [320, 240]).factor, 1);
    }
}

// Chrome reserved around the PocketPC display rectangle.
pub const POCKET_PC_TOOLBAR_HEIGHT: f32 = 36.0;
pub const POCKET_PC_GAP: f32 = 6.0;
pub const POCKET_PC_MAX_SIDE: f32 = 140.0;
pub const LIVE_GRID_CONTROLS_HEIGHT: f32 = 60.0;
#[cfg(test)]
mod rendered_resolution_tests {
    use super::*;
    #[test]
    fn direct_keyboard_zoom_round_trip_stays_below_host_actions() {
        let fit = |double| direct_keyboard_fit([1259, 886], [240, 320], double);
        let original = fit(false);
        assert_eq!(original, [509, 0, 240, 320]);
        assert_eq!(fit(true), [389, 0, 480, 640]);
        assert_eq!(fit(false), original);
    }

    #[test]
    fn windowed_zoom_fits_small_windows_and_rotated_panels() {
        assert_eq!(
            direct_keyboard_fit([1259, 600], [240, 320], true),
            [404, 0, 450, 600]
        );
        assert_eq!(
            direct_keyboard_fit([400, 600], [320, 240], true),
            [0, 0, 400, 300]
        );
        assert_eq!(
            windowed_fit([400, 600], [320, 240], true),
            [0, 150, 400, 300]
        );
        for double in [false, true] {
            assert_eq!(
                windowed_fit([200, 300], [240, 320], double),
                [0, 17, 200, 266]
            );
        }
    }

    #[test]
    fn rendered_pixels_are_the_base_for_integer_display_zoom() {
        for native in [[640, 480], [480, 640]] {
            let room = [native[0] * 3, native[1] * 3];
            let fit = integer_fit_capped(room, native, 2);
            assert_eq!([fit.width, fit.height], [native[0] * 2, native[1] * 2]);
            assert_eq!(fit.factor, 2);
            let fitted = integer_fit_capped([native[0] + 20, native[1] + 20], native, 2);
            assert_eq!([fitted.width, fitted.height], native);
        }
    }
}
