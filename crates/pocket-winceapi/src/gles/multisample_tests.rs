use super::egl_config::{CONFIG_MSAA_2X, CONFIG_MSAA_4X};
use super::tests::{call, fresh_cpu, guard, write_egl_attributes, SCRATCH};
use super::*;
use crate::gx::tests::fresh_kernel;
use pocket_cpu::{stub::StubCpu, Cpu};
use pocket_gles::*;
use pocket_kernel::KernelState;

const OUT: u32 = SCRATCH + 0x100;
const COUNT: u32 = OUT + 4;
const ONE: i32 = 1 << 16;

struct Guest {
    cpu: StubCpu,
    kernel: KernelState,
}

impl Guest {
    fn new(gpu: bool) -> Self {
        reset_for_session();
        set_driver(GlesDriver::Intel2700G);
        configure_gpu_renderer(gpu);
        let mut g = Self {
            cpu: fresh_cpu(),
            kernel: fresh_kernel(),
        };
        g.kernel.framebuffer.resize(8, 8);
        assert_eq!(g.call(egl_initialize, &[DISPLAY_HANDLE, 0, 0]), EGL_TRUE);
        g
    }

    fn call(&mut self, handler: crate::Handler, args: &[u32]) -> u32 {
        call(&mut self.cpu, &mut self.kernel, handler, args)
    }

    fn choose(&mut self, samples: u32) -> u32 {
        write_egl_attributes(
            &mut self.cpu,
            &[
                (EGL_SAMPLE_BUFFERS, 1),
                (EGL_SAMPLES, samples),
                (EGL_SURFACE_TYPE, EGL_WINDOW_BIT | EGL_PBUFFER_BIT),
            ],
        );
        self.call(egl_choose_config, &[DISPLAY_HANDLE, SCRATCH, OUT, 1, COUNT])
    }

    fn pbuffer(&mut self, config: u32, width: u32, height: u32) -> u32 {
        write_egl_attributes(&mut self.cpu, &[(EGL_WIDTH, width), (EGL_HEIGHT, height)]);
        self.call(egl_create_pbuffer, &[DISPLAY_HANDLE, config, SCRATCH])
    }

    fn bind(&mut self, context: u32, draw: u32, read: u32) {
        assert_eq!(
            self.call(egl_make_current, &[DISPLAY_HANDLE, draw, read, context]),
            EGL_TRUE
        );
    }

    fn clear(&mut self) {
        self.call(gl_clear_colorx, &[0, 0, 0, 1 << 16]);
        self.call(gl_clear, &[GL_COLOR_BUFFER_BIT]);
    }

    fn triangle(&mut self, vertices: [i32; 6]) {
        let bytes = vertices
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>();
        self.cpu.write_mem(SCRATCH, &bytes).unwrap();
        self.call(gl_viewport, &[0, 0, 8, 8]);
        self.call(gl_color4x, &[1 << 16, 0, 0, 1 << 16]);
        self.call(gl_vertex_pointer, &[2, GL_FIXED, 0, SCRATCH]);
        self.call(gl_enable_client_state, &[GL_VERTEX_ARRAY]);
        self.call(gl_draw_arrays, &[GL_TRIANGLES, 0, 3]);
        assert_eq!(self.call(gl_get_error, &[]), GL_NO_ERROR);
    }

    fn red(&mut self, x: u32) -> u8 {
        self.call(
            gl_read_pixels,
            &[x, 3, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, OUT],
        );
        assert_eq!(self.call(gl_get_error, &[]), GL_NO_ERROR);
        self.cpu.read_u32_le(OUT).unwrap() as u8
    }
}

#[test]
fn pbuffer_dimension_boundaries_are_independent_of_plane_budget() {
    let _guard = guard();
    for (profile, limit) in [(GlesDriver::Generic, 1024), (GlesDriver::Intel2700G, 2048)] {
        let mut g = Guest::new(false);
        set_driver(profile);
        for (w, h) in [(limit, 1), (1, limit)] {
            assert_ne!(g.pbuffer(CONFIG_HANDLE, w, h), EGL_NO_SURFACE);
            assert_eq!(g.call(egl_get_error, &[]), EGL_SUCCESS);
        }
        for (w, h) in [(limit + 1, 1), (1, limit + 1)] {
            assert_eq!(g.pbuffer(CONFIG_HANDLE, w, h), EGL_NO_SURFACE);
            assert_eq!(g.call(egl_get_error, &[]), EGL_BAD_ALLOC);
        }
        assert_eq!(g.pbuffer(0xdead, 1, 1), EGL_NO_SURFACE);
        assert_eq!(g.call(egl_get_error, &[]), EGL_BAD_CONFIG);
    }
    reset_for_session();
}

#[test]
fn intel_distinguishes_unmatched_samples_invalid_attributes_and_oversized_pbuffers() {
    let _guard = guard();
    let mut g = Guest::new(false);
    assert_eq!(g.choose(8), EGL_TRUE);
    assert_eq!(g.cpu.read_u32_le(COUNT).unwrap(), 0);
    assert_eq!(g.call(egl_get_error, &[]), EGL_SUCCESS);
    assert_eq!(g.choose((-2i32) as u32), EGL_FALSE);
    assert_eq!(g.call(egl_get_error, &[]), EGL_BAD_ATTRIBUTE);
    // Exceed the dimension limit, then the pixel budget with the resolved image.
    for (width, height) in [(2049, 8), (1024, 1024)] {
        assert_eq!(g.pbuffer(CONFIG_MSAA_4X, width, height), EGL_NO_SURFACE);
        assert_eq!(g.call(egl_get_error, &[]), EGL_BAD_ALLOC);
    }
    assert_ne!(g.pbuffer(CONFIG_MSAA_4X, 8, 8), EGL_NO_SURFACE);
    reset_for_session();
}

fn intel_roundtrip(gpu: bool) {
    let _guard = guard();
    for (samples, config) in [(2, CONFIG_MSAA_2X), (4, CONFIG_MSAA_4X)] {
        let mut g = Guest::new(gpu);
        assert_eq!(g.choose(samples), EGL_TRUE);
        assert_eq!(g.cpu.read_u32_le(COUNT).unwrap(), 1);
        assert_eq!(g.cpu.read_u32_le(OUT).unwrap(), config);
        for (attr, expected) in [(EGL_SAMPLE_BUFFERS, 1), (EGL_SAMPLES, samples)] {
            assert_eq!(
                g.call(egl_get_config_attrib, &[DISPLAY_HANDLE, config, attr, OUT]),
                EGL_TRUE
            );
            assert_eq!(g.cpu.read_u32_le(OUT).unwrap(), expected);
        }

        let buffer = g.pbuffer(config, 8, 8);
        let window = g.call(
            egl_create_window_surface,
            &[DISPLAY_HANDLE, config, 0x1234, 0],
        );
        let context = g.call(egl_create_context, &[DISPLAY_HANDLE, config, 0, 0]);
        assert_ne!(buffer, EGL_NO_SURFACE);
        assert_ne!(window, EGL_NO_SURFACE);
        assert_ne!(context, EGL_NO_CONTEXT);
        g.bind(context, buffer, buffer);

        // X51v exposes sample counts through EGL and rejects GL_SAMPLE_BUFFERS / GL_SAMPLES.
        for pname in [0x80a8, 0x80a9] {
            g.call(gl_get_integerv, &[pname, OUT]);
            assert_eq!(g.call(gl_get_error, &[]), GL_INVALID_ENUM);
            assert_eq!(g.cpu.read_u32_le(OUT).unwrap(), samples);
        }
        // A vertical edge at x=3.5 covers one of two columns on either grid.
        let vertical = [-ONE, -ONE, -ONE / 8, -ONE, -ONE / 8, ONE];
        g.clear();
        g.triangle(vertical);
        assert_eq!(with_ctx(|c| c.gpu_active()), gpu);
        assert_eq!(g.red(2), 255);
        assert_eq!(g.red(4), 0);
        let half = g.red(3);
        assert!(
            (120..=136).contains(&half),
            "{samples}x vertical edge: {half}"
        );

        // At y=3.375 the single row of the 2x1 grid misses, only the lower
        // row of the 2x2 grid hits. Read and texture copy still use the pbuffer.
        g.bind(context, window, buffer);
        g.clear();
        g.triangle([-ONE, -ONE, ONE, -5 * ONE / 32, -ONE, -5 * ONE / 32]);
        assert_eq!(with_ctx(|c| c.gpu_active()), gpu);
        assert_eq!(g.red(2), 255);
        assert_eq!(g.red(3), half);
        g.call(gl_bind_texture, &[GL_TEXTURE_2D, 17]);
        g.call(
            gl_copy_tex_image_2d,
            &[GL_TEXTURE_2D, 0, GL_RGB, 3, 3, 1, 1, 0],
        );
        assert_eq!(g.call(gl_get_error, &[]), GL_NO_ERROR);
        assert_eq!(
            with_ctx(|c| c.textures[&17].rgba_level(0).unwrap()[0]),
            half
        );
        g.bind(context, window, window);
        let expected = if samples == 2 { 0 } else { half };
        assert_eq!(g.red(2), expected);
        assert_eq!(g.red(3), expected);

        let bytes = serde_json::to_vec(&capture_egl_session().unwrap()).unwrap();
        reset_for_session();
        let restored: EglSessionSnapshot = serde_json::from_slice(&bytes).unwrap();
        restored.restore().unwrap();
        assert_eq!(g.red(2), expected);
        assert_eq!(g.red(3), expected);
        g.bind(context, buffer, buffer);
        assert_eq!(g.red(2), 255);
        assert_eq!(g.red(3), half);
        // Redrawing an opaque edge is idempotent only if the individual
        // samples survived. Restoring a flattened image would give 75% red.
        g.triangle(vertical);
        assert_eq!(g.red(3), half);

        // A scissored clear must reach every sample and preserve its neighbors.
        g.call(gl_scissor, &[3, 3, 1, 1]);
        g.call(gl_enable, &[GL_SCISSOR_TEST]);
        g.clear();
        g.call(gl_disable, &[GL_SCISSOR_TEST]);
        assert_eq!(g.red(2), 255);
        assert_eq!(g.red(3), 0);

        // The edge is strictly before the centre. Disabling GL_MULTISAMPLE
        // covers no samples, re-enabling covers half without recreating EGL.
        let edge = [-ONE, -ONE, -5 * ONE / 32, -ONE, -5 * ONE / 32, ONE];
        g.call(gl_disable, &[0x809d]);
        g.triangle(edge);
        assert_eq!(g.red(3), 0);
        g.call(gl_enable, &[0x809d]);
        g.triangle(edge);
        assert_eq!(g.red(3), half);
        reset_for_session();
    }
}

#[test]
fn intel_multisample_egl_roundtrip_software() {
    intel_roundtrip(false);
}

#[cfg(unix)]
#[test]
#[ignore = "requires host OpenGL (Mesa)"]
fn intel_multisample_egl_roundtrip_gpu() {
    intel_roundtrip(true);
}
