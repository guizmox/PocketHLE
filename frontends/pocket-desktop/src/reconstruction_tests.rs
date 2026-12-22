use crate::reconstruction;
use crate::runner;
use eframe::glow;
use glow::HasContext;
use std::{
    ffi::{c_char, c_void, CStr},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
type P = *mut c_void;
#[link(name = "dl")]
extern "C" {
    fn dlopen(n: *const c_char, f: i32) -> P;
    fn dlsym(p: P, n: *const c_char) -> P;
    fn dlclose(p: P) -> i32;
}
struct Ui {
    lib: P,
    display: P,
    context: P,
    surface: P,
    get: unsafe extern "system" fn(*const c_char) -> P,
    make: unsafe extern "system" fn(P, P, P, P) -> u32,
    dc: unsafe extern "system" fn(P, P) -> u32,
    ds: unsafe extern "system" fn(P, P) -> u32,
    term: unsafe extern "system" fn(P) -> u32,
}
impl Ui {
    unsafe fn new(es: bool) -> Self {
        let lib = dlopen(c"libEGL.so.1".as_ptr(), 2);
        assert!(!lib.is_null());
        macro_rules! sym {
            ($n:literal,$t:ty) => {{
                let p = dlsym(
                    lib,
                    CStr::from_bytes_with_nul(concat!($n, "\0").as_bytes())
                        .unwrap()
                        .as_ptr(),
                );
                assert!(!p.is_null());
                std::mem::transmute::<P, $t>(p)
            }};
        }
        let get = sym!(
            "eglGetProcAddress",
            unsafe extern "system" fn(*const c_char) -> P
        );
        let platform: unsafe extern "system" fn(u32, P, *const i32) -> P =
            std::mem::transmute(get(c"eglGetPlatformDisplayEXT".as_ptr()));
        let display = platform(0x31dd, std::ptr::null_mut(), std::ptr::null());
        assert!(!display.is_null());
        let init = sym!(
            "eglInitialize",
            unsafe extern "system" fn(P, *mut i32, *mut i32) -> u32
        );
        assert_ne!(init(display, std::ptr::null_mut(), std::ptr::null_mut()), 0);
        let bind = sym!("eglBindAPI", unsafe extern "system" fn(u32) -> u32);
        assert_ne!(bind(if es { 0x30a0 } else { 0x30a2 }), 0);
        let choose = sym!(
            "eglChooseConfig",
            unsafe extern "system" fn(P, *const i32, *mut P, i32, *mut i32) -> u32
        );
        let mut config = std::ptr::null_mut();
        let mut count = 0;
        assert_ne!(
            choose(
                display,
                [
                    0x3033,
                    1,
                    0x3040,
                    if es { 4 } else { 8 },
                    0x3024,
                    8,
                    0x3023,
                    8,
                    0x3022,
                    8,
                    0x3038
                ]
                .as_ptr(),
                &mut config,
                1,
                &mut count
            ),
            0
        );
        assert_ne!(count, 0);
        let cs = sym!(
            "eglCreatePbufferSurface",
            unsafe extern "system" fn(P, P, *const i32) -> P
        );
        let surface = cs(display, config, [0x3057, 1, 0x3056, 1, 0x3038].as_ptr());
        assert!(!surface.is_null());
        let cc = sym!(
            "eglCreateContext",
            unsafe extern "system" fn(P, P, P, *const i32) -> P
        );
        let ca = if es {
            vec![0x3098, 3, 0x3038]
        } else {
            // Eframe's desktop context uses modern core GL. The producer keeps
            // its independent compatibility context inside the same share group.
            vec![0x3098, 3, 0x30fb, 3, 0x30fd, 1, 0x3038]
        };
        let context = cc(display, config, std::ptr::null_mut(), ca.as_ptr());
        assert!(!context.is_null());
        let make = sym!(
            "eglMakeCurrent",
            unsafe extern "system" fn(P, P, P, P) -> u32
        );
        assert_ne!(make(display, surface, surface, context), 0);
        Self {
            lib,
            display,
            context,
            surface,
            get,
            make,
            dc: sym!("eglDestroyContext", unsafe extern "system" fn(P, P) -> u32),
            ds: sym!("eglDestroySurface", unsafe extern "system" fn(P, P) -> u32),
            term: sym!("eglTerminate", unsafe extern "system" fn(P) -> u32),
        }
    }
}
impl Drop for Ui {
    fn drop(&mut self) {
        unsafe {
            (self.make)(
                self.display,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            (self.dc)(self.display, self.context);
            (self.ds)(self.display, self.surface);
            (self.term)(self.display);
            dlclose(self.lib);
        }
    }
}
fn frame(
    source: pocket_gles::gpu::SharedContextSource,
    w: u32,
    h: u32,
    policy: u8,
    level: u32,
) -> runner::FrameSnapshot {
    std::thread::spawn(move || {
        pocket_gles::gpu::with_shared_context_source(Some(source.clone()), || {
            let mut c = pocket_gles::context::Context::new_rgb565(w, h);
            c.set_internal_resolution(policy);
            c.enable_gpu().unwrap();
            c.clear_color = [0.13, 0.54, 0.81, 0.25];
            c.clear_depth = 0.75;
            c.clear(pocket_gles::GL_COLOR_BUFFER_BIT | pocket_gles::GL_DEPTH_BUFFER_BIT);
            c.clear_depth = 0.25;
            for (rect, color) in [
                ((0, 0, w as i32 / 2, h as i32 / 2), [0.97, 0.12, 0.37, 0.]),
                (
                    (w as i32 / 2, h as i32 / 2, w as i32 / 2, h as i32 / 2),
                    [0.19, 0.94, 0.21, 1.],
                ),
                ((w as i32 / 3, 0, 1, h as i32), [1., 1., 1., 0.]),
            ] {
                c.state.scissor = Some(rect);
                c.clear_color = color;
                c.clear(pocket_gles::GL_COLOR_BUFFER_BIT | pocket_gles::GL_DEPTH_BUFFER_BIT);
            }
            let mut fb = pocket_core::kernel::Framebuffer::new(w, h);
            c.present_rgb565(&mut fb.pixels);
            fb.mark_dirty();
            let mut high = Vec::new();
            if let Some((pw, ph)) = c.scaled_display_rgba_into(&mut high) {
                fb.set_render_presentation_rgba(pw, ph, high);
            }
            fb.set_backlight_level(level);
            let mut rgba = Vec::new();
            fb.snapshot_presentation_rgba8888_into(&mut rgba);
            let shared = c.snapshot_shared_frame();
            assert!(shared.is_some());
            let provider = Arc::new(
                pocket_core::winceapi::gles::deferred_frame::GlesCpuPixelSource::new(
                    shared.as_ref().unwrap().clone(),
                    source.clone(),
                    (w, h),
                )
                .unwrap(),
            );
            let mut checked =
                pocket_core::kernel::framebuffer::deferred::DeferredFramebuffer::new(fb).unwrap();
            checked.publish_gpu(provider).unwrap();
            let mut snapshot =
                runner::FrameSnapshot::from_shared(&checked, shared.unwrap()).unwrap();
            assert!(snapshot.rgba.is_empty());
            assert!(!checked.cpu_resident());
            assert!(snapshot.deferred.as_ref().unwrap().cached_rgba().is_none());
            // Keep an independently computed CPU reference for pixel comparisons.
            snapshot.rgba = rgba;
            snapshot
        })
    })
    .join()
    .unwrap()
}
unsafe fn output(gl: &glow::Context, w: i32, h: i32) -> (glow::Texture, glow::Framebuffer) {
    let t = gl.create_texture().unwrap();
    gl.bind_texture(glow::TEXTURE_2D, Some(t));
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA8 as i32,
        w,
        h,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        None,
    );
    let f = gl.create_framebuffer().unwrap();
    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(f));
    gl.framebuffer_texture_2d(
        glow::FRAMEBUFFER,
        glow::COLOR_ATTACHMENT0,
        glow::TEXTURE_2D,
        Some(t),
        0,
    );
    assert_eq!(
        gl.check_framebuffer_status(glow::FRAMEBUFFER),
        glow::FRAMEBUFFER_COMPLETE
    );
    (t, f)
}
unsafe fn paint(
    gl: &glow::Context,
    r: &mut reconstruction::Reconstruction,
    f: &runner::FrameSnapshot,
    filter: i32,
    uv: [f32; 6],
    target: glow::Framebuffer,
) -> Vec<u8> {
    paint_impl(gl, r, f, filter, uv, target, false)
}
unsafe fn paint_impl(
    gl: &glow::Context,
    r: &mut reconstruction::Reconstruction,
    f: &runner::FrameSnapshot,
    filter: i32,
    uv: [f32; 6],
    target: glow::Framebuffer,
    masked: bool,
) -> Vec<u8> {
    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
    gl.viewport(0, 0, 96, 64);
    for cap in [
        glow::BLEND,
        glow::DEPTH_TEST,
        glow::CULL_FACE,
        glow::SCISSOR_TEST,
        glow::DITHER,
    ] {
        gl.disable(cap);
    }
    gl.color_mask(true, true, true, true);
    gl.clear_color(0., 0., 0., 1.);
    gl.clear(glow::COLOR_BUFFER_BIT);
    if masked {
        gl.viewport(3, 2, 88, 59);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(11, 7, 73, 49);
        gl.color_mask(true, false, true, false);
    }
    r.queue(f, filter);
    repaint(gl, r, filter, uv)
}
unsafe fn repaint(
    gl: &glow::Context,
    r: &mut reconstruction::Reconstruction,
    filter: i32,
    uv: [f32; 6],
) -> Vec<u8> {
    r.paint(gl, uv, filter);
    read_output(gl)
}
unsafe fn read_output(gl: &glow::Context) -> Vec<u8> {
    let mut pixels = vec![0; 96 * 64 * 4];
    gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
    gl.read_pixels(
        0,
        0,
        96,
        64,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelPackData::Slice(&mut pixels),
    );
    assert_eq!(gl.get_error(), glow::NO_ERROR);
    pixels
}
#[test]
#[ignore = "requires native EGL desktop GL/GLES"]
fn window_depth_tracks_the_displayed_image_and_selection() {
    unsafe {
        for es in [false, true] {
            let ui = Ui::new(es);
            let gl =
                glow::Context::from_loader_function_cstr(|n| (ui.get)(n.as_ptr()).cast_const());
            let mut owner = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            let mut r = reconstruction::Reconstruction::new(
                &gl,
                Some(owner.consumer()),
                Default::default(),
                true,
            )
            .unwrap();
            let (texture, target) = output(&gl, 96, 64);
            let uv = [0., 0., 1., 0., 0., 1.];
            let mut first = frame(owner.source(), 48, 32, 1, 11);
            assert!(!first.shared.as_ref().unwrap().has_depth());
            let plain = paint(&gl, &mut r, &first, 0, uv, target);
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("Probe.glsl");
            std::fs::write(&file, "vec3 pocketEffect(vec3 c, vec2 uv, vec2 t) { return vec3(pocketDepth(uv), c.g, c.b); }").unwrap();
            r.external.request(&file, &Default::default());
            assert_eq!(plain, repaint(&gl, &mut r, 0, uv));
            let mut next = frame(owner.source(), 48, 32, 1, 11);
            assert!(next.shared.as_ref().unwrap().has_depth());
            next.rgba.clear();
            let pixels = paint(&gl, &mut r, &next, 0, uv, target);
            assert_eq!(pixels, repaint(&gl, &mut r, 0, uv));
            assert!(next.deferred.as_ref().unwrap().cached_rgba().is_none());
            // GL reads bottom-up. The first scissor covers the bottom left.
            assert_eq!([pixels[0], pixels[96 * 63 * 4]], [64, 191]);
            let rotated = repaint(&gl, &mut r, 0, [0., 1., 0., -1., 1., 0.]);
            assert_eq!([rotated[0], rotated[95 * 4]], [191, 64]);
            std::fs::write(
                &file,
                "vec3 pocketEffect(vec3 c, vec2 u, vec2 t) { return missing; }",
            )
            .unwrap();
            r.external.request(&file, &Default::default());
            assert_eq!(pixels, repaint(&gl, &mut r, 0, uv));
            assert!(r.external.take_notice().unwrap().contains("rejected"));
            first.shared = None;
            assert_eq!(paint(&gl, &mut r, &first, 0, uv, target), plain);
            assert_eq!(paint(&gl, &mut r, &next, 0, uv, target), pixels);
            paint(&gl, &mut r, &first, 6, uv, target);
            assert!(!r.depth_requested && r.depth_frame.is_none());
            assert_eq!(paint(&gl, &mut r, &next, 0, uv, target), pixels);
            assert!(r.external.forget(&file, false));
            assert_eq!(repaint(&gl, &mut r, 0, uv), plain);
            std::fs::write(
                &file,
                "vec3 pocketEffect(vec3 c, vec2 u, vec2 t) { return c; }",
            )
            .unwrap();
            r.external.request(&file, &Default::default());
            assert_eq!(repaint(&gl, &mut r, 0, uv), plain);
            assert!(r.external.effect().is_some() && r.external.depth_location().is_none());
            assert!(!frame(owner.source(), 48, 32, 1, 11)
                .shared
                .unwrap()
                .has_depth());
            // Exercise the same import and parameter updates as Game Options.
            let preset = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/shaders/Retro/DepthAtmosphere.glslp");
            crate::shader_library::install(dir.path(), &preset).unwrap();
            let name = "DepthAtmosphere.glslp";
            let mut values: pocket_library::shader_preset::Values =
                serde_json::from_str(r#"{"DEPTH_START":0.3,"DEPTH_END":0.7,"HAZE":1,"BLUR":0}"#)
                    .unwrap();
            r.external.select(dir.path(), name, &values);
            // Without depth skip even the preset's linear filter.
            assert_eq!(paint(&gl, &mut r, &first, 0, uv, target), plain);
            assert!(r.depth_requested);
            let fog = paint(&gl, &mut r, &next, 1, uv, target);
            assert_eq!(&fog[..4], &plain[..4]);
            assert_eq!(&fog[96 * 63 * 4..][..4], &[184, 209, 237, 255]);
            assert!(r
                .external
                .take_notice()
                .unwrap()
                .starts_with("Shader loaded"));
            values.insert("HAZE".into(), 0.into());
            r.external.select(dir.path(), name, &values);
            let neutral = repaint(&gl, &mut r, 1, uv);
            values.insert("BLUR".into(), 2.into());
            r.external.select(dir.path(), name, &values);
            let blurred = repaint(&gl, &mut r, 1, uv);
            assert!(blurred != neutral && blurred != fog);
            assert!(
                r.external.take_notice().is_none(),
                "parameter changes relinked"
            );
            assert_eq!(paint(&gl, &mut r, &first, 1, uv, target), neutral);
            assert!(next.deferred.as_ref().unwrap().cached_rgba().is_none());
            r.end_session();
            assert!(!r.depth_requested && r.depth_frame.is_none());
            r.destroy(&gl);
            gl.delete_framebuffer(target);
            gl.delete_texture(texture);
            owner.close();
        }
    }
}

#[test]
#[ignore = "requires native EGL desktop GL/GLES; compares real presenter paths"]
fn presenter_shared_and_cpu_paths_match_all_gpu_filters_and_fallbacks() {
    unsafe {
        for es in [false, true] {
            let ui = Ui::new(es);
            let gl =
                glow::Context::from_loader_function_cstr(|n| (ui.get)(n.as_ptr()).cast_const());
            println!("UI {}", gl.get_parameter_string(glow::VERSION));
            let mut owner = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            let policy = Arc::new(AtomicBool::new(false));
            let mut shared = reconstruction::Reconstruction::new(
                &gl,
                Some(owner.consumer()),
                policy.clone(),
                true,
            )
            .unwrap();
            assert!(policy.load(Ordering::Relaxed));
            let mut cpu = reconstruction::Reconstruction::new(
                &gl,
                None,
                Arc::new(AtomicBool::new(false)),
                true,
            )
            .unwrap();
            let (t, out) = output(&gl, 96, 64);
            let rotations = [
                [0., 0., 1., 0., 0., 1.],
                [0., 1., 0., -1., 1., 0.],
                [1., 1., -1., 0., 0., -1.],
                [1., 0., 0., 1., -1., 0.],
            ];
            for ((w, h), scale, level) in [
                ((320, 240), 1, 11),
                ((240, 320), 1, 1),
                ((320, 240), 5, 21),
                ((240, 320), 5, 31),
            ] {
                let f = frame(owner.source(), w, h, scale, level);
                let mut plain = f.clone();
                plain.shared = None;
                let mut gpu_only = f.clone();
                gpu_only.rgba.clear();
                for filter in [0, 1, 2, 3, 4, 5, 7] {
                    for uv in rotations {
                        let a = paint(&gl, &mut shared, &f, filter, uv, out);
                        let b = paint(&gl, &mut cpu, &plain, filter, uv, out);
                        assert_eq!(
                            a, b,
                            "es={es} {w}x{h} policy={scale} filter={filter} rotation={uv:?}"
                        );
                        let no_readback = paint(&gl, &mut shared, &gpu_only, filter, uv, out);
                        assert_eq!(no_readback, b, "GPU-only presenter differs");
                        assert!(policy.load(Ordering::Relaxed));
                        assert_eq!(
                            shared.reported_path,
                            Some(super::PresentationPath::GpuShared)
                        );
                        assert_eq!(
                            cpu.reported_path,
                            Some(super::PresentationPath::Cpu {
                                reason: "no_shared_frame_supplied",
                                format: "RGBA8",
                            })
                        );
                        assert!(
                            gpu_only.deferred.as_ref().unwrap().cached_rgba().is_none(),
                            "GPU presentation unexpectedly materialized CPU pixels"
                        );
                    }
                }
                let lazy = gpu_only.clone();
                let filtered = paint(&gl, &mut shared, &lazy, 6, rotations[0], out);
                let expected = paint(&gl, &mut cpu, &plain, 6, rotations[0], out);
                assert_eq!(
                    filtered, expected,
                    "lazy CPU xBRZ differs: es={es} {w}x{h} scale={scale}"
                );
                assert!(lazy.deferred.as_ref().unwrap().cached_rgba().is_some());
                assert!(!policy.load(Ordering::Relaxed));
            }
            let f = frame(owner.source(), 320, 240, 1, 11);
            let mut plain = f.clone();
            plain.shared = None;
            let a = paint_impl(&gl, &mut shared, &f, 0, rotations[0], out, true);
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let mut mask = [0; 4];
            gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
            assert_eq!(viewport, [3, 2, 88, 59]);
            assert_eq!(mask, [1, 0, 1, 0]);
            assert!(gl.is_enabled(glow::SCISSOR_TEST));
            let b = paint_impl(&gl, &mut cpu, &plain, 0, rotations[0], out, true);
            assert_eq!(a, b, "shared conversion did not preserve UI state");
            let mut wrong = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            let failed = Arc::new(AtomicBool::new(false));
            let mut fallback = reconstruction::Reconstruction::new(
                &gl,
                Some(wrong.consumer()),
                failed.clone(),
                true,
            )
            .unwrap();
            let mut lazy = f.clone();
            lazy.rgba.clear();
            assert!(lazy.deferred.as_ref().unwrap().cached_rgba().is_none());
            assert_eq!(
                paint(&gl, &mut fallback, &lazy, 3, rotations[0], out),
                paint(&gl, &mut cpu, &plain, 3, rotations[0], out)
            );
            assert!(!failed.load(Ordering::Relaxed));
            assert_eq!(lazy.cpu_rgba().unwrap().as_ref(), f.rgba);
            assert!(lazy.deferred.as_ref().unwrap().cached_rgba().is_some());
            assert_eq!(
                paint(&gl, &mut fallback, &plain, 1, rotations[0], out),
                paint(&gl, &mut cpu, &plain, 1, rotations[0], out)
            );
            assert!(!failed.load(Ordering::Relaxed));
            fallback.destroy(&gl);
            wrong.close();
            owner.close();
            assert_eq!(
                paint(&gl, &mut shared, &lazy, 0, rotations[0], out),
                paint(&gl, &mut cpu, &plain, 0, rotations[0], out)
            );
            assert!(!policy.load(Ordering::Relaxed));
            shared.destroy(&gl);
            cpu.destroy(&gl);
            gl.delete_framebuffer(out);
            gl.delete_texture(t);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
    }
}

#[repr(C)]
struct ThreadTime {
    seconds: std::ffi::c_long,
    nanos: std::ffi::c_long,
}
extern "C" {
    fn clock_gettime(clock: i32, out: *mut ThreadTime) -> i32;
}
fn thread_cpu_ns() -> u64 {
    let mut t = ThreadTime {
        seconds: 0,
        nanos: 0,
    };
    assert_eq!(unsafe { clock_gettime(3, &mut t) }, 0);
    t.seconds as u64 * 1_000_000_000 + t.nanos as u64
}

// Synthetic steady-state benchmark, explicitly opt-in. No guest ARM execution,
// vsync or game pacing. Source and UI CPU omit Mesa worker CPU; wall time drains
// the final UI GPU queue. Context setup/drop and six warmup frames are excluded.
#[test]
#[ignore = "requires native GL/GLES; injects recoverable presentation failures"]
fn presenter_keeps_last_image_when_shared_and_cpu_paths_both_fail() {
    #[derive(Debug)]
    struct FailedSource {
        logical: (u32, u32),
        native: (u32, u32),
    }
    impl pocket_core::kernel::framebuffer::deferred::CpuPixelSource for FailedSource {
        fn logical_size(&self) -> (u32, u32) {
            self.logical
        }
        fn native_size(&self) -> (u32, u32) {
            self.native
        }
        fn materialize(
            &self,
        ) -> Result<pocket_core::kernel::framebuffer::deferred::MaterializedPixels, String>
        {
            Err("injected unavailable GPU source".into())
        }
    }
    unsafe {
        for es in [false, true] {
            let ui = Ui::new(es);
            let gl =
                glow::Context::from_loader_function_cstr(|n| (ui.get)(n.as_ptr()).cast_const());
            let mut owner = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            let policy = Arc::new(AtomicBool::new(false));
            let mut presenter = reconstruction::Reconstruction::new(
                &gl,
                Some(owner.consumer()),
                policy.clone(),
                true,
            )
            .unwrap();
            let mut reference = reconstruction::Reconstruction::new(
                &gl,
                None,
                Arc::new(AtomicBool::new(false)),
                false,
            )
            .unwrap();
            let (texture, out) = output(&gl, 96, 64);
            let uv = [0., 0., 1., 0., 0., 1.];
            let old = frame(owner.source(), 320, 240, 1, 11);
            let mut plain = old.clone();
            plain.shared = None;
            let expected = paint(&gl, &mut reference, &plain, 0, uv, out);
            assert_eq!(paint(&gl, &mut presenter, &plain, 0, uv, out), expected);
            assert!(
                presenter.staging.is_none(),
                "unused shared capability changed CPU upload path"
            );
            assert_eq!(paint(&gl, &mut presenter, &old, 0, uv, out), expected);
            assert!(
                reference.staging.is_none(),
                "CPU-only path allocated a spare texture"
            );
            let current = presenter.texture;
            let valid_size = presenter.size;
            let next = frame(owner.source(), 320, 240, 5, 21);
            let mut unreadable = next.clone();
            unreadable.rgba.clear();
            unreadable.deferred = Some(Arc::new(
                pocket_core::kernel::framebuffer::deferred::DeferredPresentation::new(
                    Arc::new(FailedSource {
                        logical: (320, 240),
                        native: (next.texture_width, next.texture_height),
                    }),
                    21,
                )
                .unwrap(),
            ));
            // Failure occurs after reallocating the larger spare attachment.
            // The displayed texture must remain untouched, even if CPU fallback fails.
            let program = presenter.copy_program.unwrap();
            gl.delete_program(program);
            assert_eq!(
                paint(&gl, &mut presenter, &unreadable, 0, uv, out),
                expected
            );
            presenter.copy_program = None; // Already deleted for the injection.
            assert_eq!(presenter.texture, current);
            assert_eq!(
                presenter.reported_path,
                Some(super::PresentationPath::Retained(
                    "gpu_and_cpu_frame_unavailable"
                ))
            );
            assert_eq!(presenter.size, valid_size);
            assert!(!policy.load(Ordering::Relaxed));
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            // A later valid CPU upload must recover and commit the new native size.
            let mut next_cpu = next.clone();
            next_cpu.shared = None;
            let expected_next = paint(&gl, &mut reference, &next_cpu, 0, uv, out);
            assert_eq!(
                paint(&gl, &mut presenter, &next_cpu, 0, uv, out),
                expected_next
            );
            assert_eq!(presenter.size, [next.texture_width, next.texture_height]);
            let current = presenter.texture;
            let mut rejected = next_cpu.clone();
            rejected.texture_width = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) as u32 + 1;
            rejected.texture_height = 1;
            rejected.rgba = vec![0; rejected.texture_width as usize * 4];
            rejected.deferred = None;
            assert_eq!(
                paint(&gl, &mut presenter, &rejected, 0, uv, out),
                expected_next
            );
            assert_eq!(
                presenter.texture, current,
                "failed CPU upload replaced displayed image"
            );
            assert_eq!(presenter.size, [next.texture_width, next.texture_height]);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            assert_eq!(paint(&gl, &mut presenter, &plain, 0, uv, out), expected);
            presenter.destroy(&gl);
            reference.destroy(&gl);
            owner.close();
            gl.delete_framebuffer(out);
            gl.delete_texture(texture);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
    }
}

#[test]
#[ignore = "requires native EGL context destruction/recreation"]
fn presenter_recreates_from_cached_pixels_without_reusing_old_gpu_names() {
    unsafe {
        for es in [false, true] {
            let previous = Ui::new(es);
            let mut old_owner = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            let mut saved = frame(old_owner.source(), 320, 240, 5, 21);
            let expected = saved.rgba.clone();
            saved.rgba.clear();
            assert_eq!(saved.cpu_rgba().unwrap().as_ref(), expected);
            let mut uncached = frame(old_owner.source(), 320, 240, 1, 11);
            uncached.rgba.clear();
            assert!(uncached.deferred.as_ref().unwrap().cached_rgba().is_none());
            old_owner.close();
            drop(previous); // Destroy the actual old context/surface/display.
            let next = Ui::new(es);
            let gl =
                glow::Context::from_loader_function_cstr(|n| (next.get)(n.as_ptr()).cast_const());
            let mut owner = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            assert!(
                uncached.cpu_only().is_err(),
                "uncached pixels resurrected from a dead share group"
            );
            assert!(uncached.deferred.as_ref().unwrap().cached_rgba().is_none());
            let captured = crate::app::filtered_snapshot_image(
                &saved,
                1,
                image::imageops::FilterType::Nearest,
            )
            .unwrap();
            assert_eq!(
                (captured.width(), captured.height()),
                (saved.texture_width, saved.texture_height)
            );
            assert_eq!(captured.into_raw(), expected);
            let detached = saved.cpu_only().unwrap();
            assert!(detached.shared.is_none() && detached.deferred.is_none());
            assert_eq!(detached.rgba, expected);
            let policy = Arc::new(AtomicBool::new(false));
            let mut recreated = reconstruction::Reconstruction::new(
                &gl,
                Some(owner.consumer()),
                policy.clone(),
                true,
            )
            .unwrap();
            let mut reference = reconstruction::Reconstruction::new(
                &gl,
                None,
                Arc::new(AtomicBool::new(false)),
                false,
            )
            .unwrap();
            let (texture, out) = output(&gl, 96, 64);
            let uv = [0., 0., 1., 0., 0., 1.];
            assert!(recreated.smaa.is_none());
            for filter in [0, 5, 6, 7] {
                assert_eq!(
                    paint(&gl, &mut recreated, &detached, filter, uv, out),
                    paint(&gl, &mut reference, &detached, filter, uv, out)
                );
                assert_eq!(recreated.smaa.is_some(), filter != 0);
            }
            assert!(
                policy.load(Ordering::Relaxed),
                "old share group disabled new GPU capability"
            );
            assert!(
                recreated.staging.is_none(),
                "detached CPU frame attempted stale GPU conversion"
            );
            let fresh = frame(owner.source(), 320, 240, 1, 11);
            let mut plain = fresh.clone();
            plain.shared = None;
            let mut lazy = fresh.clone();
            lazy.rgba.clear();
            assert_eq!(
                paint(&gl, &mut recreated, &lazy, 3, uv, out),
                paint(&gl, &mut reference, &plain, 3, uv, out)
            );
            assert!(lazy.deferred.as_ref().unwrap().cached_rgba().is_none());
            assert!(policy.load(Ordering::Relaxed));
            recreated.destroy(&gl);
            reference.destroy(&gl);
            owner.close();
            gl.delete_framebuffer(out);
            gl.delete_texture(texture);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
    }
}

#[test]
#[ignore = "native EGL benchmark; run alone with --nocapture --test-threads=1"]
fn presenter_benchmark_current_cpu_and_shared_transport() {
    unsafe {
        const WARM: usize = 6;
        const COUNT: usize = 24;
        for es in [false, true] {
            let ui = Ui::new(es);
            let gl =
                glow::Context::from_loader_function_cstr(|n| (ui.get)(n.as_ptr()).cast_const());
            let mut owner = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            let shared_policy = Arc::new(AtomicBool::new(false));
            let mut gpu = reconstruction::Reconstruction::new(
                &gl,
                Some(owner.consumer()),
                shared_policy.clone(),
                true,
            )
            .unwrap();
            let mut cpu = reconstruction::Reconstruction::new(
                &gl,
                None,
                Arc::new(AtomicBool::new(false)),
                true,
            )
            .unwrap();
            let (texture, target) = output(&gl, 960, 720);
            for scale in [1u8, 5] {
                // Alternate the order to reduce warm-cache/order bias.
                let order = match std::env::var("POCKET_PRESENTER_BENCH_ORDER")
                    .unwrap_or_default()
                    .as_str()
                {
                    "rotate1" => [1, 2, 0, 0, 2, 1],
                    "rotate2" => [2, 0, 1, 1, 0, 2],
                    _ => [0, 1, 2, 2, 1, 0],
                };
                for mode in order {
                    let use_shared = mode != 0;
                    let source = owner.source();
                    let barrier = Arc::new(std::sync::Barrier::new(2));
                    let (send, receive) = std::sync::mpsc::sync_channel(1);
                    let (ack, acked) = std::sync::mpsc::sync_channel(1);
                    let (stats, received_stats) = std::sync::mpsc::sync_channel(1);
                    let (stop, stopping) = std::sync::mpsc::sync_channel(1);
                    let worker = std::thread::spawn({
                        let barrier = barrier.clone();
                        move || {
                            pocket_gles::gpu::with_shared_context_source(Some(source), || {
                                let mut c = pocket_gles::context::Context::new_rgb565(320, 240);
                                c.set_internal_resolution(scale);
                                c.enable_gpu().unwrap();
                                let mut fb = pocket_core::kernel::Framebuffer::new(320, 240);
                                let mut started = 0;
                                for index in 0..WARM + COUNT {
                                    if index == WARM {
                                        barrier.wait();
                                        started = thread_cpu_ns();
                                    }
                                    c.state.scissor = None;
                                    c.clear_color =
                                        [0.2 + (index % 50) as f32 / 100., 0.54, 0.81, 1.];
                                    c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
                                    c.state.scissor = Some((80, 60, 160, 120));
                                    c.clear_color = [0.9, 0.2, 0.4, 1.];
                                    c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
                                    let (rgba, shared, (tw, th)) = if mode == 2 {
                                        let shared = c
                                            .snapshot_shared_frame()
                                            .expect("GPU-only export failed");
                                        let size = shared.size();
                                        (Vec::new(), Some(shared), size)
                                    } else {
                                        let mut high = fb.take_render_pixels();
                                        c.present_rgb565(&mut fb.pixels);
                                        let physical = c.scaled_display_rgba_into(&mut high);
                                        fb.mark_dirty();
                                        if let Some((w, h)) = physical {
                                            fb.set_render_presentation_rgba(w, h, high);
                                        }
                                        let mut rgba = Vec::new();
                                        fb.snapshot_presentation_rgba8888_into(&mut rgba);
                                        let shared =
                                            if use_shared {
                                                Some(c.snapshot_shared_frame().expect(
                                                    "benchmark did not use shared transport",
                                                ))
                                            } else {
                                                None
                                            };
                                        let (tw, th) = fb.presentation_size();
                                        (rgba, shared, (tw, th))
                                    };
                                    send.send(runner::FrameSnapshot {
                                        image_id: runner::FrameSnapshot::next_image_id(),
                                        presentation_stats: Default::default(),
                                        width: 320,
                                        height: 240,
                                        texture_width: tw,
                                        texture_height: th,
                                        rgba,
                                        text_input: false,
                                        shared,
                                        deferred: None,
                                        backlight: 11,
                                        rgb565: None,
                                    })
                                    .unwrap();
                                    acked.recv().unwrap();
                                }
                                stats.send(thread_cpu_ns() - started).unwrap();
                                // Keep native resources alive until the measured final UI
                                // queue drain, excluding context teardown from this result.
                                stopping.recv().unwrap();
                            })
                        }
                    });
                    let renderer = if use_shared { &mut gpu } else { &mut cpu };
                    let mut start_cpu = 0;
                    let mut wall = None;
                    for index in 0..WARM + COUNT {
                        if index == WARM {
                            gl.finish();
                            barrier.wait();
                            start_cpu = thread_cpu_ns();
                            wall = Some(std::time::Instant::now());
                        }
                        let frame = receive.recv().unwrap();
                        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
                        gl.viewport(0, 0, 960, 720);
                        for cap in [
                            glow::BLEND,
                            glow::DEPTH_TEST,
                            glow::CULL_FACE,
                            glow::SCISSOR_TEST,
                            glow::DITHER,
                        ] {
                            gl.disable(cap);
                        }
                        gl.color_mask(true, true, true, true);
                        renderer.queue(&frame, 1);
                        renderer.paint(&gl, [0., 0., 1., 0., 0., 1.], 1);
                        gl.flush();
                        if use_shared {
                            assert!(
                                shared_policy.load(Ordering::Relaxed),
                                "benchmark silently fell back to CPU"
                            );
                        }
                        drop(frame);
                        ack.send(()).unwrap();
                    }
                    gl.finish();
                    let wall_ms = wall.unwrap().elapsed().as_secs_f64() * 1000. / COUNT as f64;
                    let ui_cpu = (thread_cpu_ns() - start_cpu) as f64 / 1_000_000. / COUNT as f64;
                    let source_cpu =
                        received_stats.recv().unwrap() as f64 / 1_000_000. / COUNT as f64;
                    stop.send(()).unwrap();
                    worker.join().unwrap();
                    println!("PRESENTER_BENCH api={} scale={} path={} producer_cpu_ms={source_cpu:.5} ui_cpu_ms={ui_cpu:.5} sum_cpu_ms={:.5} wall_ms={wall_ms:.5}",if es{"gles"}else{"gl_core"},if scale==1{1}else{4},if mode==2 {"gpu_only"}else if use_shared {"shared"}else{"cpu"},source_cpu+ui_cpu);
                    assert_eq!(gl.get_error(), glow::NO_ERROR);
                }
            }
            gpu.destroy(&gl);
            cpu.destroy(&gl);
            owner.collect_retired_frames().unwrap();
            owner.close();
            gl.delete_framebuffer(target);
            gl.delete_texture(texture);
        }
    }
}

#[test]
#[ignore = "requires native EGL desktop GL/GLES"]
fn displayed_identity_follows_painted_image_not_queued_or_failed_frames() {
    unsafe {
        for es in [false, true] {
            let ui = Ui::new(es);
            let gl =
                glow::Context::from_loader_function_cstr(|n| (ui.get)(n.as_ptr()).cast_const());
            let mut renderer = reconstruction::Reconstruction::new(
                &gl,
                None,
                Arc::new(AtomicBool::new(false)),
                true,
            )
            .unwrap();
            let (texture, target) = output(&gl, 96, 64);
            let make = || runner::FrameSnapshot {
                image_id: runner::FrameSnapshot::next_image_id(),
                presentation_stats: Default::default(),
                width: 2,
                height: 2,
                texture_width: 2,
                texture_height: 2,
                rgba: vec![255; 16],
                text_input: false,
                shared: None,
                deferred: None,
                backlight: 11,
                rgb565: None,
            };
            let a = make();
            let b = make();
            assert_ne!(a.image_id, b.image_id);
            assert_eq!(a.clone().image_id, a.image_id);
            assert_eq!(a.cpu_only().unwrap().image_id, a.image_id);
            renderer.queue(&a, 1);
            renderer.queue(&b, 1); // a is abandoned before paint.
            assert_eq!(renderer.drawn_image_id(), None);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
            gl.viewport(0, 0, 96, 64);
            renderer.paint(&gl, [0., 0., 1., 0., 0., 1.], 1);
            assert_eq!(renderer.drawn_image_id(), Some(b.image_id));
            renderer.paint(&gl, [0., 1., 0., -1., 1., 0.], 0); // Rotation/filter repaint.
            assert_eq!(renderer.drawn_image_id(), Some(b.image_id));
            let mut broken = make();
            broken.rgba.clear();
            renderer.queue(&broken, 1);
            renderer.paint(&gl, [0., 0., 1., 0., 0., 1.], 1);
            assert_eq!(
                renderer.drawn_image_id(),
                Some(b.image_id),
                "failed fallback retains old identity"
            );
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            renderer.destroy(&gl);
            gl.delete_framebuffer(target);
            gl.delete_texture(texture);
        }
    }
}
#[test]
#[ignore = "requires native EGL desktop GL/GLES"]
fn libretro_presets_rotate_filter_and_recover() {
    unsafe {
        for es in [false, true] {
            let ui = Ui::new(es);
            let gl =
                glow::Context::from_loader_function_cstr(|n| (ui.get)(n.as_ptr()).cast_const());
            let mut owner = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            let mut r = reconstruction::Reconstruction::new(
                &gl,
                Some(owner.consumer()),
                Arc::new(AtomicBool::new(false)),
                true,
            )
            .unwrap();
            let (texture, target) = output(&gl, 96, 64);
            let f = frame(owner.source(), 40, 30, 1, 11);
            let uv = [0., 1., 0., -1., 1., 0.];
            let dir = tempfile::tempdir().unwrap();
            let examples =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/shaders");
            let retro = examples.join("Retro");
            let root = dir.path();
            for name in ["Linear.glslp", "Nearest.glslp"] {
                crate::shader_library::install(root, &retro.join(name)).unwrap();
            }
            crate::shader_library::install(root, &retro.join("DetailColor.glslp")).unwrap();
            let bad = dir.path().join("Bad.glslp");
            std::fs::write(&bad, "shaders=1\nshader0=Bad.glsl").unwrap();
            let source = std::fs::read_to_string(retro.join("shaders/Copy.glsl")).unwrap();
            std::fs::write(
                dir.path().join("Bad.glsl"),
                source
                    .replace("in vec2 uv;", "in vec2 uv; uniform sampler2D PrevTexture;")
                    .replace(
                        "texture(Texture, uv)",
                        "texture(Texture, uv)+texture(PrevTexture,uv)",
                    ),
            )
            .unwrap();
            crate::shader_library::install(root, &bad).unwrap();
            let neutral = pocket_library::shader_preset::Values::from([
                ("DETAIL".into(), 0.into()),
                ("SATURATION".into(), 1.into()),
            ]);
            r.begin_session(1);
            for coords in [
                [0., 0., 1., 0., 0., 1.],
                uv,
                [1., 1., -1., 0., 0., -1.],
                [1., 0., 0., 1., -1., 0.],
            ] {
                let reference = paint(&gl, &mut r, &f, 1, coords, target);
                r.external
                    .select(root, "DetailColor.glslp", &Default::default());
                assert!(r.external.selected("DetailColor.glslp"));
                r.external.tune("DetailColor.glslp", &neutral);
                let identity = repaint(&gl, &mut r, 0, coords);
                let message = r.external.take_notice().unwrap();
                assert!(message.starts_with("Shader loaded"), "{message}");
                assert!(
                    identity
                        .iter()
                        .zip(&reference)
                        .all(|(a, b)| a.abs_diff(*b) <= 1),
                    "Two-pass orientation or color mismatch"
                );
                r.external
                    .select(root, "DetailColor.glslp", &Default::default());
                let enhanced = repaint(&gl, &mut r, 0, coords);
                assert!(enhanced != identity);
                assert!(repaint(&gl, &mut r, 0, coords) == enhanced);
                r.paint_image(&gl, coords, 1, true);
                assert!(read_output(&gl) == reference);
                assert!(repaint(&gl, &mut r, 0, coords) == enhanced);
                assert!(
                    r.external.take_notice().is_none(),
                    "Parameter changes must not relink"
                );
                r.external.tune("DetailColor.glslp", &neutral);
                assert!(repaint(&gl, &mut r, 0, coords) == identity);
                r.external.select(root, "Linear.glslp", &Default::default());
                let result = repaint(&gl, &mut r, 0, coords);
                let notice = r.external.take_notice().unwrap();
                assert!(notice.starts_with("Shader loaded"), "{notice}");
                assert!(result == reference, "identity changed");
                r.external
                    .select(root, "Nearest.glslp", &Default::default());
                let nearest = repaint(&gl, &mut r, 1, coords);
                assert!(r
                    .external
                    .take_notice()
                    .unwrap()
                    .starts_with("Shader loaded"));
                assert!(nearest != result);
                r.external.select(root, "Bad.glslp", &Default::default());
                assert!(repaint(&gl, &mut r, 1, coords) == nearest);
                let error = r.external.take_notice().unwrap();
                assert!(error.contains("PrevTexture"), "{error}");
                // A failed preset must not be recompiled by slider events,
                // or keep the previous effect when the selection is removed.
                assert!(!r.external.selected("Bad.glslp"));
                r.external.tune("Bad.glslp", &neutral);
                assert!(repaint(&gl, &mut r, 1, coords) == nearest);
                assert!(r.external.take_notice().is_none());
                assert!(r.external.forget(&root.join("shaders/Bad.glslp"), true));
                assert!(repaint(&gl, &mut r, 1, coords) == reference);
                // Cancelling a new preview when the saved preset fails to link.
                r.external
                    .select(root, "Nearest.glslp", &Default::default());
                assert!(repaint(&gl, &mut r, 1, coords) == nearest);
                r.external.restore(root, "Bad.glslp", &Default::default());
                assert!(repaint(&gl, &mut r, 1, coords) == reference);
                assert!(r.external.take_notice().unwrap().contains("PrevTexture"));
            }
            // Both passes see the same zero-based count. Rotation and redraws reuse it.
            let counter = root.join("Counter.glslp");
            std::fs::write(
                &counter,
                "shaders=2\nshader0=Counter.glsl\nshader1=Counter.glsl",
            )
            .unwrap();
            let copy = std::fs::read_to_string(retro.join("shaders/Copy.glsl")).unwrap();
            std::fs::write(
                root.join("Counter.glsl"),
                copy.replace("in vec2 uv;", "in vec2 uv; uniform int FrameCount;")
                    .replace(
                        "texture(Texture, uv)",
                        "vec4(float(FrameCount)/255.0, texture(Texture, uv).r, 0.0, 1.0)",
                    ),
            )
            .unwrap();
            crate::shader_library::install(root, &counter).unwrap();
            r.external
                .select(root, "Counter.glslp", &Default::default());
            for index in 0..3 {
                let next = frame(owner.source(), 40, 30, 1, 11);
                let pixels = paint(&gl, &mut r, &next, 1, uv, target);
                assert_eq!(&pixels[..2], &[index, index]);
                let again = repaint(&gl, &mut r, 1, [0., 0., 1., 0., 0., 1.]);
                assert_eq!(&again[..2], &[index, index]);
            }
            // Four passes, repeated inputs, resizing and recovery from an invalid second pass.
            let repeated = root.join("Repeated.glslp");
            std::fs::copy(retro.join("shaders/Copy.glsl"), root.join("Repeat.glsl")).unwrap();
            std::fs::write(
                &repeated,
                concat!(
                    "shaders=4\nshader0=Repeat.glsl\nscale0=2\nshader1=Repeat.glsl\n",
                    "shader2=Repeat.glsl\nshader3=Repeat.glsl"
                ),
            )
            .unwrap();
            crate::shader_library::install(root, &repeated).unwrap();
            r.external
                .select(root, "Repeated.glslp", &Default::default());
            let scaled = paint(&gl, &mut r, &f, 1, uv, target);
            assert!(r
                .external
                .take_notice()
                .unwrap()
                .starts_with("Shader loaded"));
            let second = root.join("Second.glslp");
            std::fs::write(&second, "shaders=2\nshader0=Repeat.glsl\nshader1=Bad.glsl").unwrap();
            crate::shader_library::install(root, &second).unwrap();
            r.external.select(root, "Second.glslp", &Default::default());
            assert!(repaint(&gl, &mut r, 1, uv) == scaled);
            assert!(r.external.take_notice().unwrap().contains("Pass 2"));
            let mut resized = frame(owner.source(), 64, 48, 1, 11);
            resized.shared = None;
            let pixels = paint(&gl, &mut r, &resized, 1, uv, target);
            assert!(pixels != scaled && r.external.take_notice().is_none());
            assert!(r
                .external
                .forget(&root.join("shaders/Repeated.glslp"), false));
            drop(resized);
            // The first pass of a separable scaler follows the rotated viewport's X
            // axis. The host can resize and clip a retained frame without reupload.
            let axes = root.join("Axes.glslp");
            std::fs::write(
                &axes,
                "shaders=2\nshader0=Repeat.glsl\nscale_type_x0=viewport\nshader1=Repeat.glsl",
            )
            .unwrap();
            crate::shader_library::install(root, &axes).unwrap();
            r.external.select(root, "Axes.glslp", &Default::default());
            paint(&gl, &mut r, &f, 1, uv, target);
            assert_eq!(r.external.chain().unwrap().target_sizes(), [[64, 30]]);
            gl.viewport(3, 2, 88, 59);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(5, 7, 24, 16);
            gl.color_mask(true, false, true, false);
            repaint(&gl, &mut r, 1, uv);
            assert_eq!(r.external.chain().unwrap().target_sizes(), [[59, 30]]);
            let mut viewport = [0; 4];
            let mut mask = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
            assert_eq!(viewport, [3, 2, 88, 59]);
            assert_eq!(mask, [1, 0, 1, 0]);
            assert!(gl.is_enabled(glow::SCISSOR_TEST));
            assert_eq!(
                gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING) as u32,
                target.0.get()
            );
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask(true, true, true, true);
            gl.viewport(0, 0, 96, 64);
            r.external.select(root, "", &Default::default());
            for &name in pocket_session::essentials::NAMES {
                r.external.select(root, name, &Default::default());
                repaint(&gl, &mut r, 1, uv);
                let notice = r.external.take_notice().unwrap();
                assert!(
                    notice.starts_with("Shader loaded"),
                    "{name} es={es}: {notice}"
                );
                r.external.select(root, "", &Default::default());
            }
            if let Some(pack) = std::env::var_os("POCKET_GLSL_SHADERS") {
                let full = std::env::var_os("POCKET_SHADER_CATALOGUE").is_some();
                let paths: Vec<_> = if full {
                    include_str!("../../../docs/COMPATIBLE-SHADERS.md")
                        .lines()
                        .filter_map(|line| line.strip_prefix("| `")?.split_once("` | Desktop"))
                        .filter(|(_, row)| !es || row.starts_with(" + ES |"))
                        .map(|(path, _)| path)
                        .collect()
                } else {
                    vec![
                        "nearest.glslp",
                        "bilinear.glslp",
                        "interpolation/sharp-bilinear-simple.glslp",
                        "interpolation/sharp-bilinear.glslp",
                        "sharpen/adaptive-sharpen.glslp",
                        "crt/crt-lottes.glslp",
                        "crt/crt-easymode.glslp",
                        "handheld/lcd3x.glslp",
                        "handheld/lcd-grid.glslp",
                        "xbrz/xbrz-freescale.glslp",
                        "fsr/fsr.glslp",
                        "windowed/lanczos3-fast.glslp",
                        "windowed/lanczos2-fast.glslp",
                    ]
                };
                assert!(!paths.is_empty());
                for path in paths {
                    let home = tempfile::tempdir().unwrap();
                    let root = home.path();
                    let original = std::path::Path::new(&pack).join(path);
                    crate::shader_library::install(root, &original).unwrap();
                    r.external.select(
                        root,
                        original.file_name().unwrap().to_str().unwrap(),
                        &Default::default(),
                    );
                    repaint(&gl, &mut r, 1, uv);
                    let notice = r.external.take_notice().unwrap();
                    assert!(
                        notice.starts_with("Shader loaded"),
                        "{path} es={es}: {notice}"
                    );
                    r.external.select(root, "", &Default::default());
                    assert!(r.external.chain().is_none());
                }
            }
            r.end_session();
            r.collect_session_resources(&gl);
            r.destroy(&gl);
            drop(f);
            owner.close();
            gl.delete_framebuffer(target);
            gl.delete_texture(texture);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
    }
}
#[test]
#[ignore = "requires native EGL desktop GL/GLES"]
fn external_effects_reload_and_restore_on_a_retained_frame() {
    unsafe {
        for es in [false, true] {
            let ui = Ui::new(es);
            let gl =
                glow::Context::from_loader_function_cstr(|n| (ui.get)(n.as_ptr()).cast_const());
            let mut owner = pocket_gles::gpu::ExternalGpuContext::capture_current().unwrap();
            let mut r = reconstruction::Reconstruction::new(
                &gl,
                Some(owner.consumer()),
                Arc::new(AtomicBool::new(false)),
                true,
            )
            .unwrap();
            let (texture, target) = output(&gl, 96, 64);
            let mut f = frame(owner.source(), 320, 240, 1, 11);
            let uv = [0., 1., 0., -1., 1., 0.];
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("test.glsl");
            let examples =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/shaders");
            // Detect an invisible grid, including lines falling between pixel centers.
            for scale in 1..=4 {
                let sample = frame(owner.source(), 96 / scale, 60 / scale, 1, 11);
                let upright = [0., 1., 1., 0., 0., -1.];
                paint(&gl, &mut r, &sample, 0, upright, target);
                gl.viewport(0, 0, 96, 60);
                let plain = repaint(&gl, &mut r, 0, upright);
                r.external
                    .request(&examples.join("PocketLCD.glsl"), &Default::default());
                let lcd = repaint(&gl, &mut r, 0, upright);
                let mut darkened = 0;
                for (src, dst) in plain.chunks_exact(4).zip(lcd.chunks_exact(4)).take(96 * 60) {
                    assert_eq!(src[3], dst[3]);
                    if (0..3).any(|c| src[c].saturating_sub(dst[c]) >= 24) {
                        darkened += 1;
                    }
                }
                assert!(
                    (96 * 60 / 4..96 * 60 * 3 / 4).contains(&darkened),
                    "LCD {scale}x es={es}: {darkened}"
                );
                r.external.disable();
                assert_eq!(repaint(&gl, &mut r, 0, upright), plain);
            }
            for name in ["Detail", "Vibrance", "SoftGlow", "Deband565"] {
                r.external
                    .request(&examples.join(format!("{name}.glsl")), &Default::default());
                paint(&gl, &mut r, &f, 3, uv, target);
                let notice = r.external.take_notice().unwrap();
                assert!(notice.starts_with("Shader loaded"), "{name}: {notice}");
            }
            r.external.disable();
            assert!(f.deferred.as_ref().unwrap().cached_rgba().is_none());
            for filter in [0, 1, 2, 3, 4, 5, 7, 6] {
                if filter == 6 {
                    f.shared = None;
                }
                let color = paint(&gl, &mut r, &f, filter, uv, target);
                let image = r.drawn_image_id();
                let input = r.texture;
                std::fs::write(
                    &file,
                    "vec3 pocketEffect(vec3 c, vec2 uv, vec2 t) { return 1.0 - c; }",
                )
                .unwrap();
                r.external.request(&file, &Default::default());
                let effect = repaint(&gl, &mut r, filter, uv);
                assert!(r
                    .external
                    .take_notice()
                    .unwrap()
                    .starts_with("Shader loaded"));
                for (src, dst) in color.chunks_exact(4).zip(effect.chunks_exact(4)) {
                    for channel in 0..3 {
                        assert!((255 - src[channel]).abs_diff(dst[channel]) <= 1);
                    }
                    assert_eq!(src[3], dst[3]);
                }
                std::fs::write(
                    &file,
                    "vec3 pocketEffect(vec3 c, vec2 uv, vec2 t) { return missing; }",
                )
                .unwrap();
                r.external.request(&file, &Default::default());
                assert_eq!(repaint(&gl, &mut r, filter, uv), effect);
                assert!(r
                    .external
                    .take_notice()
                    .unwrap()
                    .starts_with("Shader rejected"));
                assert_eq!(r.drawn_image_id(), image);
                assert!(!r.external.forget(&dir.path().join("unrelated.glsl"), false));
                assert_eq!(repaint(&gl, &mut r, filter, uv), effect);
                assert!(r.external.forget(&file, false));
                assert_eq!(repaint(&gl, &mut r, filter, uv), color);
                assert_eq!(r.texture, input);
            }
            r.end_session();
            r.collect_session_resources(&gl);
            r.destroy(&gl);
            drop(f);
            owner.close();
            gl.delete_framebuffer(target);
            gl.delete_texture(texture);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
    }
}
