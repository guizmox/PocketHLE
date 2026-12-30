//! OpenGL ES 1.x / EGL 1.0 dispatch for `libGLES_CM.dll` and `libGLES_CL.dll`.
//!
//! Every entry point is registered by name; the ordinal aliases are wired
//! in [`register`] by iterating the ordinal tables, mirroring what
//! [`super::WinCeDispatcher::new`] does for `coredll.dll`.

#[cfg(feature = "experimental-gpu-timing")]
pub use pocket_gles::context::timing;
mod color_capture;
mod egl_config;
use egl_config::SurfaceSpec;
mod snapshot;
pub use snapshot::{capture_egl_session, EglSessionSnapshot};
mod egl_context;
mod es11;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod multisample_tests;
mod nv_combiner;
mod nv_extensions;
mod nv_state;

pub(crate) use egl_context::{enter_gl_thread, enter_thread, needs_thread_switch};
use egl_context::{EglContext, EglThread};
use pocket_gles::context::{ObjectReferences, SharedObjects, SurfaceBuffers};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
#[cfg(test)]
use std::sync::Mutex;

use crate::guest_memory::optional;
pub use pocket_gles::context::GlesDriver;
use pocket_gles::context::{Context, GuestMemory};
use pocket_gles::fixed::{word_to_f32, word_to_f32_bits};
#[cfg(unix)]
pub use pocket_gles::gpu::PersistentSharedContext;
pub use pocket_gles::gpu::{
    pack, with_shared_context_source, ExternalGpuContext, SharedConsumer, SharedContextSource,
    SharedFrame, RGB565_DISPLAY_FRAGMENT, SHARED_DISPLAY_FRAGMENT,
};
use pocket_gles::matrix::Matrix4;
use pocket_gles::ordinals as gles_ord;
use pocket_gles::{
    EGL_BAD_DISPLAY, EGL_CONFIG_ID, EGL_EXTENSIONS, EGL_FALSE, EGL_NO_SURFACE, EGL_SUCCESS,
    EGL_TRUE, EGL_VENDOR, EGL_VERSION, GL_UNSIGNED_BYTE,
};
#[cfg(test)]
use pocket_gles::{
    EGL_BLUE_SIZE, EGL_BUFFER_SIZE, EGL_DEPTH_SIZE, EGL_GREEN_SIZE, EGL_NONE, EGL_RED_SIZE,
};

use pocket_kernel::{DispatchOutcome, EglSurfaceFormat, KernelError};

use crate::{CallCtx, WinCeDispatcher};

// ---- execution-thread context ----------------------------------------------
// All guest threads are scheduled by one host execution thread. Keep GL
// resources local to it so a later game cannot inherit textures, guest
// array pointers, matrices, depth buffers or pipeline state (nor another
// concurrently running session's state).
type SharedWindowFrame = (
    u64,
    u64,
    SharedFrame,
    std::sync::Weak<dyn pocket_kernel::framebuffer::deferred::CpuPixelSource>,
);
thread_local! {
    static SHARED_EXPORT: RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> = const { RefCell::new(None) };
    static SHARED_WINDOW: RefCell<Option<SharedWindowFrame>> = const { RefCell::new(None) };
    // Temporary handoff diagnostics: one message per distinct cause/session.
    static SHARED_HANDOFF_SEEN: Cell<u16> = const { Cell::new(0) };
    static SHARED_SWAP_REASON: Cell<Option<&'static str>> = const { Cell::new(None) };

    static SURFACES: RefCell<EglSurfaces> = RefCell::new(EglSurfaces::new());
    static CTX: RefCell<Context> = RefCell::new(Context::new_rgb565(240, 320));
    static PACK_ALIGNMENT: Cell<usize> = const { Cell::new(4) };
    static UNPACK_ALIGNMENT: Cell<usize> = const { Cell::new(4) };
    static EGL_ERROR: Cell<u32> = const { Cell::new(EGL_SUCCESS) };
}

/// Frontend capability, never a user setting. The UI can switch this off after
/// a conversion failure. Scope cleanup releases any unpublished texture token.
pub fn with_shared_frame_export<R>(
    enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    run: impl FnOnce() -> R,
) -> R {
    struct Restore(
        Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
        Option<SharedWindowFrame>,
    );
    impl Drop for Restore {
        fn drop(&mut self) {
            SHARED_EXPORT.with(|s| {
                s.replace(self.0.take());
            });
            SHARED_WINDOW.with(|s| {
                s.replace(self.1.take());
            });
        }
    }
    let _restore = Restore(
        SHARED_EXPORT.with(|s| s.replace(Some(enabled))),
        SHARED_WINDOW.with(|s| s.take()),
    );
    run()
}
fn report_shared_handoff(reason: &'static str, bit: u16) {
    SHARED_HANDOFF_SEEN.with(|seen| {
        if seen.get() & bit == 0 {
            seen.set(seen.get() | bit);
            log::info!("SHARED_HANDOFF=CPU reason={reason} (first occurrence this session)");
        }
    });
}
pub fn take_shared_window_frame(
    framebuffer: &pocket_kernel::framebuffer::deferred::DeferredFramebuffer,
) -> Option<SharedFrame> {
    let entry = SHARED_WINDOW.with(|s| s.take());
    let Some((revision, epoch, frame, source)) = entry else {
        if framebuffer.gpu_source().is_some() {
            report_shared_handoff("shared_publication_already_taken", 1);
        } else if let Some(reason) = SHARED_SWAP_REASON.with(Cell::get) {
            let bit = match reason {
                "shared_export_policy_disabled" => 2,
                "mapped_gapi_requires_cpu_pixels" => 256,
                "no_ui_shared_context_source" => 512,
                _ => 1024,
            };
            report_shared_handoff(reason, bit);
        }
        return None;
    };
    let Some(current) = framebuffer.gpu_source() else {
        report_shared_handoff("cpu_authority_after_shared_swap", 4);
        return None;
    };
    let Some(source) = source.upgrade() else {
        report_shared_handoff("published_pixel_source_released", 8);
        return None;
    };
    let reason = if epoch != framebuffer.authority_epoch() {
        Some(("authority_epoch_changed", 16))
    } else if !std::sync::Arc::ptr_eq(current, &source) {
        Some(("pixel_source_replaced", 32))
    } else if revision != framebuffer.revision() {
        Some(("frame_revision_changed", 64))
    } else if source.logical_size() != framebuffer.logical_size()
        || frame.size() != framebuffer.presentation_size()
    {
        Some(("presentation_geometry_changed", 128))
    } else {
        None
    };
    if let Some((reason, bit)) = reason {
        report_shared_handoff(reason, bit);
        None
    } else {
        Some(frame)
    }
}

struct EglImage {
    config: u32,
    width: u32,
    height: u32,
    pixmap: Option<u32>,
    window: Option<u32>,
    largest: bool,
    mipmap: bool,
    deleted: bool,
    buffers: Option<SurfaceBuffers>,
}
struct EglSurfaces {
    initialized: bool,
    driver: GlesDriver,
    surface_format: EglSurfaceFormat,
    config_locked: bool,
    contexts: HashMap<u32, EglContext>,
    groups: HashMap<u32, SharedObjects>,
    current: u32,
    loaded: u32,
    next_context: u32,
    next_group: u32,
    thread: usize,
    threads: HashMap<usize, EglThread>,
    context_alive: bool,
    context_deleted: bool,
    context_ever_bound: bool,
    images: HashMap<u32, EglImage>,
    active: u32,
    draw: u32,
    read: u32,
    bound: bool,
    next: u32,
    window_issued: bool,
}
const EGL_CONTEXT_LOST_IMG: u32 = 0x300e;
const MAX_SURFACES: usize = 32;

// Include both the resolved image and all independently stored sample planes.
fn within_surface_budget(mut images: impl Iterator<Item = (u32, u32, u32)>) -> bool {
    images
        .try_fold(4 * 1024 * 1024u32, |remaining, (w, h, config)| {
            remaining.checked_sub(
                w.checked_mul(h)?
                    .checked_mul(1 + SurfaceSpec::lookup(config)?.samples)?,
            )
        })
        .is_some()
}

impl EglSurfaces {
    // Surface ownership moves between the active context and parked buffers.
    // Report irrecoverable loss only. A pause or deferred renderer is valid.
    fn context_lost(&self, surface: u32) -> bool {
        self.driver == GlesDriver::Intel2700G
            && if surface == self.active {
                with_ctx(|c| c.renderer_lost())
            } else {
                self.images
                    .get(&surface)
                    .and_then(|image| image.buffers.as_ref())
                    .is_some_and(SurfaceBuffers::renderer_lost)
            }
    }

    fn effective_surface_format(&self) -> EglSurfaceFormat {
        if self.driver.is_gizmondo()
            || (self.driver == GlesDriver::Intel2700G
                && self.surface_format == EglSurfaceFormat::Auto)
        {
            EglSurfaceFormat::Rgb565Only
        } else {
            self.surface_format
        }
    }

    fn new() -> Self {
        let mut images = HashMap::new();
        images.insert(
            SURFACE_HANDLE,
            EglImage {
                config: CONFIG_HANDLE,
                width: 240,
                height: 320,
                pixmap: None,
                window: None,
                largest: false,
                mipmap: false,
                deleted: false,
                buffers: None,
            },
        );
        Self {
            initialized: false,
            driver: GlesDriver::Generic,
            surface_format: EglSurfaceFormat::Auto,
            config_locked: false,
            contexts: HashMap::new(),
            groups: HashMap::new(),
            current: 0,
            loaded: 0,
            next_context: CONTEXT_HANDLE,
            next_group: 1,
            thread: 0,
            threads: HashMap::new(),
            context_alive: false,
            context_deleted: false,
            context_ever_bound: false,
            images,
            active: SURFACE_HANDLE,
            draw: 0,
            read: 0,
            bound: false,
            next: 0x45471000,
            window_issued: false,
        }
    }
    // Build the replacement before changing handles or bindings. Reuse an
    // active single-sample renderer when only its dimensions need changing.
    fn prepare_image(&self, handle: u32, width: u32, height: u32, config: u32) -> Option<EglImage> {
        let retained = self.images.iter().filter_map(|(&id, image)| {
            (id != handle).then_some((image.width, image.height, image.config))
        });
        if (self.images.len() >= MAX_SURFACES && !self.images.contains_key(&handle))
            || !within_surface_budget(retained.chain([(width, height, config)]))
        {
            return None;
        }
        let spec = SurfaceSpec::lookup(config)?;
        let count = spec.samples;
        let create = || {
            if count != 0 {
                return SurfaceBuffers::new_multisample(width, height, count);
            }
            if spec.rgb565() {
                return Some(SurfaceBuffers::new_rgb565(width, height));
            }
            let mut buffers = SurfaceBuffers::new(width, height);
            if spec.pbuffer_only() {
                buffers.target.depth.clear();
            }
            Some(buffers)
        };
        let buffers = if self.active == handle {
            with_ctx(|c| {
                if count == 0 && c.sample_count() == 0 && c.target.rgb565 == spec.rgb565() {
                    c.target.resize(width, height);
                } else {
                    c.exchange_surface(&mut create()?);
                }
                Some(())
            })?;
            None
        } else {
            Some(create()?)
        };
        Some(EglImage {
            config,
            width,
            height,
            buffers,
            window: None,
            pixmap: None,
            largest: false,
            mipmap: false,
            deleted: false,
        })
    }

    fn select(&mut self, c: &mut Context, handle: u32) {
        if self.active == handle {
            return;
        }
        if handle == 0 {
            let mut destination = SurfaceBuffers::new_rgb565(1, 1);
            c.park_surface(&mut destination);
            if let Some(old) = self.images.get_mut(&self.active) {
                old.buffers = Some(destination);
            }
            self.active = 0;
            return;
        }
        let mut destination = self
            .images
            .get_mut(&handle)
            .unwrap()
            .buffers
            .take()
            .unwrap();
        c.exchange_surface(&mut destination);
        if let Some(old) = self.images.get_mut(&self.active) {
            old.buffers = Some(destination);
        }
        self.active = handle;
    }
    fn collect(&mut self) {
        let draw = self.draw;
        let read = self.read;
        let active = self.active;
        let others: Vec<u32> = self
            .threads
            .values()
            .flat_map(|t| [t.draw, t.read])
            .collect();
        self.images.retain(|h, s| {
            !s.deleted || (*h == draw || *h == read || *h == active) || others.contains(h)
        });
    }
}

fn with_read_ctx<R>(f: impl FnOnce(&mut Context) -> R) -> R {
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        with_ctx(|c| {
            let active = s.active;
            let read = s.read;
            if s.images.contains_key(&read) {
                s.select(c, read);
            }
            let result = f(c);
            s.select(c, active);
            result
        })
    })
}

fn flush_pixmap(ctx: &mut CallCtx<'_>, surface: u32) -> Result<(), KernelError> {
    let bitmap = SURFACES.with(|s| s.borrow().images.get(&surface).and_then(|s| s.pixmap));
    let Some(bitmap) = bitmap else {
        return Ok(());
    };
    let Some(bm) = ctx.kernel.gdi.bitmap_mut(bitmap) else {
        set_egl_error(pocket_gles::EGL_BAD_NATIVE_PIXMAP);
        return Ok(());
    };
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        with_ctx(|c| {
            let previous = s.active;
            s.select(c, surface);
            c.present_rgb565(&mut bm.pixels);
            bm.host_dirty = true;
            s.select(c, previous);
        })
    });
    crate::coredll::sync_bitmap_to_guest(ctx, bitmap)
}

fn update_stored_contexts(mut f: impl FnMut(&mut Context)) {
    SURFACES.with(|s| {
        for record in s.borrow_mut().contexts.values_mut() {
            if let Some(c) = record.state.as_mut() {
                f(c);
            }
        }
    });
}

/// Install the same driver for current, parked and future EGL contexts.
pub fn set_driver(driver: GlesDriver) {
    let apply = |c: &mut Context| {
        c.driver = driver;
        c.state.intel2700g_depth_bias = driver == GlesDriver::Intel2700G;
        if !driver.supports_combiners() {
            c.combiner_programs.set_enabled(false);
        }
        for tex in c.textures.values_mut() {
            tex.goforce_lod = driver.is_gizmondo();
        }
    };
    with_ctx(apply);
    update_stored_contexts(apply);
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        s.driver = driver;
        for group in s.groups.values_mut() {
            group.set_goforce_profile(driver.is_gizmondo());
        }
    });
}

pub(crate) fn driver() -> GlesDriver {
    SURFACES.with(|s| s.borrow().driver)
}

/// Host GPU pixel density. Guest geometry remains unchanged.
pub fn set_internal_resolution(scale: u8) {
    with_ctx(|c| c.set_internal_resolution(scale));
    update_stored_contexts(|c| c.set_internal_resolution(scale));
}

/// Select the advertised EGL formats before the first eglInitialize of a session.
/// Keep the catalog stable even across eglTerminate/reinitialize, while pending
/// contexts may still refer to it. Session reset and parent suspension own it.
pub fn set_egl_surface_format(format: EglSurfaceFormat) {
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        if s.config_locked && s.surface_format != format {
            log::warn!("EGL surface format changes require a new session");
            return;
        }
        s.surface_format = format;
    });
}

/// Session setup can precede any guest EGL use, including applications
/// that only present GDI frames. Keep the requested policy in the existing
/// context so suspension and checkpoints preserve it without a host renderer.
pub fn configure_gpu_renderer(enabled: bool) {
    if enabled && !SURFACES.with(|s| s.borrow().initialized) {
        with_ctx(|c| c.set_egl_gpu_policy(true));
        update_stored_contexts(|c| c.set_egl_gpu_policy(true));
    } else {
        set_gpu_renderer(enabled);
    }
}

/// Apply a live backend change or activate the requested backend at eglInitialize.
pub fn set_gpu_renderer(enabled: bool) {
    with_ctx(|c| {
        if enabled {
            if let Err(e) = c.enable_gpu() {
                log::warn!("GLES GPU unavailable; using software: {e}");
            }
        } else {
            c.disable_gpu();
            SURFACES.with(|s| {
                for image in s.borrow_mut().images.values_mut() {
                    if let Some(b) = image.buffers.as_mut() {
                        b.disable_gpu();
                    }
                }
            });
        }
    });
    update_stored_contexts(|c| c.set_egl_gpu_policy(enabled));
    if !enabled {
        SURFACES.with(|s| {
            for group in s.borrow_mut().groups.values_mut() {
                group.prepare_software();
            }
        });
    }
}

pub(crate) fn release_gpu() {
    crate::d3dm::take();
    crate::gles2::set_enabled(false);
    with_ctx(|c| c.release_gpu());
    SURFACES.with(|s| {
        for image in s.borrow_mut().images.values_mut() {
            if let Some(b) = image.buffers.as_mut() {
                b.release_gpu();
            }
        }
    });
}

/// Called once for a new dispatcher/session, including sequential CLI
/// runs reusing the same host thread. Dropping the old Context frees all
/// host-side GL resources; guest memory belongs to the new kernel/CPU.
pub(crate) fn reset_for_session() {
    crate::d3dm::take();
    crate::gles2::set_enabled(false);
    color_capture::reset();
    egl_context::set_thread(0);
    SHARED_WINDOW.with(|s| s.take());
    SHARED_HANDOFF_SEEN.with(|s| s.set(0));
    SHARED_SWAP_REASON.with(|s| s.set(None));
    with_ctx(|c| *c = Context::new_rgb565(240, 320));
    SURFACES.with(|s| *s.borrow_mut() = EglSurfaces::new());
    EGL_ERROR.with(|error| error.set(EGL_SUCCESS));
    PACK_ALIGNMENT.with(|s| s.set(4));
    UNPACK_ALIGNMENT.with(|s| s.set(4));
}

pub(crate) struct SuspendedGles {
    d3dm: crate::d3dm::Session,
    context: Context,
    error: u32,
    pack: usize,
    unpack: usize,
    surfaces: EglSurfaces,
    programmable: Option<crate::gles2::Session>,
}

pub(crate) fn suspend() -> SuspendedGles {
    egl_context::set_thread(0);
    let context =
        CTX.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), Context::new_rgb565(240, 320)));
    let error = EGL_ERROR.with(|slot| slot.replace(EGL_SUCCESS));
    let pack = PACK_ALIGNMENT.with(|s| s.replace(4));
    let unpack = UNPACK_ALIGNMENT.with(|s| s.replace(4));
    let surfaces = SURFACES.with(|s| std::mem::replace(&mut *s.borrow_mut(), EglSurfaces::new()));
    SuspendedGles {
        context,
        error,
        pack,
        unpack,
        surfaces,
        programmable: crate::gles2::take_session(),
        d3dm: crate::d3dm::take(),
    }
}

pub(crate) fn resume(saved: SuspendedGles) {
    crate::d3dm::restore(saved.d3dm);
    crate::gles2::restore_session(saved.programmable);
    egl_context::set_thread(saved.surfaces.thread);
    CTX.with(|slot| *slot.borrow_mut() = saved.context);
    SURFACES.with(|slot| *slot.borrow_mut() = saved.surfaces);
    EGL_ERROR.with(|slot| slot.set(saved.error));
    PACK_ALIGNMENT.with(|s| s.set(saved.pack));
    UNPACK_ALIGNMENT.with(|s| s.set(saved.unpack));
}

// A decoder may accept additional formats for compatibility. Only expose
// families belonging to this guest driver, in both GLES queries.
struct Compression {
    names: &'static str,
    formats: &'static [u32],
}

fn compression(driver: GlesDriver) -> impl Iterator<Item = &'static Compression> {
    use pocket_gles::*;
    const DXT1: Compression = Compression {
        names: "GL_EXT_texture_compression_dxt1",
        formats: &[
            GL_COMPRESSED_RGB_S3TC_DXT1_EXT,
            GL_COMPRESSED_RGBA_S3TC_DXT1_EXT,
        ],
    };
    // These drivers do not enumerate DXT1 RGBA. Direct uploads still work.
    const NV_DXT1: Compression = Compression {
        formats: &[GL_COMPRESSED_RGB_S3TC_DXT1_EXT],
        ..DXT1
    };
    const PALETTES: Compression = Compression {
        names: "GL_OES_compressed_paletted_texture",
        formats: &[
            GL_PALETTE4_RGB8_OES,
            GL_PALETTE4_RGBA8_OES,
            GL_PALETTE4_R5_G6_B5_OES,
            GL_PALETTE4_RGBA4_OES,
            GL_PALETTE4_RGB5_A1_OES,
            GL_PALETTE8_RGB8_OES,
            GL_PALETTE8_RGBA8_OES,
            GL_PALETTE8_R5_G6_B5_OES,
            GL_PALETTE8_RGBA4_OES,
            GL_PALETTE8_RGB5_A1_OES,
        ],
    };
    const DXT35: Compression = Compression {
        names: "GL_ANGLE_texture_compression_dxt3 GL_ANGLE_texture_compression_dxt5",
        formats: &[
            GL_COMPRESSED_RGBA_S3TC_DXT3_EXT,
            GL_COMPRESSED_RGBA_S3TC_DXT5_EXT,
        ],
    };
    const OTHER: Compression = Compression {
        names: "GL_IMG_texture_compression_pvrtc GL_AMD_compressed_ATC_texture GL_ATI_texture_compression_atitc",
        formats: &[GL_ATC_RGB_AMD, GL_ATC_RGBA_EXPLICIT_ALPHA_AMD, GL_ATC_RGBA_INTERPOLATED_ALPHA_AMD,
            GL_COMPRESSED_RGB_PVRTC_4BPPV1_IMG, GL_COMPRESSED_RGB_PVRTC_2BPPV1_IMG,
            GL_COMPRESSED_RGBA_PVRTC_4BPPV1_IMG, GL_COMPRESSED_RGBA_PVRTC_2BPPV1_IMG],
    };
    // X51v enumerates PVRTC by bit rate, then by alpha.
    const INTEL_PVRTC: Compression = Compression {
        names: "GL_IMG_texture_compression_pvrtc",
        formats: &[
            GL_COMPRESSED_RGB_PVRTC_2BPPV1_IMG,
            GL_COMPRESSED_RGBA_PVRTC_2BPPV1_IMG,
            GL_COMPRESSED_RGB_PVRTC_4BPPV1_IMG,
            GL_COMPRESSED_RGBA_PVRTC_4BPPV1_IMG,
        ],
    };
    let families: &'static [Compression] = match driver {
        GlesDriver::Generic => &[DXT1, PALETTES, DXT35, OTHER],
        GlesDriver::Intel2700G => &[PALETTES, INTEL_PVRTC],
        GlesDriver::Gizmondo => &[DXT1, PALETTES],
        GlesDriver::Companion => &[PALETTES, NV_DXT1],
        GlesDriver::GoForce5500 => &[
            PALETTES,
            NV_DXT1,
            Compression {
                names: "GL_EXT_texture_compression_s3tc",
                ..DXT35
            },
        ],
    };
    families.iter()
}

fn compressed_formats() -> impl Iterator<Item = u32> {
    compression(driver()).flat_map(|group| group.formats.iter().copied())
}

fn extensions() -> String {
    let profile = driver();
    if profile == GlesDriver::Intel2700G {
        // Only the enabled subset of the reference driver's string table.
        return "GL_OES_byte_coordinates GL_OES_compressed_paletted_texture GL_OES_fixed_point GL_OES_read_format GL_IMG_texture_compression_pvrtc GL_IMG_texture_env_enhanced_fixed_function".into();
    }
    let mut names = String::from(
        "GL_EXT_texture_lod_bias GL_SGIS_texture_lod GL_OES_query_matrix GL_OES_read_format",
    );
    for family in compression(profile) {
        names.push(' ');
        names.push_str(family.names);
    }
    if profile.supports_bgra() {
        names.push_str(" GL_EXT_bgra GL_NV_texture_compression_dxt1");
    }
    match profile {
        GlesDriver::Generic => names
            .push_str(" GL_ARB_texture_env_combine GL_OES_point_size_array GL_OES_point_sprite"),
        GlesDriver::GoForce5500 => names.push_str(
            " GL_OES_vertex_buffer_object GL_NV_attrib_stack GL_NV_residence GL_OES_draw_texture",
        ),
        GlesDriver::Gizmondo | GlesDriver::Companion | GlesDriver::Intel2700G => {}
    }
    if nv_combiner::enabled() {
        names.push_str(" GL_NV_combiner_program");
    }
    names
}

/// Thin wrapper so `pocket_cpu::Cpu` satisfies `GuestMemory`.
struct CpuMem<'a> {
    cpu: &'a mut dyn pocket_cpu::Cpu,
    fault: Option<KernelError>,
    allocation_failed: bool,
}

impl<'a> CpuMem<'a> {
    fn new(cpu: &'a mut dyn pocket_cpu::Cpu) -> Self {
        Self {
            cpu,
            fault: None,
            allocation_failed: false,
        }
    }

    fn finish(self) -> Result<DispatchOutcome, KernelError> {
        if self.allocation_failed {
            with_ctx(|c| c.set_error(pocket_gles::GL_OUT_OF_MEMORY));
        }
        self.fault.map_or(Ok(VOID), Err)
    }
}

impl GuestMemory for CpuMem<'_> {
    fn read(&mut self, addr: u32, len: usize, out: &mut Vec<u8>) -> bool {
        out.clear();
        if self.fault.is_some() || self.allocation_failed || u32::try_from(len).is_err() {
            return false;
        }
        if out.try_reserve(len).is_err() {
            self.allocation_failed = true;
            return false;
        }
        out.resize(len, 0);
        match optional(self.cpu.read_mem_into(addr, out)) {
            Ok(Some(())) => return true,
            Ok(None) => {}
            Err(error) => self.fault = Some(error),
        }
        out.clear();
        false
    }
}

// ---- helpers ---------------------------------------------------------------

/// Read 16 consecutive words at `ptr` and decode each with `decode`.
/// The layout is already OpenGL column-major, so no transpose.
fn read_matrix(
    cpu: &mut dyn pocket_cpu::Cpu,
    ptr: u32,
    decode: fn(u32) -> f32,
) -> Result<Option<Matrix4>, KernelError> {
    let Some(b) = optional(cpu.read_mem(ptr, 64))? else {
        return Ok(None);
    };
    let mut m = [0f32; 16];
    for (i, c) in b.chunks_exact(4).enumerate() {
        m[i] = decode(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    Ok(Some(m))
}

/// A GL float argument arrives in a core register as its raw IEEE-754
/// bit pattern (the guest is soft-float ARM, so every `GLfloat` is
/// passed in an integer register).
#[inline]
fn argf(ctx: &mut CallCtx<'_>, idx: u8) -> Result<f32, KernelError> {
    Ok(word_to_f32_bits(ctx.arg_u32(idx)?))
}

/// A `GLfixed` argument: 16.16 in a core register.
#[inline]
fn argx(ctx: &mut CallCtx<'_>, idx: u8) -> Result<f32, KernelError> {
    Ok(word_to_f32(ctx.arg_u32(idx)?))
}

/// Every handler that returns nothing.
const VOID: DispatchOutcome = DispatchOutcome::ReturnedR0(0);

/// Access the context owned by the current guest execution thread.
fn with_ctx<R>(f: impl FnOnce(&mut Context) -> R) -> R {
    CTX.with(|context| f(&mut context.borrow_mut()))
}

/// Desktop inspection runs on the guest thread for both APIs.
pub fn record_textures(sink: pack::CaptureSink) {
    crate::gles2::record_textures(&sink);
    with_ctx(|ctx| {
        if let Some(gpu) = ctx.attachment_renderer() {
            gpu.record_textures(sink);
        }
    });
}

pub fn scan_materials(output: std::sync::mpsc::Sender<pack::Sample>) {
    crate::gles2::scan_textures(&output);
    with_ctx(|ctx| {
        if let Some(gpu) = ctx.attachment_renderer() {
            gpu.scan_materials(output);
        }
    });
}

pub fn original_pixels(key: pack::TextureKey) -> Result<Vec<u8>, String> {
    if let Some(pixels) = crate::gles2::original_pixels(key) {
        return Ok(pixels);
    }
    with_ctx(|ctx| ctx.original_pixels(key))
}

pub const MATERIAL_PREVIEW_SIDE: u32 = 256;

pub fn tune_material(
    rule: pack::Rule,
    image: Option<(u32, u32, Vec<u8>)>,
) -> Result<pack::LiveControl, String> {
    if rule.material.texture_only {
        return crate::gles2::tune_texture(rule, image.ok_or("Missing draft image.")?);
    }
    with_ctx(|ctx| {
        ctx.attachment_renderer()
            .ok_or("No active GLES 1.x GPU context")?
            .tune_material(rule)
    })
}

pub fn highlight_material(key: pack::MaterialKey) -> Result<(), String> {
    if key.texture_only {
        return crate::gles2::highlight_texture(key.texture);
    }
    with_ctx(|ctx| {
        ctx.attachment_renderer()
            .ok_or("No active GLES 1.x GPU context")?
            .highlight_material(key)
    })
}

// ---- transform -------------------------------------------------------------

fn gl_matrix_mode(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let mode = ctx.arg_u32(0)?;
    with_ctx(|c| c.set_matrix_mode(mode));
    Ok(VOID)
}

fn gl_load_identity(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    with_ctx(|c| c.load_identity());
    Ok(VOID)
}

fn gl_push_matrix(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    with_ctx(|c| c.push_matrix());
    Ok(VOID)
}

fn gl_pop_matrix(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    with_ctx(|c| c.pop_matrix());
    Ok(VOID)
}

fn gl_load_matrixf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    if let Some(m) = read_matrix(ctx.cpu, ptr, f32::from_bits)? {
        with_ctx(|c| c.load_matrix(m));
    }
    Ok(VOID)
}

fn gl_load_matrixx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    if let Some(m) = read_matrix(ctx.cpu, ptr, word_to_f32)? {
        with_ctx(|c| c.load_matrix(m));
    }
    Ok(VOID)
}

fn gl_mult_matrixf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    if let Some(m) = read_matrix(ctx.cpu, ptr, f32::from_bits)? {
        with_ctx(|c| c.mult_matrix(m));
    }
    Ok(VOID)
}

fn gl_mult_matrixx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    if let Some(m) = read_matrix(ctx.cpu, ptr, word_to_f32)? {
        with_ctx(|c| c.mult_matrix(m));
    }
    Ok(VOID)
}

fn gl_translatef(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (x, y, z) = (argf(ctx, 0)?, argf(ctx, 1)?, argf(ctx, 2)?);
    with_ctx(|c| c.translate(x, y, z));
    Ok(VOID)
}

fn gl_translatex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (x, y, z) = (argx(ctx, 0)?, argx(ctx, 1)?, argx(ctx, 2)?);
    with_ctx(|c| c.translate(x, y, z));
    Ok(VOID)
}

fn gl_scalef(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (x, y, z) = (argf(ctx, 0)?, argf(ctx, 1)?, argf(ctx, 2)?);
    with_ctx(|c| c.scale(x, y, z));
    Ok(VOID)
}

fn gl_scalex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (x, y, z) = (argx(ctx, 0)?, argx(ctx, 1)?, argx(ctx, 2)?);
    with_ctx(|c| c.scale(x, y, z));
    Ok(VOID)
}

fn gl_rotatef(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (a, x, y, z) = (argf(ctx, 0)?, argf(ctx, 1)?, argf(ctx, 2)?, argf(ctx, 3)?);
    with_ctx(|c| c.rotate(a, x, y, z));
    Ok(VOID)
}

fn gl_rotatex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (a, x, y, z) = (argx(ctx, 0)?, argx(ctx, 1)?, argx(ctx, 2)?, argx(ctx, 3)?);
    with_ctx(|c| c.rotate(a, x, y, z));
    Ok(VOID)
}

fn gl_frustumf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = [
        argf(ctx, 0)?,
        argf(ctx, 1)?,
        argf(ctx, 2)?,
        argf(ctx, 3)?,
        argf(ctx, 4)?,
        argf(ctx, 5)?,
    ];
    with_ctx(|c| c.frustum(v[0], v[1], v[2], v[3], v[4], v[5]));
    Ok(VOID)
}

fn gl_frustumx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = [
        argx(ctx, 0)?,
        argx(ctx, 1)?,
        argx(ctx, 2)?,
        argx(ctx, 3)?,
        argx(ctx, 4)?,
        argx(ctx, 5)?,
    ];
    with_ctx(|c| c.frustum(v[0], v[1], v[2], v[3], v[4], v[5]));
    Ok(VOID)
}

fn gl_orthof(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = [
        argf(ctx, 0)?,
        argf(ctx, 1)?,
        argf(ctx, 2)?,
        argf(ctx, 3)?,
        argf(ctx, 4)?,
        argf(ctx, 5)?,
    ];
    with_ctx(|c| c.ortho(v[0], v[1], v[2], v[3], v[4], v[5]));
    Ok(VOID)
}

fn gl_orthox(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = [
        argx(ctx, 0)?,
        argx(ctx, 1)?,
        argx(ctx, 2)?,
        argx(ctx, 3)?,
        argx(ctx, 4)?,
        argx(ctx, 5)?,
    ];
    with_ctx(|c| c.ortho(v[0], v[1], v[2], v[3], v[4], v[5]));
    Ok(VOID)
}

// ---- enables and fragment state --------------------------------------------

fn gl_enable(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let cap = ctx.arg_u32(0)?;
    if cap == pocket_gles::GL_FOG {
        log::debug!("GLES enable fog");
    }
    if cap == nv_combiner::TARGET && nv_combiner::enabled() {
        nv_combiner::set_enabled(true);
    } else {
        with_ctx(|c| c.set_capability(cap, true));
    }
    Ok(VOID)
}

fn gl_disable(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let cap = ctx.arg_u32(0)?;
    if cap == pocket_gles::GL_FOG {
        log::debug!("GLES disable fog");
    }
    if cap == nv_combiner::TARGET && nv_combiner::enabled() {
        nv_combiner::set_enabled(false);
    } else {
        with_ctx(|c| c.set_capability(cap, false));
    }
    Ok(VOID)
}

fn gl_enable_client_state(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let array = ctx.arg_u32(0)?;
    with_ctx(|c| c.set_client_state(array, true));
    Ok(VOID)
}

fn gl_disable_client_state(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let array = ctx.arg_u32(0)?;
    with_ctx(|c| c.set_client_state(array, false));
    Ok(VOID)
}

fn gl_point_size(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value = argf(ctx, 0)?;
    with_ctx(|c| c.set_point_size(value));
    Ok(VOID)
}
fn gl_point_sizex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value = argx(ctx, 0)?;
    with_ctx(|c| c.set_point_size(value));
    Ok(VOID)
}
fn gl_line_width(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value = argf(ctx, 0)?;
    with_ctx(|c| c.set_line_width(value));
    Ok(VOID)
}
fn gl_line_widthx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value = argx(ctx, 0)?;
    with_ctx(|c| c.set_line_width(value));
    Ok(VOID)
}

fn gl_depth_func(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = ctx.arg_u32(0)?;
    with_ctx(|c| c.set_depth_func(f));
    Ok(VOID)
}

fn gl_depth_mask(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let on = ctx.arg_u32(0)? != 0;
    with_ctx(|c| c.state.depth_write = on);
    Ok(VOID)
}

fn gl_depth_rangef(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (n, f) = (argf(ctx, 0)?, argf(ctx, 1)?);
    with_ctx(|c| c.set_depth_range(n, f));
    Ok(VOID)
}

fn gl_depth_rangex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (n, f) = (argx(ctx, 0)?, argx(ctx, 1)?);
    with_ctx(|c| c.set_depth_range(n, f));
    Ok(VOID)
}

fn gl_alpha_funcf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (func, r) = (ctx.arg_u32(0)?, argf(ctx, 1)?);
    with_ctx(|c| c.set_alpha_func(func, r));
    Ok(VOID)
}

fn gl_alpha_funcx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (func, r) = (ctx.arg_u32(0)?, argx(ctx, 1)?);
    with_ctx(|c| c.set_alpha_func(func, r));
    Ok(VOID)
}

fn gl_blend_func(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (s, d) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    with_ctx(|c| c.set_blend_func(s, d));
    Ok(VOID)
}

fn gl_cull_face(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let m = ctx.arg_u32(0)?;
    with_ctx(|c| c.set_cull_face(m));
    Ok(VOID)
}

fn gl_front_face(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let m = ctx.arg_u32(0)?;
    with_ctx(|c| c.set_front_face(m));
    Ok(VOID)
}

fn gl_shade_model(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let m = ctx.arg_u32(0)?;
    with_ctx(|c| c.set_shade_model(m));
    Ok(VOID)
}

fn gl_color_mask(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let m = [
        ctx.arg_u32(0)? != 0,
        ctx.arg_u32(1)? != 0,
        ctx.arg_u32(2)? != 0,
        ctx.arg_u32(3)? != 0,
    ];
    with_ctx(|c| c.state.color_mask = m);
    Ok(VOID)
}

fn gl_viewport(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (x, y, w, h) = (
        ctx.arg_u32(0)? as i32,
        ctx.arg_u32(1)? as i32,
        ctx.arg_u32(2)? as i32,
        ctx.arg_u32(3)? as i32,
    );
    with_ctx(|c| c.set_viewport(x, y, w, h));
    Ok(VOID)
}

fn gl_scissor(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (x, y, w, h) = (
        ctx.arg_u32(0)? as i32,
        ctx.arg_u32(1)? as i32,
        ctx.arg_u32(2)? as i32,
        ctx.arg_u32(3)? as i32,
    );
    with_ctx(|c| c.set_scissor(x, y, w, h));
    Ok(VOID)
}

/// Decode one `glFog*` value word.
///
/// `GL_FOG_MODE` names an enum, and enums are never fixed-point. Running
/// `GL_LINEAR` (9729) through the 16.16 decode yields 0.148453, which
/// `set_fog` rightly rejects as an invalid enum — and because `glGetError`
/// reports the *first* error since the last check, that stray code then
/// fails whatever the guest was actually probing. The `f` entry points
/// need no exception: they already carry the enum as a float.
fn fog_value(pname: u32, word: u32, fixed: bool) -> f32 {
    match (fixed, pname) {
        (true, pocket_gles::GL_FOG_MODE) => word as f32,
        (true, _) => word_to_f32(word),
        (false, _) => word_to_f32_bits(word),
    }
}

fn gl_fogf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (p, w) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let v = fog_value(p, w, false);
    with_ctx(|c| c.set_fog(p, v));
    Ok(VOID)
}

fn gl_fogx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (p, w) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let v = fog_value(p, w, true);
    with_ctx(|c| c.set_fog(p, v));
    Ok(VOID)
}

/// `glFogfv` / `glFogxv`. Only `GL_FOG_COLOR` needs the vector form;
/// the scalar parameters are forwarded to `set_fog` from element 0.
fn fog_vector(ctx: &mut CallCtx<'_>, fixed: bool) -> Result<DispatchOutcome, KernelError> {
    let pname = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    let count = if pname == pocket_gles::GL_FOG_COLOR {
        4
    } else {
        1
    };
    let Some(bytes) = optional(ctx.cpu.read_mem(ptr, count * 4))? else {
        return Ok(VOID);
    };
    let mut v = [0f32; 4];
    for (i, c) in bytes.chunks_exact(4).enumerate() {
        v[i] = fog_value(pname, u32::from_le_bytes([c[0], c[1], c[2], c[3]]), fixed);
    }
    log::debug!("GLES fog vector pname=0x{pname:04x} ptr=0x{ptr:08x} values={v:?}",);
    with_ctx(|c| {
        if pname == pocket_gles::GL_FOG_COLOR {
            c.state.fog_color = v;
            log::debug!(
                "GLES fog state mode={:?} density={:.6} start={:.6} end={:.6} color={:?} enabled={}",
                c.state.fog_mode,
                c.state.fog_density,
                c.state.fog_start,
                c.state.fog_end,
                c.state.fog_color,
                c.state.fog,
            );
        } else {
            c.set_fog(pname, v[0]);
        }
    });
    Ok(VOID)
}

fn gl_fogfv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    fog_vector(ctx, false)
}

fn gl_fogxv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    fog_vector(ctx, true)
}

// ---- clear and current values ----------------------------------------------

fn gl_clear(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let mask = ctx.arg_u32(0)?;
    with_ctx(|c| c.clear(mask));
    Ok(VOID)
}

fn gl_clear_colorf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let c = [argf(ctx, 0)?, argf(ctx, 1)?, argf(ctx, 2)?, argf(ctx, 3)?];
    with_ctx(|g| g.clear_color = c.map(|v| v.clamp(0.0, 1.0)));
    Ok(VOID)
}

fn gl_clear_colorx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let c = [argx(ctx, 0)?, argx(ctx, 1)?, argx(ctx, 2)?, argx(ctx, 3)?];
    with_ctx(|g| g.clear_color = c.map(|v| v.clamp(0.0, 1.0)));
    Ok(VOID)
}

fn gl_clear_depthf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let d = argf(ctx, 0)?;
    with_ctx(|c| c.clear_depth = d.clamp(0.0, 1.0));
    Ok(VOID)
}

fn gl_clear_depthx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let d = argx(ctx, 0)?;
    with_ctx(|c| c.clear_depth = d.clamp(0.0, 1.0));
    Ok(VOID)
}

fn gl_color4f(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let c = [argf(ctx, 0)?, argf(ctx, 1)?, argf(ctx, 2)?, argf(ctx, 3)?];
    with_ctx(|g| g.current_color = c);
    Ok(VOID)
}

fn gl_color4x(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let c = [argx(ctx, 0)?, argx(ctx, 1)?, argx(ctx, 2)?, argx(ctx, 3)?];
    with_ctx(|g| g.current_color = c);
    Ok(VOID)
}

fn set_lighting(
    ctx: &mut CallCtx<'_>,
    family: u8,
    fixed: bool,
    vector: bool,
) -> Result<DispatchOutcome, KernelError> {
    use pocket_gles::lighting::{self, Target};
    let target = match family {
        0 => Target::Light(ctx.arg_u32(0)?),
        1 => Target::Material(ctx.arg_u32(0)?),
        _ => Target::Model,
    };
    let pindex = if family == 2 { 0 } else { 1 };
    let pname = ctx.arg_u32(pindex)?;
    let count = match lighting::parameter_count(target, pname, !vector) {
        Ok(n) => n,
        Err(e) => {
            with_ctx(|c| c.set_error(e));
            return Ok(VOID);
        }
    };
    let words = if vector {
        let ptr = ctx.arg_u32(pindex + 1)?;
        match optional(ctx.cpu.read_mem(ptr, (count * 4) as u32))? {
            Some(bytes) => bytes
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect::<Vec<_>>(),
            None => {
                with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_OPERATION));
                return Ok(VOID);
            }
        }
    } else {
        vec![ctx.arg_u32(pindex + 1)?]
    };
    let values: Vec<f32> = words
        .into_iter()
        .map(|w| {
            if fixed {
                word_to_f32(w)
            } else {
                f32::from_bits(w)
            }
        })
        .collect();
    with_ctx(|c| {
        if let Err(e) = c
            .lighting
            .set(target, pname, &values, c.modelview.current())
        {
            c.set_error(e);
        }
    });
    Ok(VOID)
}
macro_rules! lighting_setter {
    ($name:ident,$family:expr,$fixed:expr,$vector:expr) => {
        fn $name(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
            set_lighting(ctx, $family, $fixed, $vector)
        }
    };
}
lighting_setter!(gl_lightf, 0, false, false);
lighting_setter!(gl_lightfv, 0, false, true);
lighting_setter!(gl_lightx, 0, true, false);
lighting_setter!(gl_lightxv, 0, true, true);
lighting_setter!(gl_materialf, 1, false, false);
lighting_setter!(gl_materialfv, 1, false, true);
lighting_setter!(gl_materialx, 1, true, false);
lighting_setter!(gl_materialxv, 1, true, true);
lighting_setter!(gl_light_modelf, 2, false, false);
lighting_setter!(gl_light_modelfv, 2, false, true);
lighting_setter!(gl_light_modelx, 2, true, false);
lighting_setter!(gl_light_modelxv, 2, true, true);

fn get_lighting(
    ctx: &mut CallCtx<'_>,
    material: bool,
    fixed: bool,
) -> Result<DispatchOutcome, KernelError> {
    use pocket_gles::lighting::Target;
    let id = ctx.arg_u32(0)?;
    let pname = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    let target = if material {
        if id != 0x0404 && id != 0x0405 {
            with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
            return Ok(VOID);
        }
        Target::Material(0x0408)
    } else {
        Target::Light(id)
    };
    let values = match with_ctx(|c| {
        if material
            && c.lighting.color_material
            && matches!(
                pname,
                pocket_gles::lighting::AMBIENT | pocket_gles::lighting::DIFFUSE
            )
        {
            Ok(c.current_color.to_vec())
        } else {
            c.lighting.get(target, pname)
        }
    }) {
        Ok(v) => v,
        Err(e) => {
            with_ctx(|c| c.set_error(e));
            return Ok(VOID);
        }
    };
    let bytes: Vec<u8> = values
        .into_iter()
        .flat_map(|v| {
            if fixed {
                pocket_gles::fixed::from_f32(v).to_le_bytes()
            } else {
                v.to_bits().to_le_bytes()
            }
        })
        .collect();
    if optional(ctx.cpu.write_mem(out, &bytes))?.is_none() {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_OPERATION));
    }
    Ok(VOID)
}
fn gl_get_lightfv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    get_lighting(ctx, false, false)
}
fn gl_get_lightxv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    get_lighting(ctx, false, true)
}
fn gl_get_materialfv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    get_lighting(ctx, true, false)
}
fn gl_get_materialxv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    get_lighting(ctx, true, true)
}

fn gl_normal3f(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = [argf(ctx, 0)?, argf(ctx, 1)?, argf(ctx, 2)?];
    with_ctx(|c| c.current_normal = n);
    Ok(VOID)
}

fn gl_normal3x(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = [argx(ctx, 0)?, argx(ctx, 1)?, argx(ctx, 2)?];
    with_ctx(|c| c.current_normal = n);
    Ok(VOID)
}

/// `glMultiTexCoord4f` / `glMultiTexCoord4x`. Only the S and T
/// components reach the rasterizer; R and Q are consumed and dropped
/// because we have no 3D or projective texturing.
fn gl_multi_tex_coord4f(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let unit = ctx.arg_u32(0)?;
    let values = [argf(ctx, 1)?, argf(ctx, 2)?, argf(ctx, 3)?, argf(ctx, 4)?];
    with_ctx(|c| c.set_multi_texcoord4(unit, values));
    Ok(VOID)
}

fn gl_multi_tex_coord4x(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let unit = ctx.arg_u32(0)?;
    let values = [argx(ctx, 1)?, argx(ctx, 2)?, argx(ctx, 3)?, argx(ctx, 4)?];
    with_ctx(|c| c.set_multi_texcoord4(unit, values));
    Ok(VOID)
}

fn gl_active_texture(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let raw = ctx.arg_u32(0)?;
    if let Some(unit) = raw.checked_sub(pocket_gles::GL_TEXTURE0) {
        with_ctx(|c| c.set_active_texture(unit));
    } else {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
    }
    Ok(VOID)
}

fn gl_client_active_texture(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let raw = ctx.arg_u32(0)?;
    if let Some(unit) = raw.checked_sub(pocket_gles::GL_TEXTURE0) {
        with_ctx(|c| c.set_client_active_texture(unit));
    } else {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
    }
    Ok(VOID)
}

// ---- client arrays ---------------------------------------------------------

fn gl_vertex_pointer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (size, ty, stride, ptr) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    // GL ES 1.1 captures the ARRAY_BUFFER binding here, not at draw
    // time, so each array remembers the VBO it was set against.
    with_ctx(|c| c.set_vertex_pointer(size, ty, stride, ptr));
    Ok(VOID)
}

fn gl_color_pointer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (size, ty, stride, ptr) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    with_ctx(|c| c.set_color_pointer(size, ty, stride, ptr));
    Ok(VOID)
}

fn gl_tex_coord_pointer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (size, ty, stride, ptr) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    log::debug!(
        "GLES glTexCoordPointer size={} type=0x{ty:04x} stride={} pointer=0x{ptr:08x}",
        size,
        stride,
    );
    with_ctx(|c| c.set_texcoord_pointer(size, ty, stride, ptr));
    Ok(VOID)
}

/// `glNormalPointer(type, stride, pointer)` — no `size`, normals are
/// always 3-component.
fn gl_normal_pointer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (ty, stride, ptr) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    with_ctx(|c| {
        c.set_normal_pointer(ty, stride, ptr);
    });
    Ok(VOID)
}

// ---- textures --------------------------------------------------------------

fn gl_gen_textures(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(0)? as i32;
    let out = ctx.arg_u32(1)?;
    if n <= 0 || out == 0 {
        return Ok(VOID);
    }
    let names = with_ctx(|c| c.gen_textures(n as usize));
    let bytes: Vec<u8> = names.iter().flat_map(|n| n.to_le_bytes()).collect();
    ctx.cpu.write_mem(out, &bytes)?;
    Ok(VOID)
}

fn gl_delete_textures(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(0)? as i32;
    let ptr = ctx.arg_u32(1)?;
    if n <= 0 || ptr == 0 {
        return Ok(VOID);
    }
    let bytes = ctx.cpu.read_mem(ptr, n as u32 * 4)?;
    let names: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let ids = with_ctx(|c| c.texture_object_ids(&names));
    with_ctx(|c| c.delete_textures(&names));
    // All native surface contexts share the guest texture namespace.
    SURFACES.with(|s| {
        for image in s.borrow_mut().images.values_mut() {
            if let Some(buffers) = image.buffers.as_mut() {
                buffers.delete_textures(&ids);
            }
        }
    });
    Ok(VOID)
}

fn gl_bind_texture(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (target, name) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    with_ctx(|c| c.bind_texture(target, name));
    Ok(VOID)
}

// ---- buffer objects --------------------------------------------------------

fn gl_gen_buffers(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(0)? as i32;
    let out = ctx.arg_u32(1)?;
    if n < 0 {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    if n <= 0 || out == 0 {
        return Ok(VOID);
    }
    let names = with_ctx(|c| c.gen_buffers(n as usize));
    let bytes: Vec<u8> = names.iter().flat_map(|n| n.to_le_bytes()).collect();
    ctx.cpu.write_mem(out, &bytes)?;
    Ok(VOID)
}

fn gl_delete_buffers(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(0)? as i32;
    let ptr = ctx.arg_u32(1)?;
    if n < 0 {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    if n <= 0 || ptr == 0 {
        return Ok(VOID);
    }
    let bytes = ctx.cpu.read_mem(ptr, n as u32 * 4)?;
    let names: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    with_ctx(|c| c.delete_buffers(&names));
    Ok(VOID)
}

fn gl_bind_buffer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (target, name) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    with_ctx(|c| c.bind_buffer(target, name));
    Ok(VOID)
}

/// `glBufferData(target, size, data, usage)`. A null `data` allocates
/// the store without initialising it, which is legal and common — the
/// guest fills it with `glBufferSubData` afterwards.
fn gl_buffer_data(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)? as i32;
    let data = ctx.arg_u32(2)?;
    let usage = ctx.arg_u32(3)?;
    if size < 0 {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    if !with_ctx(|c| c.validate_buffer_data(target, size as usize, usage)) {
        return Ok(VOID);
    }
    let bytes = if data != 0 {
        Some(ctx.cpu.read_mem(data, size as u32)?)
    } else {
        None
    };
    with_ctx(|c| c.buffer_data(target, size as usize, bytes.as_deref(), usage));
    Ok(VOID)
}

fn gl_buffer_sub_data(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let offset = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)? as i32;
    let data = ctx.arg_u32(3)?;
    if size < 0 {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    if !with_ctx(|c| c.validate_buffer_sub_data(target, offset, size as usize)) {
        return Ok(VOID);
    }
    if size == 0 {
        return Ok(VOID);
    }
    let bytes = ctx.cpu.read_mem(data, size as u32)?;
    with_ctx(|c| c.buffer_sub_data(target, offset, &bytes));
    Ok(VOID)
}

fn gl_polygon_offset(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let factor = f32::from_bits(ctx.arg_u32(0)?);
    let units = f32::from_bits(ctx.arg_u32(1)?);
    with_ctx(|c| {
        c.state.polygon_factor = factor;
        c.state.polygon_units = units;
    });
    Ok(VOID)
}
fn gl_polygon_offsetx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let factor = ctx.arg_u32(0)? as i32 as f32 / 65536.;
    let units = ctx.arg_u32(1)? as i32;
    with_ctx(|c| {
        c.state.polygon_factor = factor;
        // Shift before float conversion: large fixed values just below an
        // integer must not round across the original driver's integer step.
        c.state.polygon_units = if c.state.intel2700g_depth_bias {
            (units >> 16) as f32
        } else {
            units as f32 / 65536.
        };
    });
    Ok(VOID)
}

fn gl_copy_tex_image_2d(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let level = ctx.arg_u32(1)? as i32;
    let format = ctx.arg_u32(2)?;
    let x = ctx.arg_u32(3)? as i32;
    let y = ctx.arg_u32(4)? as i32;
    let width = ctx.arg_u32(5)? as i32;
    let height = ctx.arg_u32(6)? as i32;
    let border = ctx.arg_u32(7)? as i32;
    with_read_ctx(|c| c.copy_tex_image_2d(target, level, format, x, y, width, height, border));
    Ok(VOID)
}

fn gl_tex_image_2d(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let level = ctx.arg_u32(1)? as i32;
    let internalformat = ctx.arg_u32(2)?;
    let width = ctx.arg_u32(3)?;
    let height = ctx.arg_u32(4)?;
    let border = ctx.arg_u32(5)? as i32;
    let format = ctx.arg_u32(6)?;
    let ty = ctx.arg_u32(7)?;
    let pixels = ctx.arg_u32(8)?;
    if !with_ctx(|c| {
        c.validate_tex_image_2d(
            target,
            level,
            internalformat,
            width,
            height,
            border,
            format,
            ty,
        )
    }) {
        return Ok(VOID);
    }
    if let Some(data) = load_texels(ctx, pixels, width, height, format, ty)? {
        with_ctx(|c| c.tex_image_2d(target, level, width, height, format, ty, &data));
    }
    Ok(VOID)
}

fn gl_tex_sub_image_2d(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let level = ctx.arg_u32(1)? as i32;
    let x = ctx.arg_u32(2)?;
    let y = ctx.arg_u32(3)?;
    let width = ctx.arg_u32(4)?;
    let height = ctx.arg_u32(5)?;
    let format = ctx.arg_u32(6)?;
    let ty = ctx.arg_u32(7)?;
    let pixels = ctx.arg_u32(8)?;
    if !with_ctx(|c| c.validate_tex_sub_image_2d(target, level, x, y, width, height, format, ty)) {
        return Ok(VOID);
    }
    if let Some(data) = load_texels(ctx, pixels, width, height, format, ty)? {
        with_ctx(|c| c.tex_sub_image_2d(target, level, x, y, width, height, format, ty, &data));
    }
    Ok(VOID)
}

/// Copy a `width × height` image of `(format, type)` texels out of guest
/// memory. A null pointer yields an empty vector, which
/// `Context::tex_image_2d` reads as "reserve storage, no data".
fn load_texels(
    ctx: &mut CallCtx<'_>,
    pixels: u32,
    width: u32,
    height: u32,
    format: u32,
    ty: u32,
) -> Result<Option<Vec<u8>>, KernelError> {
    if pixels == 0 || width == 0 || height == 0 {
        return Ok(Some(Vec::new()));
    }
    let bpp =
        with_ctx(|c| c.upload_pixel_layout(format, ty)).expect("validated pixel layout") as u32;
    let limit = driver().max_texture_size();
    if width > limit || height > limit {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(None);
    }
    let row = width as usize * bpp as usize;
    let align = UNPACK_ALIGNMENT.with(Cell::get);
    let stride = row.div_ceil(align) * align;
    let len = if height == 0 {
        0
    } else {
        stride * (height as usize - 1) + row
    };
    let Some(bytes) = optional(ctx.cpu.read_mem(pixels, len as u32))? else {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_OPERATION));
        return Ok(None);
    };
    let mut tight = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        tight.extend_from_slice(&bytes[y * stride..y * stride + row]);
    }
    #[cfg(feature = "experimental-gpu-timing")]
    timing::upload(tight.len());
    Ok(Some(tight))
}

fn gl_tex_parameterf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (target, pname) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    // The filters and wrap modes are enums even in the float entry
    // point, so the guest passes them as a float-encoded enum value.
    let value = argf(ctx, 2)?;
    with_ctx(|c| c.tex_parameter_float(target, pname, value));
    Ok(VOID)
}

fn gl_tex_parameteri(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (target, pname, value) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    with_ctx(|c| c.tex_parameter(target, pname, value));
    Ok(VOID)
}
fn gl_tex_parameterx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (target, pname, value) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    with_ctx(|c| {
        if matches!(
            pname,
            pocket_gles::GL_TEXTURE_MIN_LOD_SGIS | pocket_gles::GL_TEXTURE_MAX_LOD_SGIS
        ) {
            c.tex_parameter_float(target, pname, word_to_f32(value));
        } else {
            c.tex_parameter(target, pname, value);
        }
    });
    Ok(VOID)
}

fn gl_tex_envf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let pname = ctx.arg_u32(1)?;
    let value = argf(ctx, 2)?;
    if !es11::valid_env_target(target, pname) {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
        return Ok(VOID);
    }
    if matches!(pname, 0x8573 | 0x0d1c) && ![1., 2., 4.].contains(&value) {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    if pname == pocket_gles::GL_COORD_REPLACE_OES && ![0., 1.].contains(&value) {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    with_ctx(|c| {
        if pname == pocket_gles::GL_TEXTURE_LOD_BIAS_EXT {
            c.set_lod_bias(value)
        } else {
            c.tex_env(pname, value as u32)
        }
    });
    Ok(VOID)
}
fn gl_tex_envx(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let pname = ctx.arg_u32(1)?;
    let raw = ctx.arg_u32(2)?;
    if !es11::valid_env_target(target, pname) {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
        return Ok(VOID);
    }
    let value = if matches!(pname, 0x8573 | 0x0d1c) {
        let v = word_to_f32(raw);
        if ![1., 2., 4.].contains(&v) {
            with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
            return Ok(VOID);
        }
        v as u32
    } else {
        raw
    };
    with_ctx(|c| {
        if pname == pocket_gles::GL_TEXTURE_LOD_BIAS_EXT {
            c.set_lod_bias(word_to_f32(value))
        } else {
            c.tex_env(pname, value)
        }
    });
    Ok(VOID)
}

/// `glTexEnvfv` / `glTexEnvxv`. `GL_TEXTURE_ENV_COLOR` is the only
/// parameter that needs all four components.
fn tex_env_vector(
    ctx: &mut CallCtx<'_>,
    decode: fn(u32) -> f32,
) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let pname = ctx.arg_u32(1)?;
    if !es11::valid_env_target(target, pname) {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
        return Ok(VOID);
    }
    let ptr = ctx.arg_u32(2)?;
    if pname != pocket_gles::GL_TEXTURE_ENV_COLOR {
        let Some(word) = optional(ctx.cpu.read_u32_le(ptr))? else {
            return Ok(VOID);
        };
        if pname == pocket_gles::GL_COORD_REPLACE_OES {
            let value = if std::ptr::fn_addr_eq(decode, word_to_f32 as fn(u32) -> f32) {
                word as f32
            } else {
                decode(word)
            };
            if ![0., 1.].contains(&value) {
                with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
                return Ok(VOID);
            }
            with_ctx(|c| c.tex_env(pname, value as u32));
            return Ok(VOID);
        }
        if matches!(pname, 0x8573 | 0x0d1c) {
            let v = decode(word);
            if ![1., 2., 4.].contains(&v) {
                with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
                return Ok(VOID);
            }
            with_ctx(|c| c.tex_env(pname, v as u32));
            return Ok(VOID);
        }
        with_ctx(|c| {
            if pname == pocket_gles::GL_TEXTURE_LOD_BIAS_EXT {
                c.set_lod_bias(decode(word))
            } else {
                c.tex_env(
                    pname,
                    if std::ptr::fn_addr_eq(decode, word_to_f32 as fn(u32) -> f32) {
                        word
                    } else {
                        decode(word) as u32
                    },
                )
            }
        });
        return Ok(VOID);
    }
    let Some(bytes) = optional(ctx.cpu.read_mem(ptr, 16))? else {
        return Ok(VOID);
    };
    let mut v = [0f32; 4];
    for (i, c) in bytes.chunks_exact(4).enumerate() {
        v[i] = decode(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    with_ctx(|c| c.set_tex_env_color(v));
    Ok(VOID)
}

fn gl_tex_envfv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    tex_env_vector(ctx, f32::from_bits)
}

fn gl_tex_envxv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    tex_env_vector(ctx, word_to_f32)
}

// ---- drawing ---------------------------------------------------------------

fn gl_draw_arrays(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (mode, first, count) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let mut mem = CpuMem::new(ctx.cpu);
    with_ctx(|c| c.draw_arrays(&mut mem, mode, first, count));
    mem.finish()
}

fn gl_draw_elements(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (mode, count, ty, ptr) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    log::debug!(
        "GLES glDrawElements mode=0x{mode:04x} count={} type=0x{ty:04x} indices=0x{ptr:08x}",
        count,
    );
    let mut mem = CpuMem::new(ctx.cpu);
    with_ctx(|c| c.draw_elements_from_guest(&mut mem, mode, count, ty, ptr));
    mem.finish()
}

// ---- queries ---------------------------------------------------------------

fn gl_get_error(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let e = with_ctx(|c| c.take_error());
    Ok(DispatchOutcome::ReturnedR0(e))
}

fn split_sc15(ctx: &CallCtx<'_>) -> bool {
    ctx.kernel
        .gles_local_ordinals
        .get("libgles_cm.dll")
        .is_some_and(|table| {
            table
                .values()
                .any(|name| name == "glEGLImageTargetTexture2DOES")
        })
}

/// Capabilities shared by integer/float getters, with the correct arity.
fn gl_capability(ctx: &CallCtx<'_>, pname: u32) -> Option<Vec<f32>> {
    let profile = driver();
    let measured = profile.has_measured_limits();
    let [model, projection, texture] = profile.matrix_limits();
    Some(match pname {
        0x0d3a => with_ctx(|c| c.max_viewport_dims())
            .map(|v| v as f32)
            .to_vec(),
        0x0d50 => vec![with_ctx(|c| c.subpixel_bits()) as f32],
        0x0b12 | 0x0b22 if profile == GlesDriver::Intel2700G => vec![1., 1.],
        0x846d | 0x0b12 => with_ctx(|c| c.primitive_size_range(true)).to_vec(),
        0x846e | 0x0b22 => with_ctx(|c| c.primitive_size_range(false)).to_vec(),
        0x8b9a | 0x8b9b
            if profile == GlesDriver::Companion
                || (matches!(profile, GlesDriver::GoForce5500 | GlesDriver::Intel2700G)
                    && with_ctx(|c| c.target.rgb565)) =>
        {
            vec![if pname == 0x8b9a {
                pocket_gles::GL_UNSIGNED_SHORT_5_6_5
            } else {
                pocket_gles::GL_RGB
            } as f32]
        }
        0x80e8 | 0x80e9 if profile == GlesDriver::Intel2700G => vec![65536.],
        0x80e8 | 0x80e9 if measured => vec![4096.],
        0x8871 if measured => vec![with_ctx(|c| c.nv_texture_coordinate_capacity()) as f32],
        0x8872 if measured => vec![with_ctx(|c| c.texture_unit_capacity()) as f32],
        // Fixed-function stages, image units and client coordinates differ.
        // Only the split SC15 DLL exports the EGL image entry point.
        pocket_gles::GL_MAX_TEXTURE_UNITS if profile.supports_ar11() => {
            let split = split_sc15(ctx);
            vec![if split { 2. } else { 4. }]
        }
        0x8b9a => vec![pocket_gles::GL_UNSIGNED_BYTE as f32],
        0x8b9b => vec![pocket_gles::GL_RGBA as f32],
        pocket_gles::GL_MAX_TEXTURE_SIZE => vec![profile.max_texture_size() as f32],
        pocket_gles::GL_MAX_LIGHTS => vec![8.],
        pocket_gles::GL_MAX_TEXTURE_UNITS => vec![with_ctx(|c| c.texture_unit_capacity()) as f32],
        pocket_gles::GL_MAX_MODELVIEW_STACK_DEPTH => vec![model as f32],
        pocket_gles::GL_MAX_PROJECTION_STACK_DEPTH => vec![projection as f32],
        pocket_gles::GL_MAX_TEXTURE_STACK_DEPTH => vec![texture as f32],
        pocket_gles::GL_DEPTH_BITS => vec![with_ctx(|c| {
            if c.target.depth.is_empty() {
                0.
            } else {
                c.state.depth_bits() as f32
            }
        })],
        pocket_gles::GL_STENCIL_BITS => vec![0.],
        pocket_gles::GL_ALPHA_BITS => vec![with_ctx(|c| if c.target.rgb565 { 0. } else { 8. })],
        pocket_gles::GL_RED_BITS | pocket_gles::GL_BLUE_BITS => {
            vec![with_ctx(|c| if c.target.rgb565 { 5. } else { 8. })]
        }
        pocket_gles::GL_GREEN_BITS => vec![with_ctx(|c| if c.target.rgb565 { 6. } else { 8. })],
        pocket_gles::GL_MAX_TEXTURE_LOD_BIAS_EXT if profile != GlesDriver::Intel2700G => {
            vec![profile.max_lod_bias()]
        }
        pocket_gles::GL_NUM_COMPRESSED_TEXTURE_FORMATS => vec![compressed_formats().count() as f32],
        pocket_gles::GL_COMPRESSED_TEXTURE_FORMATS => {
            compressed_formats().map(|v| v as f32).collect()
        }
        _ => return None,
    })
}

fn gl_get_integerv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    es11::query(ctx, es11::Output::Int)
}

fn gl_get_floatv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    es11::query(ctx, es11::Output::Float)
}

fn common_lite(ctx: &CallCtx<'_>) -> bool {
    gles_ord::CL_DLL_NAMES
        .iter()
        .any(|dll| ctx.thunk.dll.eq_ignore_ascii_case(dll))
}

pub(crate) struct ProfileAdapter {
    pub name: &'static str,
    pub vendor_id: u32,
    pub device_id: u32,
    vendor: &'static str,
    version: Option<&'static str>,
}

/// GLES and D3DM see the same adapter. A custom device may override the
/// identity without changing the functions exposed by its driver.
pub(crate) fn profile_adapter() -> Option<ProfileAdapter> {
    #[cfg(feature = "experimental-gpu-timing")]
    if let Some(model) = timing::active_model() {
        use timing::Compatibility;
        let version = match model.compatibility {
            Compatibility::Intel2700G => Some("OpenGL ES-CL 1.0"),
            Compatibility::GoForce5500 => Some("OpenGL ES-CM 1.0"),
            Compatibility::Generic | Compatibility::GoForce4500 => None,
        };
        return Some(ProfileAdapter {
            name: &model.identity.name,
            vendor_id: model.identity.vendor_id,
            device_id: model.identity.device_id,
            vendor: &model.identity.vendor,
            version,
        });
    }
    (driver() == GlesDriver::Intel2700G).then_some(ProfileAdapter {
        name: "Intel(r) 2700G Multimedia Accelerator",
        vendor: "Intel(r) Corporation",
        vendor_id: 0,
        device_id: 0,
        version: Some("OpenGL ES-CL 1.0"),
    })
}

/// `glGetString`. The guest keeps the returned pointer, so the strings
/// live in a guest-side block allocated once and cached for the
/// process's lifetime.
fn gl_get_string(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name = ctx.arg_u32(0)?;
    let adapter = profile_adapter();
    let identity = match driver() {
        GlesDriver::Generic | GlesDriver::Intel2700G => None,
        GlesDriver::Gizmondo | GlesDriver::Companion => Some("GoForce 3D 4500"),
        GlesDriver::GoForce5500 => Some("GoForce 3D 5500"),
    };
    let text = match name {
        pocket_gles::GL_VENDOR if identity.is_some() && adapter.is_none() => "NVIDIA Corporation",
        pocket_gles::GL_VENDOR => adapter.map_or("PocketHLE", |gpu| gpu.vendor),
        pocket_gles::GL_RENDERER => {
            if let Some(gpu) = adapter {
                gpu.name
            } else if let Some(name) = identity {
                name
            } else {
                let renderer = with_ctx(|c| c.renderer_name().to_owned());
                return Ok(DispatchOutcome::ReturnedR0(intern_string(ctx, &renderer)?));
            }
        }
        pocket_gles::GL_VERSION
            if matches!(driver(), GlesDriver::Companion | GlesDriver::GoForce5500)
                && !common_lite(ctx) =>
        {
            "OpenGL ES-CM 1.0"
        }
        pocket_gles::GL_VERSION => match adapter.and_then(|gpu| gpu.version) {
            Some(version) => version,
            None if common_lite(ctx) => "OpenGL ES-CL 1.1",
            None => "OpenGL ES-CM 1.1",
        },
        pocket_gles::GL_EXTENSIONS => {
            return Ok(DispatchOutcome::ReturnedR0(intern_string(
                ctx,
                &extensions(),
            )?))
        }
        _ => {
            with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    Ok(DispatchOutcome::ReturnedR0(intern_string(ctx, text)?))
}

/// Copy `text` into guest memory as NUL-terminated ASCII, reusing the
/// same allocation for repeated queries of the same string.
pub(super) fn intern_string(ctx: &mut CallCtx<'_>, text: &str) -> Result<u32, KernelError> {
    if let Some(va) = ctx.kernel.gles_strings.get(text).copied() {
        return Ok(va);
    }
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    let Some(va) = ctx.kernel.heap.alloc(bytes.len() as u32) else {
        return Ok(0);
    };
    ctx.cpu.write_mem(va, &bytes)?;
    ctx.kernel.gles_strings.insert(text.to_string(), va);
    Ok(va)
}

/// `glReadPixels(x, y, width, height, format, type, pixels)`.
///
/// The software renderer stores RGBA8888 with the top row first, while
/// OpenGL's origin is the lower-left.  Besides the ES baseline
/// RGBA/UNSIGNED_BYTE path, Gizmondo titles use the device driver's native
/// RGB/UNSIGNED_SHORT_5_6_5 readback path (notably Supernaturals when it
/// captures the framebuffer into a 256x256 texture).
fn gl_read_pixels(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let x = ctx.arg_u32(0)? as i32;
    let y = ctx.arg_u32(1)? as i32;
    let w = ctx.arg_u32(2)?;
    let h = ctx.arg_u32(3)?;
    let format = ctx.arg_u32(4)?;
    let ty = ctx.arg_u32(5)?;
    let out = ctx.arg_u32(6)?;
    if out == 0 || w == 0 || h == 0 {
        return Ok(VOID);
    }

    let canonical = driver().pixel_format(format);
    let bytes_per_pixel = match (canonical, ty) {
        (pocket_gles::GL_RGBA, GL_UNSIGNED_BYTE) => 4usize,
        (pocket_gles::GL_RGB, GL_UNSIGNED_BYTE) => 3usize,
        (pocket_gles::GL_RGB, pocket_gles::GL_UNSIGNED_SHORT_5_6_5) => 2usize,
        _ => {
            with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
            return Ok(VOID);
        }
    };

    if w > 4096 || h > 4096 {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    #[cfg(feature = "experimental-gpu-timing")]
    if let Some(outcome) = wait_for_gpu(ctx, timing::deadline())? {
        return Ok(outcome);
    }
    let alignment = PACK_ALIGNMENT.with(Cell::get);
    let stride = (w as usize * bytes_per_pixel).div_ceil(alignment) * alignment;
    let row_bytes = w as usize * bytes_per_pixel;
    let size = (h as usize - 1) * stride + row_bytes;
    if out.checked_add((size - 1) as u32).is_none() {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    let buf = with_read_ctx(|c| {
        c.sync_gpu();
        let mut buf = vec![0u8; size];
        for row in 0..h {
            // GL row 0 is the bottom of the image.
            let src_y = c.target.height as i64 - 1 - (y as i64 + row as i64);
            if src_y < 0 || src_y >= c.target.height as i64 {
                continue;
            }
            for col in 0..w {
                let src_x = x as i64 + col as i64;
                if src_x < 0 || src_x >= c.target.width as i64 {
                    continue;
                }
                let s = ((src_y as u32 * c.target.width + src_x as u32) * 4) as usize;
                match (canonical, ty) {
                    (pocket_gles::GL_RGBA | pocket_gles::GL_RGB, GL_UNSIGNED_BYTE) => {
                        let d = row as usize * stride + col as usize * bytes_per_pixel;
                        let pixel = &mut buf[d..d + bytes_per_pixel];
                        pixel.copy_from_slice(&c.target.color[s..s + bytes_per_pixel]);
                        if canonical != format {
                            pixel.swap(0, 2);
                        }
                        // RGB565 surfaces have no alpha even if the host target does.
                        if c.target.rgb565 && bytes_per_pixel == 4 {
                            pixel[3] = 255;
                        }
                    }
                    (pocket_gles::GL_RGB, pocket_gles::GL_UNSIGNED_SHORT_5_6_5) => {
                        let r = c.target.color[s] as u16;
                        let g = c.target.color[s + 1] as u16;
                        let b = c.target.color[s + 2] as u16;
                        let rgb565 = ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3);
                        let d = row as usize * stride + col as usize * 2;
                        buf[d..d + 2].copy_from_slice(&rgb565.to_le_bytes());
                    }
                    _ => unreachable!(),
                }
            }
        }
        buf
    });
    for row in 0..h as usize {
        let offset = row * stride;
        ctx.cpu
            .write_mem(out + offset as u32, &buf[offset..offset + row_bytes])?;
    }
    Ok(VOID)
}

// ---- accepted and ignored --------------------------------------------------

/// Entry points whose effect our rasterizer has no equivalent for.
/// Silently succeeding matches what a device without the feature does
/// and keeps the guest from bailing out on a spurious `GL_INVALID_*`.
fn gl_pixel_store(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pname = ctx.arg_u32(0)?;
    let value = ctx.arg_u32(1)?;
    if !matches!(
        pname,
        pocket_gles::GL_PACK_ALIGNMENT | pocket_gles::GL_UNPACK_ALIGNMENT
    ) {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_ENUM));
    } else if !matches!(value, 1 | 2 | 4 | 8) {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
    } else if pname == pocket_gles::GL_PACK_ALIGNMENT {
        PACK_ALIGNMENT.with(|s| s.set(value as usize));
    } else {
        UNPACK_ALIGNMENT.with(|s| s.set(value as usize));
    }
    Ok(VOID)
}

#[cfg(feature = "experimental-gpu-timing")]
fn wait_for_gpu(
    ctx: &mut CallCtx<'_>,
    deadline: Option<std::time::Instant>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    match deadline {
        Some(end) => crate::coredll::wait_display_until(ctx, end),
        None => Ok(None),
    }
}

/// GL completion is independent of EGL presentation and framebuffer readback.
fn gl_finish(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    #[cfg(feature = "experimental-gpu-timing")]
    if let (Some(end), console) = timing::sync_timing() {
        if console {
            // The host and the modeled GPU can complete in parallel.
            return Ok(crate::ddraw::wait_once(_ctx, |_, _| {
                with_ctx(|c| c.finish());
                end
            })?
            .unwrap_or(VOID));
        }
        if let Some(outcome) = wait_for_gpu(_ctx, Some(end))? {
            return Ok(outcome);
        }
    }
    with_ctx(|c| c.finish());
    Ok(VOID)
}

fn gl_flush(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    with_ctx(|c| c.flush());
    Ok(VOID)
}

/// `glCompressedTexImage2D(target, level, internalformat, width,
/// height, border, imageSize, data)` — eight arguments, four on the
/// stack. The software decoder accepts ATC and DXT1 formats used by
/// Gizmondo DDS assets.
fn gl_compressed_tex_image_2d(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let level = ctx.arg_u32(1)? as i32;
    let format = ctx.arg_u32(2)?;
    let width = ctx.arg_u32(3)?;
    let height = ctx.arg_u32(4)?;
    let border = ctx.arg_u32(5)? as i32;
    let size = ctx.arg_u32(6)?;
    let data = ctx.arg_u32(7)?;
    let Some(needed) = with_ctx(|c| {
        c.validate_compressed_tex_image_2d(target, level, width, height, format, border)
    }) else {
        return Ok(VOID);
    };
    // Some legacy ATC uploaders pass the RGB565 allocation size even
    // though the ATC image at its start occupies only half that space.
    let padded_atc = matches!(
        format,
        pocket_gles::GL_ATC_RGBA_EXPLICIT_ALPHA_AMD
            | pocket_gles::GL_ATC_RGBA_INTERPOLATED_ALPHA_AMD
    ) && needed.checked_mul(2) == Some(size as usize);
    if size as usize != needed && !padded_atc {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    let size = needed as u32;
    let bytes = if data == 0 || size == 0 {
        Vec::new()
    } else {
        let Some(bytes) = optional(ctx.cpu.read_mem(data, size))? else {
            with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_OPERATION));
            return Ok(VOID);
        };
        bytes
    };
    #[cfg(feature = "experimental-gpu-timing")]
    timing::compressed_upload(format, bytes.len());
    with_ctx(|c| c.compressed_tex_image_2d(target, level, width, height, format, &bytes));
    Ok(VOID)
}

fn gl_current_palette_matrix(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let index = ctx.arg_u32(0)?;
    with_ctx(|c| c.set_palette_index(index));
    Ok(VOID)
}

fn gl_load_palette_from_modelview(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    with_ctx(|c| c.load_palette_from_modelview());
    Ok(VOID)
}

fn gl_point_size_pointer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ty = ctx.arg_u32(0)?;
    let stride = ctx.arg_u32(1)?;
    let pointer = ctx.arg_u32(2)?;
    with_ctx(|c| c.set_point_size_pointer(ty, stride, pointer));
    Ok(VOID)
}

fn gl_logic_op(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let op = ctx.arg_u32(0)?;
    with_ctx(|c| c.logic_op(op));
    Ok(VOID)
}

fn gl_copy_tex_sub_image_2d(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = (0..8)
        .map(|i| ctx.arg_u32(i))
        .collect::<Result<Vec<_>, _>>()?;
    with_read_ctx(|c| {
        c.copy_tex_sub_image_2d(
            a[0],
            a[1] as i32,
            a[2] as i32,
            a[3] as i32,
            a[4] as i32,
            a[5] as i32,
            a[6] as i32,
            a[7] as i32,
        )
    });
    Ok(VOID)
}

fn gl_compressed_tex_sub_image_2d(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = (0..9)
        .map(|i| ctx.arg_u32(i))
        .collect::<Result<Vec<_>, _>>()?;
    // Validate size before touching guest memory; dimensions above GL limits cannot be valid.
    if (a[7] as i32) < 0 || a[7] > driver().max_texture_size().pow(2) * 4 {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    let needed = with_ctx(|c| {
        c.validate_compressed_tex_sub_image_2d(
            a[0],
            a[1] as i32,
            a[2] as i32,
            a[3] as i32,
            a[4] as i32,
            a[5] as i32,
            a[6],
        )
    });
    let Some(needed) = needed else {
        return Ok(VOID);
    };
    if a[7] as usize != needed {
        with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
        return Ok(VOID);
    }
    let bytes = if a[7] == 0 {
        Vec::new()
    } else {
        match optional(ctx.cpu.read_mem(a[8], a[7]))? {
            Some(bytes) => bytes,
            None => {
                with_ctx(|c| c.set_error(pocket_gles::GL_INVALID_VALUE));
                return Ok(VOID);
            }
        }
    };
    #[cfg(feature = "experimental-gpu-timing")]
    timing::compressed_upload(a[6], bytes.len());
    with_ctx(|c| {
        c.compressed_tex_sub_image_2d(
            a[0],
            a[1] as i32,
            a[2] as i32,
            a[3] as i32,
            a[4] as i32,
            a[5] as i32,
            a[6],
            &bytes,
        )
    });
    Ok(VOID)
}

// ---- EGL -------------------------------------------------------------------
//
// One display; context and offscreen-surface handles are unique per run.

/// The single `EGLDisplay` we hand out.
const DISPLAY_HANDLE: u32 = 0x4547_0001;
/// The RGB565 configuration; the optional profile exposes only RGBA8888.
const CONFIG_HANDLE: u32 = 0x4547_0002;
const CONFIG_RGBA_HANDLE: u32 = 0x4547_0005;
const CONFIG_RGBA_COLOR_PBUFFER: u32 = 0x4547_0006;
/// First window surface; later windows receive fresh handles.
const SURFACE_HANDLE: u32 = 0x4547_0003;
/// First context handle; subsequent creations receive distinct handles.
const CONTEXT_HANDLE: u32 = 0x4547_0004;

/// Sticky EGL error, independent of GL errors, scoped to the guest thread.
fn set_egl_error(code: u32) {
    EGL_ERROR.with(|error| {
        if error.get() == EGL_SUCCESS {
            error.set(code);
        }
    });
}

fn egl_get_display(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // `EGL_DEFAULT_DISPLAY` is 0 and a real HDC is not, but both mean
    // "the screen" here.
    let _native = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(DISPLAY_HANDLE))
}

// Both the combined and standalone SC15 libraries report EGL 1.2.
fn egl_version() -> (i32, &'static str) {
    match driver() {
        GlesDriver::GoForce5500 => (2, "1.2"),
        GlesDriver::Intel2700G => (0, "1.0 build 1"),
        GlesDriver::Generic => (1, "1.1 PocketHLE"),
        _ => (1, "1.1"),
    }
}

fn egl_initialize(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dpy = ctx.arg_u32(0)?;
    if dpy != DISPLAY_HANDLE {
        set_egl_error(EGL_BAD_DISPLAY);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let major = ctx.arg_u32(1)?;
    let minor = ctx.arg_u32(2)?;
    if major != 0 {
        ctx.cpu.write_mem(major, &1i32.to_le_bytes())?;
    }
    if minor != 0 {
        ctx.cpu.write_mem(minor, &egl_version().0.to_le_bytes())?;
    }
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        s.initialized = true;
        s.config_locked = true;
    });
    if with_ctx(|c| c.gpu_requested()) {
        set_gpu_renderer(true);
    }
    log::info!(
        "eglInitialize() -> EGL 1.{} (PocketHLE {}; surface formats: {})",
        egl_version().0,
        with_ctx(|c| if c.gpu_active() {
            "host GPU"
        } else {
            "software"
        }),
        SURFACES.with(|s| match s.borrow().effective_surface_format() {
            EglSurfaceFormat::Auto => "RGB565 + RGBA8888",
            EglSurfaceFormat::Rgb565Only => "RGB565 only",
            EglSurfaceFormat::Rgba8888Only => "RGBA8888 only",
        })
    );
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

// Termination must not invalidate a context or framebuffer still current.
// Its pending deletion is collected by the next successful unbind/rebind.
fn egl_terminate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    egl_context::reap_finished_threads(ctx.kernel);
    if ctx.arg_u32(0)? != DISPLAY_HANDLE {
        set_egl_error(EGL_BAD_DISPLAY);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        if s.initialized {
            s.initialized = false;
            for record in s.contexts.values_mut() {
                record.deleted = true;
            }
            for image in s.images.values_mut() {
                image.deleted = true;
            }
            s.collect_contexts();
            s.collect();
        }
    });
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

/// Configuration entry points share the same virtual attachment description.
fn egl_config_display(ctx: &mut CallCtx<'_>) -> Result<bool, KernelError> {
    if ctx.arg_u32(0)? != DISPLAY_HANDLE {
        set_egl_error(EGL_BAD_DISPLAY);
        return Ok(false);
    }
    if !SURFACES.with(|s| s.borrow().initialized) {
        set_egl_error(pocket_gles::EGL_NOT_INITIALIZED);
        return Ok(false);
    }
    Ok(true)
}

fn egl_config_output(
    ctx: &mut CallCtx<'_>,
    configs: u32,
    size: i32,
    num: u32,
    matched: &[u32],
) -> Result<DispatchOutcome, KernelError> {
    let count = if configs == 0 {
        matched.len()
    } else {
        matched.len().min(size.max(0) as usize)
    };
    if configs != 0 {
        for (index, config) in matched.iter().take(count).enumerate() {
            ctx.cpu
                .write_mem(configs + index as u32 * 4, &config.to_le_bytes())?;
        }
    }
    let count = count as i32;
    ctx.cpu.write_mem(num, &count.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn egl_get_configs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let (configs, size, num) = (ctx.arg_u32(1)?, ctx.arg_u32(2)? as i32, ctx.arg_u32(3)?);
    if num == 0 || configs != 0 && size < 0 {
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    egl_config_output(ctx, configs, size, num, egl_config::Config::handles())
}

fn egl_choose_config(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let (attribs, configs, size, num) = (
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)? as i32,
        ctx.arg_u32(4)?,
    );
    if num == 0 || configs != 0 && size < 0 {
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let matched = egl_config::read_pairs(ctx, attribs)?
        .ok_or(pocket_gles::EGL_BAD_ATTRIBUTE)
        .and_then(|pairs| {
            let mut matched = Vec::new();
            // Filter first, then apply EGL configuration ordering before truncation.
            for &handle in egl_config::Config::handles() {
                let config =
                    egl_config::Config::from_handle(handle).ok_or(pocket_gles::EGL_BAD_CONFIG)?;
                if config.matches(&pairs)? {
                    matched.push(config);
                }
            }
            matched.sort_by_key(|config| config.sort_key(&pairs));
            Ok(matched
                .into_iter()
                .map(|config| config.spec.handle)
                .collect::<Vec<_>>())
        });
    match matched {
        Ok(matched) => egl_config_output(ctx, configs, size, num, &matched),
        Err(error) => {
            set_egl_error(error);
            Ok(DispatchOutcome::ReturnedR0(EGL_FALSE))
        }
    }
}

fn egl_get_config_attrib(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(config) = egl_surface_args(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    };
    let (attribute, out) = (ctx.arg_u32(2)?, ctx.arg_u32(3)?);
    let Some(value) = config.attribute(attribute) else {
        set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    };
    if out == 0 {
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    ctx.cpu.write_mem(out, &value.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

/// `eglCreateWindowSurface(dpy, config, window, attrib_list)`. The
/// surface is sized from the kernel framebuffer, which is what the
/// frontend actually shows.
fn egl_create_window_surface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(selected) = egl_surface_args(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(EGL_NO_SURFACE));
    };
    if selected.surface_types() & pocket_gles::EGL_WINDOW_BIT == 0 {
        set_egl_error(pocket_gles::EGL_BAD_MATCH);
        return Ok(DispatchOutcome::ReturnedR0(EGL_NO_SURFACE));
    }
    let window = ctx.arg_u32(2)?;
    // WinCE parses the deprecated null-window size hints but its native
    // window factory cannot allocate a window on the default display.
    let null_window = window == 0 && driver().has_measured_limits();
    // The 2005-10-13 GoForce driver never reads attrib_list here (including
    // its address). Keep that device behavior: applications can reuse their
    // eglChooseConfig list. Other profiles retain EGL attribute validation.
    if !with_ctx(|c| c.driver.is_gizmondo()) {
        let attribs = ctx.arg_u32(3)?;
        match egl_config::read_pairs(ctx, attribs)? {
            Some(pairs)
                if pairs.iter().all(|&(key, _)| {
                    null_window && matches!(key, pocket_gles::EGL_WIDTH | pocket_gles::EGL_HEIGHT)
                }) => {}
            _ => {
                set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
                return Ok(DispatchOutcome::ReturnedR0(EGL_NO_SURFACE));
            }
        }
    }
    if window == 0 {
        set_egl_error(if null_window {
            pocket_gles::EGL_BAD_ALLOC
        } else {
            pocket_gles::EGL_BAD_NATIVE_WINDOW
        });
        return Ok(DispatchOutcome::ReturnedR0(EGL_NO_SURFACE));
    }
    let spec = selected.spec;
    let config = spec.handle;
    let goforce = with_ctx(|c| c.driver.is_gizmondo());
    let (w, h) = (ctx.kernel.framebuffer.width, ctx.kernel.framebuffer.height);
    let handle = SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        // The kiosk MultiBoot launcher destroys its current surface before SDCreateProcess
        // and recreates it on return. A deleted image keeps its backing until unbound,
        // but must not reserve the native window against a new live surface.
        if let Some((&handle, _)) = s
            .images
            .iter()
            .find(|(_, i)| !i.deleted && i.window == Some(window))
        {
            // Keep the historical repeated-window acceptance in the GoForce profile.
            if goforce {
                return handle;
            }
            set_egl_error(pocket_gles::EGL_BAD_ALLOC);
            return 0;
        }
        // A probe can terminate EGL before the first window. Do not reuse
        // an image that is still active pending deletion.
        let handle = if !s.window_issued && s.images.get(&SURFACE_HANDLE).is_none_or(|i| !i.deleted)
        {
            SURFACE_HANDLE
        } else {
            s.next
        };
        let Some(mut image) = s.prepare_image(handle, w, h, config) else {
            set_egl_error(pocket_gles::EGL_BAD_ALLOC);
            return EGL_NO_SURFACE;
        };
        image.window = Some(window);
        s.images.insert(handle, image);
        s.window_issued = true;
        if handle == s.next {
            s.next += 1;
        }
        handle
    });
    if handle != 0 {
        log::info!(
            "eglCreateWindowSurface() -> {w}×{h} {}",
            if spec.rgb565() { "RGB565" } else { "RGBA8888" }
        );
    }
    Ok(DispatchOutcome::ReturnedR0(handle))
}

fn egl_create_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(selected) = egl_surface_args(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    // EGL 1.1 recognizes no context creation attributes. The dated GoForce
    // driver applies the same empty-list check before checking share_context.
    let attribs = ctx.arg_u32(3)?;
    if !matches!(egl_config::read_pairs(ctx, attribs)?, Some(pairs) if pairs.is_empty()) {
        set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let share = ctx.arg_u32(2)?;
    let config = selected.spec.handle;
    let handle = SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        let h = s.create_context(share);
        if let Some(record) = s.contexts.get_mut(&h) {
            record.config = config;
        }
        h
    });
    Ok(DispatchOutcome::ReturnedR0(handle))
}

fn egl_query_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let handle = ctx.arg_u32(1)?;
    if !SURFACES.with(|s| s.borrow().contexts.contains_key(&handle)) {
        set_egl_error(pocket_gles::EGL_BAD_CONTEXT);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    if ctx.arg_u32(2)? != EGL_CONFIG_ID {
        set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let out = ctx.arg_u32(3)?;
    if out == 0 {
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let config = SURFACES.with(|s| s.borrow().contexts[&handle].config);
    let Some(spec) = SurfaceSpec::lookup(config) else {
        set_egl_error(pocket_gles::EGL_BAD_CONFIG);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    };
    let id = spec.id;
    ctx.cpu.write_mem(out, &id.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn egl_surface_args(ctx: &mut CallCtx<'_>) -> Result<Option<egl_config::Config>, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(None);
    }
    let config = egl_config::Config::from_handle(ctx.arg_u32(1)?);
    if config.is_none() {
        set_egl_error(pocket_gles::EGL_BAD_CONFIG);
    }
    Ok(config)
}
fn allocate_surface(width: u32, height: u32, pixmap: Option<u32>, config: u32) -> u32 {
    let limit = egl_config::pbuffer_limit(driver());
    if width > limit || height > limit {
        set_egl_error(pocket_gles::EGL_BAD_ALLOC);
        return EGL_NO_SURFACE;
    }
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        let handle = s.next;
        let Some(mut image) = s.prepare_image(handle, width, height, config) else {
            set_egl_error(pocket_gles::EGL_BAD_ALLOC);
            return EGL_NO_SURFACE;
        };
        image.pixmap = pixmap;
        s.images.insert(handle, image);
        s.next += 1;
        handle
    })
}
fn egl_create_pbuffer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(selected) = egl_surface_args(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let address = ctx.arg_u32(2)?;
    let Some(pairs) = egl_config::read_pairs(ctx, address)? else {
        set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let (mut w, mut h, mut largest) = (0i32, 0i32, false);
    let (mut format, mut target, mut mipmap) = (0x305c, 0x305c, false);
    for (key, value) in pairs {
        match key {
            pocket_gles::EGL_WIDTH => w = value,
            pocket_gles::EGL_HEIGHT => h = value,
            pocket_gles::EGL_LARGEST_PBUFFER => largest = value != 0,
            0x3080 if matches!(value, 0x305c | 0x305d | 0x305e) => format = value,
            0x3081 if matches!(value, 0x305c | 0x305f) => target = value,
            0x3082 => mipmap = value != 0,
            _ => {
                set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        }
    }
    if w < 0 || h < 0 {
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // Config explicitly reports BIND_TO_TEXTURE_{RGB,RGBA}=FALSE. Reject
    // incompatible texture-bound requests, rather than pretending to bind.
    if format != 0x305c || target != 0x305c {
        set_egl_error(pocket_gles::EGL_BAD_MATCH);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if largest {
        let limit = egl_config::pbuffer_limit(driver()) as i32;
        w = w.min(limit);
        h = h.min(limit);
    }
    let handle = allocate_surface(w as u32, h as u32, None, selected.spec.handle);
    if handle != 0 {
        SURFACES.with(|s| {
            let mut s = s.borrow_mut();
            let image = s.images.get_mut(&handle).unwrap();
            image.largest = largest;
            image.mipmap = mipmap;
        });
    }
    Ok(DispatchOutcome::ReturnedR0(handle))
}
fn egl_create_pixmap(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(selected) = egl_surface_args(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if selected.surface_types() & pocket_gles::EGL_PIXMAP_BIT == 0 {
        set_egl_error(pocket_gles::EGL_BAD_MATCH);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let attribs = ctx.arg_u32(3)?;
    match egl_config::read_pairs(ctx, attribs)? {
        Some(pairs) if pairs.is_empty() => {}
        _ => {
            set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
            return Ok(DispatchOutcome::ReturnedR0(EGL_NO_SURFACE));
        }
    }
    let bitmap = ctx.arg_u32(2)?;
    if SURFACES.with(|s| {
        s.borrow()
            .images
            .values()
            .any(|i| i.pixmap == Some(bitmap) && !i.deleted)
    }) {
        set_egl_error(pocket_gles::EGL_BAD_ALLOC);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(bm) = ctx.kernel.gdi.bitmap(bitmap) else {
        set_egl_error(pocket_gles::EGL_BAD_NATIVE_PIXMAP);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let (w, h) = (bm.width, bm.height);
    let handle = allocate_surface(w, h, Some(bitmap), selected.spec.handle);
    if handle != 0 {
        if let Some(pixels) = crate::coredll::snapshot_bitmap_pixels(ctx, bitmap) {
            SURFACES.with(|s| {
                let mut s = s.borrow_mut();
                if let Some(b) = s.images.get_mut(&handle).and_then(|i| i.buffers.as_mut()) {
                    b.write_rgb565(&pixels);
                }
            });
        }
    }
    Ok(DispatchOutcome::ReturnedR0(handle))
}
fn egl_destroy_surface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let surface = ctx.arg_u32(1)?;
    flush_pixmap(ctx, surface)?;
    let ok = SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(i) = s.images.get_mut(&surface) {
            i.deleted = true;
            s.collect();
            true
        } else {
            false
        }
    });
    if !ok {
        set_egl_error(pocket_gles::EGL_BAD_SURFACE);
    }
    Ok(DispatchOutcome::ReturnedR0(ok as u32))
}
fn egl_destroy_context(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let handle = ctx.arg_u32(1)?;
    let ok = SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        let Some(record) = s.contexts.get_mut(&handle) else {
            return false;
        };
        record.deleted = true;
        s.collect_contexts();
        true
    });
    if !ok {
        set_egl_error(pocket_gles::EGL_BAD_CONTEXT);
    }
    Ok(DispatchOutcome::ReturnedR0(ok as u32))
}

/// EGL 1.2+ compatibility export: detach this thread, not the display.
fn egl_release_thread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    unbind_egl(ctx)?;
    EGL_ERROR.with(|e| e.set(EGL_SUCCESS));
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn unbind_egl(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    let old = SURFACES.with(|s| s.borrow().draw);
    flush_pixmap(ctx, old)?;
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        with_ctx(|c| {
            c.flush();
            s.select(c, 0);
        });
        let current = s.current;
        if let Some(record) = s.contexts.get_mut(&current) {
            record.owner = None;
        }
        s.current = 0;
        s.bound = false;
        s.draw = 0;
        s.read = 0;
        s.collect_contexts();
        s.collect();
    });
    Ok(())
}
fn egl_make_current(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    egl_context::reap_finished_threads(ctx.kernel);
    let (dpy, draw, read, handle) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    if dpy != DISPLAY_HANDLE {
        set_egl_error(EGL_BAD_DISPLAY);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    if handle == 0 && draw == 0 && read == 0 {
        unbind_egl(ctx)?;
        return Ok(DispatchOutcome::ReturnedR0(EGL_TRUE));
    }
    let valid = SURFACES.with(|s| {
        let s = s.borrow();
        let error = if !s.initialized {
            Some(pocket_gles::EGL_NOT_INITIALIZED)
        } else if handle == 0 || draw == 0 || read == 0 {
            Some(pocket_gles::EGL_BAD_MATCH)
        } else if s.contexts.get(&handle).is_none_or(|c| c.deleted) {
            Some(pocket_gles::EGL_BAD_CONTEXT)
        } else if [draw, read]
            .iter()
            .any(|h| s.images.get(h).is_none_or(|i| i.deleted))
        {
            Some(pocket_gles::EGL_BAD_SURFACE)
        } else if [draw, read]
            .iter()
            .any(|h| s.images[h].config != s.contexts[&handle].config)
        {
            Some(pocket_gles::EGL_BAD_MATCH)
        } else if s.contexts[&handle].owner.is_some_and(|t| t != s.thread)
            || s.threads.values().any(|t| {
                t.context != 0 && [draw, read].iter().any(|h| *h == t.draw || *h == t.read)
            })
        {
            Some(pocket_gles::EGL_BAD_ACCESS)
        } else if s.context_lost(draw) || s.context_lost(read) {
            Some(EGL_CONTEXT_LOST_IMG)
        } else {
            None
        };
        if let Some(error) = error {
            set_egl_error(error);
            false
        } else {
            true
        }
    });
    if !valid {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let old = SURFACES.with(|s| s.borrow().draw);
    flush_pixmap(ctx, old)?;
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        with_ctx(|c| {
            c.flush();
            s.select(c, 0);
        });
        let current = s.current;
        if let Some(record) = s.contexts.get_mut(&current) {
            record.owner = None;
        }
        s.activate(handle);
        let first = !s.contexts[&handle].ever_bound;
        with_ctx(|c| {
            s.select(c, draw);
            if first {
                c.set_viewport(0, 0, c.target.width as i32, c.target.height as i32);
                c.set_scissor(0, 0, c.target.width as i32, c.target.height as i32);
            }
        });
        let thread = s.thread;
        let record = s.contexts.get_mut(&handle).unwrap();
        record.ever_bound = true;
        record.owner = Some(thread);
        s.current = handle;
        s.draw = draw;
        s.read = read;
        s.bound = true;
        s.collect_contexts();
        s.collect();
    });
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn egl_get_current_display(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(SURFACES.with(|s| {
        if s.borrow().bound {
            DISPLAY_HANDLE
        } else {
            0
        }
    })))
}

fn egl_get_current_context(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(SURFACES.with(|s| {
        if s.borrow().bound {
            s.borrow().current
        } else {
            0
        }
    })))
}

fn egl_get_current_surface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let selector = ctx.arg_u32(0)?;
    let surface = SURFACES.with(|s| {
        let s = s.borrow();
        match selector {
            pocket_gles::EGL_DRAW => s.draw,
            pocket_gles::EGL_READ => s.read,
            _ => {
                set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
                0
            }
        }
    });
    Ok(DispatchOutcome::ReturnedR0(surface))
}

fn egl_get_error(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        EGL_ERROR.with(|error| error.replace(EGL_SUCCESS)),
    ))
}

const EGL_CLIENT_APIS: u32 = 0x308d;

fn egl_query_string(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let name = ctx.arg_u32(1)?;
    let text = match name {
        EGL_VENDOR if driver() == GlesDriver::Intel2700G => "Imagination Technologies",
        EGL_VENDOR if driver().supports_combiners() => "NVIDIA",
        EGL_VENDOR => "PocketHLE",
        EGL_VERSION => egl_version().1,
        EGL_CLIENT_APIS if driver().supports_ar11() => "OpenGL_ES",
        EGL_EXTENSIONS if driver() == GlesDriver::Intel2700G => "EGL_IMG_power_management",
        EGL_EXTENSIONS if has_system_time() => "EGL_NV_nullwindow EGL_NV_system_time",
        EGL_EXTENSIONS if driver() == GlesDriver::Companion => "EGL_NV_nullwindow",
        EGL_EXTENSIONS => "",
        _ => {
            set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    Ok(DispatchOutcome::ReturnedR0(intern_string(ctx, text)?))
}

/// `eglQuerySurface(dpy, surface, attribute, *value)`.
fn egl_query_surface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let surface = ctx.arg_u32(1)?;
    let dims = SURFACES.with(|s| {
        s.borrow().images.get(&surface).map(|i| {
            (
                i.width,
                i.height,
                i.largest,
                i.mipmap,
                i.window.is_none() && i.pixmap.is_none(),
                i.config,
            )
        })
    });
    let Some((w, h, largest, mipmap, pbuffer, config)) = dims else {
        set_egl_error(pocket_gles::EGL_BAD_SURFACE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    };
    let attribute = ctx.arg_u32(2)?;
    let out = ctx.arg_u32(3)?;
    let value: i32 = match attribute {
        pocket_gles::EGL_WIDTH => w as i32,
        pocket_gles::EGL_HEIGHT => h as i32,
        EGL_CONFIG_ID => match SurfaceSpec::lookup(config) {
            Some(spec) => spec.id,
            None => {
                set_egl_error(pocket_gles::EGL_BAD_CONFIG);
                return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
            }
        },
        pocket_gles::EGL_LARGEST_PBUFFER => largest as i32,
        0x3080 | 0x3081 => 0x305c, // NO_TEXTURE
        0x3082 => mipmap as i32,
        0x3083 => 0, // MIPMAP_TEXTURE / MIPMAP_LEVEL
        _ => {
            set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
            return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
        }
    };
    if out == 0 {
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    if !pbuffer
        && matches!(
            attribute,
            pocket_gles::EGL_LARGEST_PBUFFER | 0x3080..=0x3083
        )
    {
        return Ok(DispatchOutcome::ReturnedR0(EGL_TRUE));
    }
    ctx.cpu.write_mem(out, &value.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

/// Publish through the same immutable window-frame handoff for both guest APIs.
pub(crate) fn publish_shared_window(
    ctx: &mut CallCtx<'_>,
    snapshot: impl FnOnce(&SharedContextSource) -> Option<SharedFrame>,
) -> Result<bool, KernelError> {
    let (w, h) = ctx.kernel.framebuffer.logical_size();
    let enabled = SHARED_EXPORT.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|p| p.load(std::sync::atomic::Ordering::Relaxed))
    });
    // When the CPU can fault in mapped GAPI bytes, retain the immutable image
    // and populate RAM only on a real guest/HLE access. Other backends/layouts
    // keep canonical bytes eagerly, preserving retained-pointer correctness.
    let mapped_defer = ctx.kernel.fb_mapped
        && pocket_kernel::framebuffer::gapi_memory::eligible(ctx.cpu, ctx.kernel);
    let mut memory_error = None;
    let measure_ips = ctx.kernel.framebuffer.ips_enabled();
    let shared = if enabled && !measure_ips && (!ctx.kernel.fb_mapped || mapped_defer) {
        pocket_gles::gpu::configured_shared_context_source().and_then(|source| {
            let frame = snapshot(&source)?;
            let provider =
                deferred_frame::GlesCpuPixelSource::new(frame.clone(), source, (w, h)).ok()?;
            let provider: std::sync::Arc<dyn pocket_kernel::framebuffer::deferred::CpuPixelSource> =
                std::sync::Arc::new(provider);
            let identity = std::sync::Arc::downgrade(&provider);
            if ctx.kernel.fb_mapped {
                match pocket_kernel::framebuffer::gapi_memory::defer(
                    ctx.cpu,
                    ctx.kernel,
                    provider.clone(),
                ) {
                    Ok(true) => {}
                    Ok(false) => return None,
                    Err(error) => {
                        memory_error = Some(error);
                        return None;
                    }
                }
            }
            match ctx.kernel.framebuffer.publish_gpu(provider) {
                Ok(()) => Some((frame, identity)),
                Err(error) => {
                    log::warn!("Shared swap publication unavailable: {error}");
                    if let Err(error) = pocket_kernel::framebuffer::gapi_memory::discard(ctx.cpu) {
                        memory_error = Some(error);
                    }
                    None
                }
            }
        })
    } else {
        None
    };
    if let Some(error) = memory_error {
        return Err(error.into());
    }
    SHARED_SWAP_REASON.with(|reason| {
        reason.set(if shared.is_some() {
            None
        } else if measure_ips {
            Some("ips_requires_cpu_pixels")
        } else if !enabled {
            Some("shared_export_policy_disabled")
        } else if ctx.kernel.fb_mapped {
            Some("mapped_gapi_requires_cpu_pixels")
        } else if pocket_gles::gpu::configured_shared_context_source().is_none() {
            Some("no_ui_shared_context_source")
        } else {
            Some("swap_snapshot_unavailable_or_publication_rejected")
        });
    });
    let published = shared.is_some();
    SHARED_WINDOW.with(|s| {
        s.replace(shared.map(|(frame, identity)| {
            (
                ctx.kernel.framebuffer.frame_counter,
                ctx.kernel.framebuffer.authority_epoch(),
                frame,
                identity,
            )
        }));
    });
    Ok(published)
}

fn window_deadline(
    sync_to_lcd: bool,
    clock: &pocket_kernel::framebuffer::DirectDrawTiming,
    now: std::time::Instant,
) -> std::time::Instant {
    // Use the existing LCD phase, never the end of the last host readback.
    // Keep explicit user overrides and the unpaced path unchanged.
    if sync_to_lcd && matches!(clock.frame_rate_limit, None | Some(60)) {
        return clock.blank_deadline(now, false);
    }
    clock.present_deadline(now)
}

/// `eglSwapBuffers` — the only place GL output becomes visible.
/// Converts the RGBA8888 render target down to the kernel
/// framebuffer's RGB565 and marks it dirty so the frontend picks it up.
pub(crate) fn egl_swap_buffers(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let surface = ctx.arg_u32(1)?;
    let valid = SURFACES.with(|s| {
        let s = s.borrow();
        s.bound && s.images.contains_key(&surface) && (s.draw == surface || s.read == surface)
    });
    if !valid {
        set_egl_error(pocket_gles::EGL_BAD_SURFACE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    if SURFACES.with(|s| s.borrow().context_lost(surface)) {
        set_egl_error(EGL_CONTEXT_LOST_IMG);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    #[cfg(feature = "experimental-gpu-timing")]
    let (deadline, sync_to_lcd) = timing::sync_timing();
    #[cfg(feature = "experimental-gpu-timing")]
    if let Some(outcome) = wait_for_gpu(ctx, deadline)? {
        return Ok(outcome);
    }
    #[cfg(not(feature = "experimental-gpu-timing"))]
    let sync_to_lcd = false;
    let draw = surface;
    if !SURFACES.with(|s| s.borrow().images[&draw].window.is_some()) {
        flush_pixmap(ctx, draw)?;
        SURFACES.with(|s| {
            let mut s = s.borrow_mut();
            let active = s.active;
            with_ctx(|c| {
                s.select(c, surface);
                c.sync_gpu();
                s.select(c, active);
            });
        });
        return Ok(DispatchOutcome::ReturnedR0(EGL_TRUE));
    }
    // Frontend snapshot throttling does not pace guest execution. Battlestations
    // runs its simulation too quickly once GPU rendering removes the incidental
    // software rasterization cost. Use the same modeled 60 Hz LCD as DirectDraw,
    // including cooperative retries and one-shot credit for explicit blank waits.
    // Offscreen swaps above are synchronization, not display presentations.
    if let Some(outcome) = crate::ddraw::wait_display_with(ctx, None, |clock, now| {
        window_deadline(sync_to_lcd, clock, now)
    })? {
        return Ok(outcome);
    }
    let (w, h) = (ctx.kernel.framebuffer.width, ctx.kernel.framebuffer.height);
    let Some(active) = SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        let image = &s.images[&surface];
        if (image.width, image.height) != (w, h) {
            let mut resized = s.prepare_image(surface, w, h, image.config)?;
            resized.window = image.window;
            resized.deleted = image.deleted;
            s.images.insert(surface, resized);
        }
        let active = s.active;
        with_ctx(|c| s.select(c, surface));
        Some(active)
    }) else {
        set_egl_error(pocket_gles::EGL_BAD_ALLOC);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    };
    let color_capture = color_capture::begin();
    let shared = publish_shared_window(ctx, |_| with_ctx(|c| c.snapshot_shared_frame()))?;
    if !shared {
        pocket_kernel::framebuffer::gapi_memory::discard(ctx.cpu)?;
        // Full replacement: never materialize a previous retained image only
        // to overwrite it with this new swap (disabled policy/backpressure).
        ctx.kernel.framebuffer.overwrite_rgb565(|pixels, native| {
            with_ctx(|c| {
                c.present_rgb565(pixels);
                c.scaled_display_rgba_into(native)
            })
        });
        ctx.kernel.framebuffer.observe_ips();
    }
    finish_window_present(ctx)?;
    if let Some(capture) = color_capture {
        color_capture::finish(capture, ctx.kernel);
    }
    // Ancillary buffers are not preserved by a window swap. In particular a
    // HUD may leave DepthMask(FALSE); that must not preserve previous-frame Z.
    // Do this only after the actual presentation, never on cooperative retry
    // or the pbuffer/pixmap synchronization path above.
    with_ctx(|c| c.discard_window_depth());
    log::trace!(
        "eglSwapBuffers() -> frame {}",
        ctx.kernel.framebuffer.frame_counter
    );
    SURFACES.with(|s| with_ctx(|c| s.borrow_mut().select(c, active)));
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

pub(crate) fn renderer_policy() -> (bool, u8) {
    with_ctx(|c| (c.gpu_requested(), c.render_resolution_policy()))
}
pub(crate) fn finish_window_present(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    // The conversion above replaces the framebuffer, including any video
    // composed by the message pump. Invalidate that presentation before
    // DirectShow checks its cached frame, even if no new video frame is due.
    crate::directshow::service(ctx)?;
    // A guest can open GAPI for its input side alone: COD2 calls
    // GXOpenDisplay/GXOpenInput/GXGetDefaultKeys to pick up the device
    // key mapping and then renders exclusively through EGL. That maps
    // the synthetic framebuffer, but nothing ever draws into it, so it
    // stays zero-filled. Leaving it stale lets the end-of-slice GAPI
    // readback copy those zeros back over the frame we just presented,
    // blanking the screen. Push the presented pixels into the guest
    // mapping so both views agree and the readback sees no change.
    if ctx.kernel.fb_mapped
        && !ctx
            .cpu
            .deferred_memory_pending(pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE)
    {
        ctx.cpu.write_mem(
            pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE,
            &ctx.kernel
                .framebuffer
                .cpu()
                .map_err(KernelError::Dispatch)?
                .pixels,
        )?;
    }
    ctx.kernel
        .display_sync
        .mark_pushed(ctx.kernel.framebuffer.frame_counter);
    ctx.kernel.framebuffer.directdraw.last_present = Some(std::time::Instant::now());
    ctx.kernel.framebuffer.presentation_stats.record_present();
    Ok(())
}
/// Synchronize rendering without presenting or advancing the display clock.
fn egl_wait(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !SURFACES.with(|s| s.borrow().bound) {
        return Ok(DispatchOutcome::ReturnedR0(EGL_TRUE));
    }
    let surface = SURFACES.with(|s| s.borrow().draw);
    let pixmap = SURFACES.with(|s| s.borrow().images.get(&surface).and_then(|i| i.pixmap));
    if pixmap.is_some_and(|bitmap| ctx.kernel.gdi.bitmap(bitmap).is_none()) {
        set_egl_error(pocket_gles::EGL_BAD_CURRENT_SURFACE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    flush_pixmap(ctx, surface)?;
    with_ctx(|c| c.sync_gpu());
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}
// Native GDI commands execute synchronously in the dispatcher. Waiting for
// that command stream must not force a GL framebuffer readback.
fn egl_wait_native(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(0)? != 0x305b {
        // EGL_CORE_NATIVE_ENGINE
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let bitmap = SURFACES.with(|s| {
        let s = s.borrow();
        s.images.get(&s.draw).and_then(|i| i.pixmap)
    });
    if let Some(bitmap) = bitmap {
        let Some(pixels) = crate::coredll::snapshot_bitmap_pixels(ctx, bitmap) else {
            set_egl_error(pocket_gles::EGL_BAD_CURRENT_SURFACE);
            return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
        };
        if !with_ctx(|c| c.write_rgb565(&pixels)) {
            set_egl_error(pocket_gles::EGL_BAD_ALLOC);
            return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn egl_surface_attrib(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let surface = ctx.arg_u32(1)?;
    if !SURFACES.with(|s| s.borrow().images.contains_key(&surface)) {
        set_egl_error(pocket_gles::EGL_BAD_SURFACE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    if ctx.arg_u32(2)? != 0x3083 {
        // EGL_MIPMAP_LEVEL
        set_egl_error(pocket_gles::EGL_BAD_ATTRIBUTE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    // None of our surfaces is texture-bound; EGL 1.1 defines this as no effect.
    let _level = ctx.arg_u32(3)?;
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn egl_swap_interval(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    if !SURFACES.with(|s| s.borrow().bound) {
        set_egl_error(pocket_gles::EGL_BAD_CONTEXT);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let _interval = ctx.arg_u32(1)? as i32;
    // The advertised minimum and maximum are both one. All values clamp to it.
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn egl_texture_surface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let surface = ctx.arg_u32(1)?;
    if !SURFACES.with(|s| s.borrow().images.contains_key(&surface)) {
        set_egl_error(pocket_gles::EGL_BAD_SURFACE);
    } else if ctx.arg_u32(2)? != 0x3084 {
        // EGL_BACK_BUFFER
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
    } else {
        set_egl_error(pocket_gles::EGL_BAD_MATCH);
    }
    Ok(DispatchOutcome::ReturnedR0(EGL_FALSE))
}

fn egl_bind_api(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(0)? != 0x30a0 {
        // EGL_OPENGL_ES_API
        set_egl_error(pocket_gles::EGL_BAD_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn egl_query_api(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0x30a0))
}

fn egl_copy_buffers(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !egl_config_display(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let surface = ctx.arg_u32(1)?;
    if !SURFACES.with(|s| {
        let s = s.borrow();
        s.bound && (s.draw == surface || s.read == surface)
    }) {
        set_egl_error(pocket_gles::EGL_BAD_SURFACE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    if SURFACES.with(|s| s.borrow().context_lost(surface)) {
        set_egl_error(EGL_CONTEXT_LOST_IMG);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    let bitmap = ctx.arg_u32(2)?;
    let dims = SURFACES.with(|s| s.borrow().images.get(&surface).map(|i| (i.width, i.height)));
    let Some((w, h)) = dims else {
        set_egl_error(pocket_gles::EGL_BAD_SURFACE);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    };
    let Some(bm) = ctx.kernel.gdi.bitmap_mut(bitmap) else {
        set_egl_error(pocket_gles::EGL_BAD_NATIVE_PIXMAP);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    };
    if (bm.width, bm.height) != (w, h) {
        set_egl_error(pocket_gles::EGL_BAD_MATCH);
        return Ok(DispatchOutcome::ReturnedR0(EGL_FALSE));
    }
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        with_ctx(|c| {
            let active = s.active;
            s.select(c, surface);
            c.present_rgb565(&mut bm.pixels);
            bm.host_dirty = true;
            s.select(c, active);
        })
    });
    crate::coredll::sync_bitmap_to_guest(ctx, bitmap)?;
    Ok(DispatchOutcome::ReturnedR0(EGL_TRUE))
}

fn has_system_time() -> bool {
    driver() == GlesDriver::GoForce5500
}

// Both WinCE SC15 drivers report 1 MHz but return GetTickCount (COREDLL
// ordinal 535) unchanged, zero-extended in R0:R1. Preserve the 32-bit wrap.
fn egl_system_time(_: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0R1(
        pocket_kernel::guest_clock::tick_ms(),
        0,
    ))
}

fn egl_system_time_frequency(_: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0R1(1_000_000, 0))
}

const TIMER_PROCS: [(&str, crate::Handler); 2] = [
    ("eglGetSystemTimeNV", egl_system_time),
    ("eglGetSystemTimeFrequencyNV", egl_system_time_frequency),
];

fn is_timer_proc(name: &str) -> bool {
    TIMER_PROCS.iter().any(|&(entry, _)| entry == name)
}

pub(crate) fn is_egl_only_proc(name: &str) -> bool {
    nv_combiner::is_entry_point(name)
        || is_timer_proc(name)
        || nv_extensions::lookup(name).is_some()
}

fn egl_no_surface(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    set_egl_error(pocket_gles::EGL_BAD_MATCH);
    Ok(DispatchOutcome::ReturnedR0(EGL_NO_SURFACE))
}

/// Resolve only known callable GLES thunks, without modifying ordinal tables.
fn egl_get_proc_address(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // All 102 X51v functions are direct exports. IMG adds tokens only.
    if driver() == GlesDriver::Intel2700G {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    use pocket_kernel::{EGL_MODULE_HANDLE, GLES_CL_MODULE_HANDLE, GLES_CM_MODULE_HANDLE};
    let mut modules = [
        GLES_CM_MODULE_HANDLE,
        GLES_CL_MODULE_HANDLE,
        EGL_MODULE_HANDLE,
    ];
    if common_lite(ctx) {
        modules.swap(0, 1);
    }
    egl_get_proc_address_for(ctx, &modules)
}

pub(crate) fn egl_get_proc_address_for(
    ctx: &mut CallCtx<'_>,
    modules: &[u32],
) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut bytes = Vec::new();
    for index in 0..256u32 {
        let Some(addr) = pointer.checked_add(index) else {
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        let byte = ctx.cpu.read_u8(addr)?;
        if byte == 0 {
            break;
        }
        bytes.push(byte);
    }
    let name = String::from_utf8_lossy(&bytes);
    if name.ends_with("NV")
        && ((nv_combiner::is_entry_point(&name) && !nv_combiner::enabled())
            || (is_timer_proc(&name) && !has_system_time()))
    {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if nv_extensions::lookup(&name).is_some_and(|(_, supported)| !supported(ctx)) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let address = modules
        .iter()
        .find_map(|module| {
            ctx.kernel
                .dynamic_exports
                .get(module)
                .and_then(|exports| exports.get(name.as_ref()))
                .copied()
        })
        .unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(address))
}

fn query_matrix_parts(values: &[f32]) -> ([i32; 16], [i32; 16], u32) {
    let mut mantissa = [0; 16];
    let mut exponent = [0; 16];
    let mut status = 0;
    for (index, &value) in values.iter().take(16).enumerate() {
        if !value.is_finite() {
            status |= 1 << index;
            continue;
        }
        if value == 0.0 {
            continue;
        }
        let value = f64::from(value);
        let power = value.abs().log2().floor() as i32 + 1;
        mantissa[index] = (value * 2f64.powi(-power) * 65536.0).round() as i32;
        exponent[index] = power;
    }
    (mantissa, exponent, status)
}

fn gl_query_matrix_x_oes(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let output = ctx.arg_u32(0)?;
    let powers = ctx.arg_u32(1)?;
    let values = with_ctx(|c| *c.current_matrix());
    let (mantissa, exponent, status) = query_matrix_parts(&values);
    for index in 0..16 {
        ctx.cpu
            .write_mem(output + index as u32 * 4, &mantissa[index].to_le_bytes())?;
        ctx.cpu
            .write_mem(powers + index as u32 * 4, &exponent[index].to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(status))
}

#[cfg(test)]
mod query_matrix_tests {
    use super::*;
    #[test]
    fn query_matrix_reconstructs_finite_values_and_marks_invalid_components() {
        let values = [
            1.0,
            -1.0,
            0.0,
            0.125,
            123456.0,
            f32::from_bits(1),
            f32::INFINITY,
            f32::NAN,
        ];
        let (mantissa, exponent, status) = query_matrix_parts(&values);
        assert_eq!(status, (1 << 6) | (1 << 7));
        for index in 0..6 {
            let reconstructed = f64::from(mantissa[index]) / 65536.0 * 2f64.powi(exponent[index]);
            assert!(
                (reconstructed - f64::from(values[index])).abs()
                    <= f64::from(values[index]).abs() / 32768.0
            );
        }
    }
}

// ---- registration ----------------------------------------------------------

/// Both client libraries we emulate. The Common profile is a strict
/// superset of Common-Lite, so a single handler table serves both and
/// each DLL simply exposes the subset its ordinal table names.
pub const GLES_DLLS: [&str; 2] = ["libgles_cm.dll", "libgles_cl.dll"];

/// Map an entry-point name to its handler. `None` means the name is in
/// the ordinal table but has no implementation, in which case the
/// dispatcher's unimplemented path takes over and logs it — which is
/// exactly the signal we want when a new game calls something new.
fn handler_for(name: &str) -> Option<crate::Handler> {
    Some(match name {
        "glGetBooleanv" => es11::get_boolean,
        "glGetFixedv" => es11::get_fixed,
        "glGetPointerv" => es11::get_pointer,
        "glGetBufferParameteriv" => es11::get_buffer,
        "glIsEnabled" => es11::is_enabled,
        "glIsTexture" => es11::is_texture,
        "glIsBuffer" => es11::is_buffer,
        "glColor4ub" => es11::color4ub,
        "glClipPlanef" => es11::clip_f,
        "glClipPlanex" => es11::clip_x,
        "glGetClipPlanef" => es11::get_clip_f,
        "glGetClipPlanex" => es11::get_clip_x,
        "glPointParameterf" => es11::point_f,
        "glPointParameterx" => es11::point_x,
        "glPointParameterfv" => es11::point_fv,
        "glPointParameterxv" => es11::point_xv,
        "glGetTexEnvfv" => es11::get_env_f,
        "glGetTexEnviv" => es11::get_env_i,
        "glGetTexEnvxv" => es11::get_env_x,
        "glGetTexParameterfv" => es11::get_tex_f,
        "glGetTexParameteriv" => es11::get_tex_i,
        "glGetTexParameterxv" => es11::get_tex_x,
        "glTexParameterfv" => es11::tex_fv,
        "glTexParameteriv" => es11::tex_iv,
        "glTexParameterxv" => es11::tex_xv,
        "glTexEnvi" => es11::env_i,
        "glTexEnviv" => es11::env_iv,
        // transform
        "glMatrixMode" => gl_matrix_mode,
        "glQueryMatrixxOES" => gl_query_matrix_x_oes,
        "glLoadIdentity" => gl_load_identity,
        "glPushMatrix" => gl_push_matrix,
        "glPopMatrix" => gl_pop_matrix,
        "glLoadMatrixf" => gl_load_matrixf,
        "glLoadMatrixx" => gl_load_matrixx,
        "glMultMatrixf" => gl_mult_matrixf,
        "glMultMatrixx" => gl_mult_matrixx,
        "glTranslatef" => gl_translatef,
        "glTranslatex" => gl_translatex,
        "glScalef" => gl_scalef,
        "glScalex" => gl_scalex,
        "glRotatef" => gl_rotatef,
        "glRotatex" => gl_rotatex,
        "glFrustumf" => gl_frustumf,
        "glFrustumx" => gl_frustumx,
        "glOrthof" => gl_orthof,
        "glOrthox" => gl_orthox,

        // enables and fragment state
        "glEnable" => gl_enable,
        "glDisable" => gl_disable,
        "glEnableClientState" => gl_enable_client_state,
        "glDisableClientState" => gl_disable_client_state,
        "glDepthFunc" => gl_depth_func,
        "glDepthMask" => gl_depth_mask,
        "glDepthRangef" => gl_depth_rangef,
        "glDepthRangex" => gl_depth_rangex,
        "glAlphaFunc" => gl_alpha_funcf,
        "glAlphaFuncx" => gl_alpha_funcx,
        "glBlendFunc" => gl_blend_func,
        "glCullFace" => gl_cull_face,
        "glFrontFace" => gl_front_face,
        "glShadeModel" => gl_shade_model,
        "glColorMask" => gl_color_mask,
        "glViewport" => gl_viewport,
        "glScissor" => gl_scissor,
        "glFogf" => gl_fogf,
        "glFogx" => gl_fogx,
        "glFogfv" => gl_fogfv,
        "glFogxv" => gl_fogxv,

        // clear and current values
        "glClear" => gl_clear,
        "glClearColor" => gl_clear_colorf,
        "glClearColorx" => gl_clear_colorx,
        "glClearDepthf" => gl_clear_depthf,
        "glClearDepthx" => gl_clear_depthx,
        "glColor4f" => gl_color4f,
        "glColor4x" => gl_color4x,
        "glNormal3f" => gl_normal3f,
        "glNormal3x" => gl_normal3x,
        "glMultiTexCoord4f" => gl_multi_tex_coord4f,
        "glMultiTexCoord4x" => gl_multi_tex_coord4x,
        "glActiveTexture" => gl_active_texture,
        "glClientActiveTexture" => gl_client_active_texture,

        // client arrays
        "glVertexPointer" => gl_vertex_pointer,
        "glColorPointer" => gl_color_pointer,
        "glTexCoordPointer" => gl_tex_coord_pointer,
        "glNormalPointer" => gl_normal_pointer,

        // textures
        "glGenTextures" => gl_gen_textures,
        "glDeleteTextures" => gl_delete_textures,
        "glBindTexture" => gl_bind_texture,
        "glTexImage2D" => gl_tex_image_2d,
        "glCopyTexImage2D" => gl_copy_tex_image_2d,
        "glPolygonOffset" => gl_polygon_offset,
        "glPolygonOffsetx" => gl_polygon_offsetx,
        "glTexSubImage2D" => gl_tex_sub_image_2d,
        "glTexParameterf" => gl_tex_parameterf,
        "glTexParameteri" => gl_tex_parameteri,
        "glTexParameterx" => gl_tex_parameterx,
        "glTexEnvf" => gl_tex_envf,
        "glTexEnvx" => gl_tex_envx,
        "glTexEnvfv" => gl_tex_envfv,
        "glTexEnvxv" => gl_tex_envxv,

        // drawing
        "glDrawArrays" => gl_draw_arrays,
        "glDrawElements" => gl_draw_elements,

        // queries
        "glGetError" => gl_get_error,
        "glGetIntegerv" => gl_get_integerv,
        "glGetFloatv" => gl_get_floatv,
        "glGetString" => gl_get_string,
        "glReadPixels" => gl_read_pixels,

        // buffer objects
        "glGenBuffers" => gl_gen_buffers,
        "glDeleteBuffers" => gl_delete_buffers,
        "glBindBuffer" => gl_bind_buffer,
        "glBufferData" => gl_buffer_data,
        "glBufferSubData" => gl_buffer_sub_data,

        // Matrix-palette skinning (OES_matrix_palette). The rasterizer
        // transforms by the modelview alone, so a skinned mesh renders
        // in its bind pose rather than not at all.
        "glCurrentPaletteMatrixOES" => gl_current_palette_matrix,
        "glLoadPaletteFromModelViewMatrixOES" => gl_load_palette_from_modelview,
        "glPointSizePointerOES" => gl_point_size_pointer,

        "glLightf" => gl_lightf,
        "glLightfv" => gl_lightfv,
        "glLightx" => gl_lightx,
        "glLightxv" => gl_lightxv,
        "glMaterialf" => gl_materialf,
        "glMaterialfv" => gl_materialfv,
        "glMaterialx" => gl_materialx,
        "glMaterialxv" => gl_materialxv,
        "glLightModelf" => gl_light_modelf,
        "glLightModelfv" => gl_light_modelfv,
        "glLightModelx" => gl_light_modelx,
        "glLightModelxv" => gl_light_modelxv,
        "glGetLightfv" => gl_get_lightfv,
        "glGetLightxv" => gl_get_lightxv,
        "glGetMaterialfv" => gl_get_materialfv,
        "glGetMaterialxv" => gl_get_materialxv,

        "glPointSize" => gl_point_size,
        "glPointSizex" => gl_point_sizex,
        "glLineWidth" => gl_line_width,
        "glLineWidthx" => gl_line_widthx,

        "glFinish" => gl_finish,
        "glFlush" => gl_flush,

        // Keep per-context operations separate from EGL attachment selection.
        "glStencilFunc" => es11::stencil_func,
        "glStencilMask" => es11::stencil_mask,
        "glStencilOp" => es11::stencil_op,
        "glClearStencil" => es11::clear_stencil,
        "glLogicOp" => gl_logic_op,
        "glSampleCoverage" => es11::sample_f,
        "glSampleCoveragex" => es11::sample_x,
        "glHint" => es11::hint,
        "glPixelStorei" => gl_pixel_store,

        // Compressed and copy-from-framebuffer texture paths.
        "glCompressedTexImage2D" => gl_compressed_tex_image_2d,
        "glCompressedTexSubImage2D" => gl_compressed_tex_sub_image_2d,
        "glCopyTexSubImage2D" => gl_copy_tex_sub_image_2d,

        // EGL
        "eglGetDisplay" => egl_get_display,
        "eglInitialize" => egl_initialize,
        "eglTerminate" => egl_terminate,
        "eglGetConfigs" => egl_get_configs,
        "eglChooseConfig" => egl_choose_config,
        "eglGetConfigAttrib" => egl_get_config_attrib,
        "eglCreateWindowSurface" => egl_create_window_surface,
        "eglCreateContext" => egl_create_context,
        "eglCreatePbufferSurface" => egl_create_pbuffer,
        "eglCreatePixmapSurface" => egl_create_pixmap,
        "eglDestroySurface" => egl_destroy_surface,
        "eglDestroyContext" => egl_destroy_context,
        "eglMakeCurrent" => egl_make_current,
        "eglSwapBuffers" => egl_swap_buffers,
        "eglGetError" => egl_get_error,
        "eglQueryString" => egl_query_string,
        "eglQuerySurface" => egl_query_surface,
        "eglGetCurrentDisplay" => egl_get_current_display,
        "eglGetCurrentContext" => egl_get_current_context,
        "eglGetCurrentSurface" => egl_get_current_surface,
        "eglWaitGL" | "eglWaitClient" => egl_wait,
        "eglWaitNative" => egl_wait_native,
        "eglCopyBuffers" => egl_copy_buffers,
        // The 3700 DLL exports a direct branch to the two-argument EGL function.
        "eglSwapInterval" | "eglSwapIntervalNV" => egl_swap_interval,
        "eglSurfaceAttrib" => egl_surface_attrib,
        "eglBindAPI" => egl_bind_api,
        "eglQueryAPI" => egl_query_api,
        "eglReleaseThread" => egl_release_thread,
        "eglQueryContext" => egl_query_context,
        "eglCreatePbufferFromClientBuffer" => egl_no_surface,
        "eglBindTexImage" | "eglReleaseTexImage" => egl_texture_surface,
        "eglGetProcAddress" => egl_get_proc_address,

        _ => return None,
    })
}

/// Test dimensions differ from the session's initial portrait panel.
#[cfg(test)]
fn reset_for_test(width: u32, height: u32) {
    reset_for_session();
    SURFACES.with(|s| {
        let mut s = s.borrow_mut();
        s.initialized = true;
        s.config_locked = true;
        // Most GL bridge tests start with an already-created, current EGL setup.
        s.adopt_test_context();
        s.context_alive = true;
        s.context_ever_bound = true;
        s.bound = true;
        s.draw = SURFACE_HANDLE;
        s.read = SURFACE_HANDLE;
        let image = s.images.get_mut(&SURFACE_HANDLE).unwrap();
        image.width = width;
        image.height = height;
        image.window = Some(0x1234);
        s.window_issued = true;
    });
    with_ctx(|c| *c = Context::new_rgb565(width, height));
    EGL_ERROR.with(|error| error.set(EGL_SUCCESS));
}

/// Entry points that are not in the ordinal tables but that games
/// import *by name*.
///
/// The tables in `pocket-gles/data` are generated by alphabetising the
/// Khronos entry-point lists, so the ordinal of every function depends
/// on every other function in the list. Adding names there would shift
/// the ordinals COD2 is verified against and break it. Vendor DLLs
/// export these anyway — the GL ES 1.1 buffer-object calls are core,
/// not extensions — and a game that imports by name (Xtrakt does, with
/// 73 named symbols) resolves them through the name path regardless of
/// what the ordinal table says.
const EXTRA_NAMED_EXPORTS: [&str; 43] = [
    "glGetBooleanv",
    "glGetFixedv",
    "glGetPointerv",
    "glGetBufferParameteriv",
    "glIsEnabled",
    "glIsTexture",
    "glIsBuffer",
    "glColor4ub",
    "glClipPlanef",
    "glClipPlanex",
    "glGetClipPlanef",
    "glGetClipPlanex",
    "glPointParameterf",
    "glPointParameterx",
    "glPointParameterfv",
    "glPointParameterxv",
    "glGetTexEnvfv",
    "glGetTexEnviv",
    "glGetTexEnvxv",
    "glGetTexParameterfv",
    "glGetTexParameteriv",
    "glGetTexParameterxv",
    "glTexParameterfv",
    "glTexParameteriv",
    "glTexParameterxv",
    "glTexEnvi",
    "glTexEnviv",
    // Integer texture parameters are also core in Common-Lite. Keep the
    // historical vendor ordinals intact and expose the missing name separately.
    "glTexParameteri",
    "glGetLightfv",
    "glGetLightxv",
    "glGetMaterialfv",
    "glGetMaterialxv",
    "glQueryMatrixxOES",
    "glGenBuffers",
    "glDeleteBuffers",
    "glBindBuffer",
    "glBufferData",
    "glBufferSubData",
    "glGetFloatv",
    "glCurrentPaletteMatrixOES",
    "glLoadPaletteFromModelViewMatrixOES",
    "glPointSizePointerOES",
    // Vendor extension, so it is in no Khronos list: the Gizmondo's
    // GoForce driver named the swap-interval call this way and Sticky
    // Balls imports it.
    "eglSwapIntervalNV",
];

const EGL_NAMED_EXPORTS: &[&str] = &[
    "eglGetDisplay",
    "eglInitialize",
    "eglTerminate",
    "eglGetConfigs",
    "eglChooseConfig",
    "eglGetConfigAttrib",
    "eglCreateWindowSurface",
    "eglCreateContext",
    "eglCreatePbufferSurface",
    "eglCreatePixmapSurface",
    "eglDestroySurface",
    "eglDestroyContext",
    "eglMakeCurrent",
    "eglSwapBuffers",
    "eglGetError",
    "eglQueryString",
    "eglQuerySurface",
    "eglGetCurrentDisplay",
    "eglGetCurrentContext",
    "eglGetCurrentSurface",
    "eglWaitGL",
    "eglWaitNative",
    "eglWaitClient",
    "eglCopyBuffers",
    "eglSwapInterval",
    "eglSwapIntervalNV",
    "eglSurfaceAttrib",
    "eglBindAPI",
    "eglReleaseThread",
    "eglCreatePbufferFromClientBuffer",
    "eglBindTexImage",
    "eglReleaseTexImage",
    "eglQueryContext",
    "eglQueryAPI",
    "eglGetProcAddress",
];

pub fn register(d: &mut WinCeDispatcher) {
    nv_combiner::register(d);
    nv_extensions::register(d);
    for (name, handler) in TIMER_PROCS {
        d.register_handler("libgles_cm.dll", name, handler);
    }
    // Standalone EGL exports by name. Its ordinal ABI is vendor-specific:
    // do not reuse the Common/Common-Lite GL ordinal tables.
    for name in EGL_NAMED_EXPORTS {
        if let Some(handler) = handler_for(name) {
            d.register_handler("libegl.dll", name, handler);
        }
    }
    for dll in GLES_DLLS {
        for name in gles_ord::names_for(dll) {
            let Some(handler) = handler_for(&name) else {
                continue;
            };
            d.register_handler(dll, &name, handler);
        }
        for name in EXTRA_NAMED_EXPORTS {
            let Some(handler) = handler_for(name) else {
                continue;
            };
            d.register_handler(dll, name, handler);
        }
        // Games import these libraries purely by ordinal, so the
        // ordinal spellings the loader produces need to reach the same
        // handler. This mirrors the `coredll.dll` aliasing in
        // `WinCeDispatcher::new`.
        for ordinal in 0..=4095u16 {
            let Some(name) = gles_ord::lookup(dll, ordinal) else {
                continue;
            };
            let Some(handler) = handler_for(&name) else {
                continue;
            };
            for alias in [format!("ord:{ordinal}"), format!("#{ordinal}")] {
                d.register_handler(dll, &alias, handler);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gx::tests::fresh_kernel;
    use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot};
    use pocket_kernel::{KernelState, Thunk};
    use pocket_pe::ImportBinding;

    /// Retained for existing test fixtures; production GL state is local
    /// to each host execution thread, not shared through this lock.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    pub(super) fn guard() -> std::sync::MutexGuard<'static, ()> {
        match TEST_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    #[test]
    #[ignore = "requires native OpenGL shared contexts"]
    fn native_shared_swap_defers_cpu_pixels_and_rejects_stale_authority() {
        let _g = guard();
        let ui = pocket_gles::gpu::Renderer::new(8, 8).unwrap();
        let source = ui.shared_context_source();
        source.request_window_depth(true);
        with_shared_context_source(Some(source), || {
            for policy in [1, 3, 4, 5] {
                for mapped in [false, true] {
                    let enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                    with_shared_frame_export(enabled.clone(), || {
                        let mut cpu = fresh_cpu();
                        let mut kernel = fresh_kernel();
                        let (w, h) = (kernel.framebuffer.width, kernel.framebuffer.height);
                        reset_for_test(w, h);
                        if mapped {
                            cpu.map_region(
                                pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE,
                                kernel.framebuffer.resident_cpu().unwrap().pixels.len() as u32,
                                Prot::READ | Prot::WRITE,
                            )
                            .unwrap();
                            kernel.fb_mapped = true;
                        }
                        set_internal_resolution(policy);
                        set_gpu_renderer(true);
                        call(
                            &mut cpu,
                            &mut kernel,
                            gl_clear_colorx,
                            &[65536, 0, 0, 65536],
                        );
                        call(
                            &mut cpu,
                            &mut kernel,
                            gl_clear,
                            &[pocket_gles::GL_COLOR_BUFFER_BIT],
                        );
                        assert_eq!(
                            call(
                                &mut cpu,
                                &mut kernel,
                                egl_swap_buffers,
                                &[DISPLAY_HANDLE, SURFACE_HANDLE]
                            ),
                            EGL_TRUE
                        );
                        assert_eq!(
                            kernel.framebuffer.cpu_resident(),
                            mapped,
                            "swap must defer CPU materialization unless GAPI is mapped"
                        );
                        assert_eq!(kernel.framebuffer.gpu_source().is_some(), !mapped);
                        let before_noop = kernel.framebuffer.authority_epoch();
                        for _ in 0..32 {
                            kernel.present_window_surfaces();
                        }
                        assert_eq!(kernel.framebuffer.authority_epoch(), before_noop);
                        assert_eq!(kernel.framebuffer.cpu_resident(), mapped);
                        assert_eq!(kernel.framebuffer.gpu_source().is_some(), !mapped);
                        assert_eq!(&kernel.framebuffer.cpu().unwrap().pixels[..2], &[0, 0xf8]);
                        let revision = kernel.framebuffer.frame_counter;
                        let size = kernel.framebuffer.presentation_size();
                        let epoch = kernel.framebuffer.authority_epoch();
                        let frame = take_shared_window_frame(&kernel.framebuffer);
                        assert_eq!(frame.is_some(), !mapped, "policy={policy} mapped={mapped}");
                        if mapped {
                            assert_eq!(
                                cpu.read_mem(
                                    pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE,
                                    kernel.framebuffer.resident_cpu().unwrap().pixels.len() as u32
                                )
                                .unwrap(),
                                kernel.framebuffer.resident_cpu().unwrap().pixels
                            );
                        }
                        if let Some(frame) = frame {
                            assert_eq!(frame.size(), size);
                            assert!(frame.has_depth());
                            let retained_source = kernel.framebuffer.gpu_source().cloned().unwrap();
                            let duplicate = frame.clone();
                            SHARED_WINDOW.with(|s| {
                                s.replace(Some((
                                    revision,
                                    epoch,
                                    frame,
                                    std::sync::Arc::downgrade(
                                        kernel.framebuffer.gpu_source().unwrap(),
                                    ),
                                )))
                            });
                            // A CPU compositor may intentionally preserve the guest counter.
                            // The independent authority epoch must still reject its old texture.
                            kernel
                                .framebuffer
                                .cpu_mut()
                                .unwrap()
                                .put_pixel(0, 0, 0xffff);
                            assert_eq!(kernel.framebuffer.frame_counter, revision);
                            assert!(take_shared_window_frame(&kernel.framebuffer).is_none());
                            // Replacing a framebuffer can restart its counters. Matching
                            // counters/epoch alone must never identify another provider.
                            let provider = deferred_frame::GlesCpuPixelSource::new(
                                duplicate.clone(),
                                pocket_gles::gpu::configured_shared_context_source().unwrap(),
                                (w, h),
                            )
                            .unwrap();
                            let mut replacement =
                                pocket_kernel::framebuffer::deferred::DeferredFramebuffer::new(
                                    pocket_kernel::Framebuffer::new(w, h),
                                )
                                .unwrap();
                            replacement
                                .publish_gpu(std::sync::Arc::new(provider))
                                .unwrap();
                            assert_eq!(replacement.revision(), revision);
                            assert_eq!(replacement.authority_epoch(), epoch);
                            kernel.framebuffer = replacement;
                            SHARED_WINDOW.with(|s| {
                                s.replace(Some((
                                    revision,
                                    epoch,
                                    duplicate,
                                    std::sync::Arc::downgrade(&retained_source),
                                )))
                            });
                            assert!(take_shared_window_frame(&kernel.framebuffer).is_none());
                        }
                        enabled.store(false, std::sync::atomic::Ordering::Relaxed);
                        assert!(!SHARED_EXPORT.with(|s| s
                            .borrow()
                            .as_ref()
                            .unwrap()
                            .load(std::sync::atomic::Ordering::Relaxed)));
                        deferred_frame::release_reader();
                        release_gpu();
                        reset_for_session();
                    });
                    assert!(SHARED_WINDOW.with(|s| s.borrow().is_none()));
                }
            }
        });
    }

    #[test]
    #[ignore = "requires native shared OpenGL"]
    fn native_deferred_swap_falls_back_on_pool_pressure_and_policy_changes() {
        let ui = pocket_gles::gpu::Renderer::new(8, 8).unwrap();
        let source = ui.shared_context_source();
        with_shared_context_source(Some(source), || {
            for policy in [1, 5] {
                for disable in [false, true] {
                    let enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                    with_shared_frame_export(enabled.clone(), || {
                        let mut cpu = fresh_cpu();
                        let mut kernel = fresh_kernel();
                        let (w, h) = (kernel.framebuffer.width, kernel.framebuffer.height);
                        reset_for_test(w, h);
                        set_internal_resolution(policy);
                        set_gpu_renderer(true);
                        let mut retained = Vec::new();
                        let mut first_source = None;
                        // Retain all five bounded pipeline slots before testing true exhaustion.
                        let swaps = if disable { 2 } else { 6 };
                        for index in 0..swaps {
                            let final_swap = index + 1 == swaps;
                            if final_swap && disable {
                                enabled.store(false, std::sync::atomic::Ordering::Relaxed);
                            }
                            // First retained image red; fallback image green.
                            let color = if final_swap {
                                [0, 65536, 0, 65536]
                            } else {
                                [65536, 0, 0, 65536]
                            };
                            call(&mut cpu, &mut kernel, gl_clear_colorx, &color);
                            call(
                                &mut cpu,
                                &mut kernel,
                                gl_clear,
                                &[pocket_gles::GL_COLOR_BUFFER_BIT],
                            );
                            let before = kernel.framebuffer.frame_counter;
                            let presented = kernel.framebuffer.presentation_stats.completed();
                            assert_eq!(
                                call(
                                    &mut cpu,
                                    &mut kernel,
                                    egl_swap_buffers,
                                    &[DISPLAY_HANDLE, SURFACE_HANDLE]
                                ),
                                EGL_TRUE
                            );
                            assert_eq!(kernel.framebuffer.frame_counter, before.wrapping_add(1));
                            assert_eq!(
                                kernel.framebuffer.presentation_stats.completed(),
                                presented + 1
                            );
                            if final_swap {
                                assert!(kernel.framebuffer.cpu_resident());
                                assert!(kernel.framebuffer.gpu_source().is_none());
                                assert_eq!(
                                    &kernel.framebuffer.cpu().unwrap().pixels[..2],
                                    &[0xe0, 7]
                                );
                                let scale = if policy == 5 { 4 } else { 1 };
                                assert_eq!(
                                    kernel.framebuffer.presentation_size(),
                                    (w * scale, h * scale)
                                );
                                assert!(take_shared_window_frame(&kernel.framebuffer).is_none());
                            } else {
                                assert!(!kernel.framebuffer.cpu_resident());
                                if first_source.is_none() {
                                    first_source = kernel.framebuffer.gpu_source().cloned();
                                }
                                retained
                                    .push(take_shared_window_frame(&kernel.framebuffer).unwrap());
                            }
                        }
                        // Fallback must not modify or accidentally relabel a retained image.
                        let pixels = first_source.unwrap().materialize().unwrap();
                        assert_eq!(&pixels.rgb565[..2], &[0, 0xf8]);
                        drop(retained);
                        deferred_frame::release_reader();
                        release_gpu();
                        reset_for_session();
                    });
                }
            }
        });
    }

    #[test]
    fn guest_attribute_reads_reuse_buffer_and_clear_failed_reads() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(0x1000, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let mut bytes = Vec::with_capacity(64);
        let allocation = bytes.as_ptr();
        let mut mem = CpuMem::new(&mut cpu);
        assert!(mem.read(0x1000, 8, &mut bytes));
        assert_eq!(bytes, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(mem.read(0x1004, 4, &mut bytes));
        assert_eq!(bytes, [5, 6, 7, 8]);
        assert_eq!(bytes.as_ptr(), allocation);
        assert!(!mem.read(0x3000, 4, &mut bytes));
        assert!(bytes.is_empty());
        assert!(mem.read(0x1000, 4, &mut bytes));
        assert_eq!(bytes, [1, 2, 3, 4]);
        assert_eq!(bytes.as_ptr(), allocation);
    }

    #[test]
    fn suspended_session_restores_parent_gles_instead_of_reinitializing() {
        let _lock = guard();
        reset_for_test(320, 240);
        with_ctx(|context| {
            context.clear_color = [0.8, 0.2, 0.1, 1.0];
            context.vertex_array.pointer = 0x50ab1234;
            context.vertex_array.enabled = true;
            context.target.color.fill(0x37);
            context.target.depth.fill(0.25);
            context.set_error(pocket_gles::GL_INVALID_ENUM);
        });
        set_egl_error(EGL_BAD_DISPLAY);
        let _graph_gate = crate::directshow::TEST_GRAPH_GATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = crate::suspend_session();
        reset_for_session();
        with_ctx(|context| {
            context.clear_color = [0.0, 1.0, 0.0, 1.0];
            context.vertex_array.pointer = 0x50000001;
            context.target.color.fill(0xff);
        });
        set_egl_error(EGL_SUCCESS);
        drop(saved);
        with_ctx(|context| {
            assert_eq!(context.clear_color, [0.8, 0.2, 0.1, 1.0]);
            assert_eq!(context.vertex_array.pointer, 0x50ab1234);
            assert!(context.vertex_array.enabled);
            assert!(context.target.color.iter().all(|value| *value == 0x37));
            assert!(context.target.depth.iter().all(|value| *value == 0.25));
            assert_eq!(context.take_error(), pocket_gles::GL_INVALID_ENUM);
        });
        assert_eq!(EGL_ERROR.with(|error| error.get()), EGL_BAD_DISPLAY);
    }

    #[test]
    fn render_session_new_dispatcher_discards_previous_gl_state() {
        let _lock = guard();
        reset_for_test(320, 240);
        with_ctx(|c| {
            c.gen_textures(3);
            c.gen_buffers(2);
            c.vertex_array.pointer = 0x50ab1234;
            c.vertex_array.enabled = true;
            c.clear_color = [0.8, 0.2, 0.1, 1.0];
            c.state.depth_test = true;
            c.target.color.fill(0xff);
            c.target.depth.fill(0.25);
            c.set_error(pocket_gles::GL_INVALID_ENUM);
        });
        set_egl_error(EGL_BAD_DISPLAY);
        // A fresh dispatcher is the actual production session boundary,
        // even if a caller runs the next game on the same host thread.
        let _dispatcher = WinCeDispatcher::new();
        let defaults = Context::new_rgb565(240, 320);
        with_ctx(|c| {
            assert!(c.textures.is_empty());
            assert!(c.buffers.is_empty());
            assert_eq!(c.vertex_array.pointer, 0);
            assert!(!c.vertex_array.enabled);
            assert_eq!(c.clear_color, defaults.clear_color);
            assert_eq!(c.state.depth_test, defaults.state.depth_test);
            assert_eq!((c.target.width, c.target.height), (240, 320));
            assert_eq!(c.target.color, defaults.target.color);
            assert_eq!(c.target.depth, defaults.target.depth);
            assert_eq!(c.take_error(), pocket_gles::GL_NO_ERROR);
            assert_eq!(c.gen_textures(1), vec![1]);
            assert_eq!(c.gen_buffers(1), vec![1]);
        });
        assert_eq!(EGL_ERROR.with(Cell::get), EGL_SUCCESS);
    }

    #[test]
    fn render_session_execution_threads_have_independent_gl_and_egl_state() {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let workers: Vec<_> = [13u32, 19]
            .into_iter()
            .map(|width| {
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    reset_for_test(width, 7);
                    with_ctx(|c| {
                        c.gen_textures(width as usize);
                        c.vertex_array.pointer = width * 0x1000;
                    });
                    let error = if width == 13 {
                        EGL_BAD_DISPLAY
                    } else {
                        EGL_SUCCESS
                    };
                    if error != EGL_SUCCESS {
                        set_egl_error(error);
                    }
                    barrier.wait();
                    with_ctx(|c| {
                        assert_eq!(c.target.width, width);
                        assert_eq!(c.textures.len(), width as usize);
                        assert_eq!(c.vertex_array.pointer, width * 0x1000);
                    });
                    assert_eq!(EGL_ERROR.with(Cell::get), error);
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
    }

    pub(super) fn thunk() -> Thunk {
        Thunk {
            thunk_va: 0x7000_0000,
            iat_va: 0x4000_0000,
            dll: "libgles_cl.dll".to_string(),
            binding: ImportBinding::Ordinal(0),
            friendly_name: None,
        }
    }

    /// Invoke `handler` with `args` in r0..r3 (plus a stack tail) and
    /// return its r0.
    pub(super) fn call(
        cpu: &mut StubCpu,
        kernel: &mut KernelState,
        handler: crate::Handler,
        args: &[u32],
    ) -> u32 {
        let t = thunk();
        for (i, v) in args.iter().enumerate().take(4) {
            let reg = [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3][i];
            cpu.write_reg(reg, *v).unwrap();
        }
        if args.len() > 4 {
            // Stack arguments start at [sp + stack_arg_offset].
            let sp = cpu.read_reg(ArmReg::Sp).unwrap();
            let base = sp + cpu.stack_arg_offset();
            for (i, v) in args[4..].iter().enumerate() {
                cpu.write_mem(base + i as u32 * 4, &v.to_le_bytes())
                    .unwrap();
            }
        }
        let mut c = CallCtx {
            cpu,
            thunk: &t,
            kernel,
        };
        let started = std::time::Instant::now();
        loop {
            match handler(&mut c).unwrap() {
                DispatchOutcome::ReturnedR0(v) => return v,
                DispatchOutcome::JumpTo(pc) => {
                    assert_eq!(pc, t.thunk_va);
                    assert!(started.elapsed() < std::time::Duration::from_secs(2));
                }
                other => panic!("unexpected outcome: {other:?}"),
            }
        }
    }

    /// A CPU with a stack and a scratch data page mapped.
    pub(super) const SCRATCH: u32 = 0x2000_0000;

    #[test]
    fn advertised_pvrtc_formats_accept_uploads_and_whole_level_replacement() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for format in [
            GL_COMPRESSED_RGB_PVRTC_4BPPV1_IMG,
            GL_COMPRESSED_RGB_PVRTC_2BPPV1_IMG,
            GL_COMPRESSED_RGBA_PVRTC_4BPPV1_IMG,
            GL_COMPRESSED_RGBA_PVRTC_2BPPV1_IMG,
        ] {
            let size = texture::compressed_image_size(format, 16, 8).unwrap() as u32;
            cpu.write_mem(SCRATCH, &vec![0; size as usize]).unwrap();
            call(
                &mut cpu,
                &mut kernel,
                gl_compressed_tex_image_2d,
                &[GL_TEXTURE_2D, 0, format, 16, 8, 0, size, SCRATCH],
            );
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
            call(
                &mut cpu,
                &mut kernel,
                gl_compressed_tex_sub_image_2d,
                &[GL_TEXTURE_2D, 0, 0, 0, 16, 8, format, size, SCRATCH],
            );
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
            call(
                &mut cpu,
                &mut kernel,
                gl_compressed_tex_sub_image_2d,
                &[GL_TEXTURE_2D, 0, 0, 0, 8, 8, format, size, SCRATCH],
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, gl_get_error, &[]),
                GL_INVALID_OPERATION
            );
            let mip_size = texture::compressed_image_size(format, 1, 1).unwrap() as u32;
            call(
                &mut cpu,
                &mut kernel,
                gl_compressed_tex_image_2d,
                &[GL_TEXTURE_2D, 1, format, 1, 1, 0, mip_size, SCRATCH],
            );
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        }
    }

    #[test]
    #[ignore = "requires native OpenGL; renderer identity and backend transitions"]
    fn native_renderer_query_preserves_guest_pointers_and_emulated_capabilities() {
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let software = call(
            &mut cpu,
            &mut kernel,
            gl_get_string,
            &[pocket_gles::GL_RENDERER],
        );
        set_gpu_renderer(true);
        assert!(with_ctx(|c| c.gpu_active()));
        let expected = with_ctx(|c| c.renderer_name().to_owned());
        assert!(!expected.is_empty());
        assert_ne!(expected, "PocketHLE Software Rasterizer");
        let gpu = call(
            &mut cpu,
            &mut kernel,
            gl_get_string,
            &[pocket_gles::GL_RENDERER],
        );
        assert_ne!(gpu, software);
        let mut bytes = expected.into_bytes();
        bytes.push(0);
        assert_eq!(cpu.read_mem(gpu, bytes.len() as u32).unwrap(), bytes);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                gl_get_string,
                &[pocket_gles::GL_RENDERER]
            ),
            gpu
        );
        for (query, text) in [
            (pocket_gles::GL_VENDOR, "PocketHLE"),
            (pocket_gles::GL_VERSION, "OpenGL ES-CL 1.1"),
        ] {
            let ptr = call(&mut cpu, &mut kernel, gl_get_string, &[query]);
            assert_eq!(
                cpu.read_mem(ptr, text.len() as u32 + 1).unwrap(),
                [text.as_bytes(), &[0]].concat()
            );
        }
        set_gpu_renderer(false);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                gl_get_string,
                &[pocket_gles::GL_RENDERER]
            ),
            software
        );
        assert_eq!(cpu.read_mem(gpu, bytes.len() as u32).unwrap(), bytes);
    }

    #[test]
    fn driver_limits_match_queries_and_reject_out_of_range_units_atomically() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (profile, textures, coords, formats) in [
            (GlesDriver::Generic, 4, 4, 21),
            (GlesDriver::Intel2700G, 2, 2, 14),
            (GlesDriver::Companion, 4, 4, 11),
            (GlesDriver::Gizmondo, 4, 4, 12),
            (GlesDriver::GoForce5500, 5, 8, 13),
        ] {
            set_driver(profile);
            for (pname, value) in [
                (GL_MAX_TEXTURE_UNITS, textures.min(4)),
                (GL_NUM_COMPRESSED_TEXTURE_FORMATS, formats),
            ] {
                call(&mut cpu, &mut kernel, gl_get_integerv, &[pname, SCRATCH]);
                assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), value);
            }
            for (handler, limit) in [
                (gl_active_texture as crate::Handler, textures),
                (gl_client_active_texture, coords),
            ] {
                call(&mut cpu, &mut kernel, handler, &[GL_TEXTURE0 + limit - 1]);
                assert_eq!(with_ctx(|c| c.take_error()), GL_NO_ERROR);
                call(&mut cpu, &mut kernel, handler, &[GL_TEXTURE0 + limit]);
                assert_eq!(
                    with_ctx(|c| c.take_error()),
                    if profile.has_measured_limits() {
                        GL_INVALID_OPERATION
                    } else {
                        GL_INVALID_ENUM
                    }
                );
                call(&mut cpu, &mut kernel, handler, &[GL_TEXTURE0 + 32]);
                assert_eq!(with_ctx(|c| c.take_error()), GL_INVALID_ENUM);
            }
            assert_eq!(
                with_ctx(|c| (c.active_texture, c.client_active_texture)),
                (textures - 1, coords - 1)
            );
        }
        reset_for_session();
    }

    #[test]
    fn sc15_timer_returns_zero_extended_guest_ticks_despite_advertised_frequency() {
        let _g = guard();
        reset_for_test(8, 8);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let t = thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        };
        set_driver(GlesDriver::GoForce5500);
        assert_eq!(
            egl_system_time_frequency(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0R1(1_000_000, 0)
        );
        // A nonzero resume offset distinguishes milliseconds from microseconds
        // even on the first timer call, without sleeping or changing host time.
        let epoch = std::time::Instant::now() - std::time::Duration::from_secs(2);
        pocket_kernel::guest_clock::GuestClockSnapshot::capture().run_at(epoch, || {
            let before = pocket_kernel::guest_clock::tick_ms();
            let DispatchOutcome::ReturnedR0R1(ticks, 0) = egl_system_time(&mut ctx).unwrap() else {
                panic!("expected zero-extended WinCE ticks");
            };
            let after = pocket_kernel::guest_clock::tick_ms();
            assert!(ticks.wrapping_sub(before) <= after.wrapping_sub(before));
        });
        reset_for_session();
    }

    #[test]
    fn nv_swap_interval_validates_display_initialization_and_context() {
        let _g = guard();
        reset_for_session();
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        let nv = handler_for("eglSwapIntervalNV").unwrap();
        for (display, error) in [
            (0, EGL_BAD_DISPLAY),
            (DISPLAY_HANDLE, pocket_gles::EGL_NOT_INITIALIZED),
        ] {
            assert_eq!(call(&mut cpu, &mut kernel, nv, &[display, 1]), EGL_FALSE);
            assert_eq!(call(&mut cpu, &mut kernel, egl_get_error, &[]), error);
        }
        call(
            &mut cpu,
            &mut kernel,
            egl_initialize,
            &[DISPLAY_HANDLE, 0, 0],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, nv, &[DISPLAY_HANDLE, 0]),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_CONTEXT
        );
        reset_for_session();
    }

    #[test]
    fn bgr_readback_preserves_padding_origin_alpha_and_guest_bounds() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(1, 2);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        with_ctx(|c| c.target.color.copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]));
        for profile in [
            GlesDriver::Gizmondo,
            GlesDriver::Companion,
            GlesDriver::Generic,
            GlesDriver::GoForce5500,
        ] {
            set_driver(profile);
            cpu.write_mem(SCRATCH, &[99; 8]).unwrap();
            let mut args = [0, 0, 1, 2, GL_BGR_EXT, GL_UNSIGNED_BYTE, SCRATCH];
            call(&mut cpu, &mut kernel, gl_read_pixels, &args);
            if matches!(profile, GlesDriver::Generic | GlesDriver::GoForce5500) {
                assert_eq!(
                    call(&mut cpu, &mut kernel, gl_get_error, &[]),
                    GL_INVALID_ENUM
                );
                assert_eq!(cpu.read_mem(SCRATCH, 8).unwrap(), [99; 8]);
                continue;
            }
            assert_eq!(
                cpu.read_mem(SCRATCH, 8).unwrap(),
                [7, 6, 5, 99, 3, 2, 1, 99]
            );
            args[4] = GL_BGRA_EXT;
            call(&mut cpu, &mut kernel, gl_read_pixels, &args);
            assert_eq!(
                cpu.read_mem(SCRATCH, 8).unwrap(),
                [7, 6, 5, 255, 3, 2, 1, 255]
            );
            with_ctx(|c| c.target.rgb565 = false);
            call(&mut cpu, &mut kernel, gl_read_pixels, &args);
            assert_eq!(cpu.read_mem(SCRATCH, 8).unwrap(), [7, 6, 5, 8, 3, 2, 1, 4]);
            with_ctx(|c| c.target.rgb565 = true);
            args[6] = u32::MAX - 5;
            call(&mut cpu, &mut kernel, gl_read_pixels, &args);
            assert_eq!(
                call(&mut cpu, &mut kernel, gl_get_error, &[]),
                GL_INVALID_VALUE
            );
        }
        reset_for_session();
    }

    #[test]
    fn goforce_dxt_aliases_accept_complete_blocks_and_subimages() {
        use pocket_gles::*;
        let _g = guard();
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        for profile in [
            GlesDriver::Gizmondo,
            GlesDriver::Companion,
            GlesDriver::GoForce5500,
        ] {
            reset_for_test(8, 8);
            set_driver(profile);
            for (fmt, size) in [
                (GL_COMPRESSED_RGB_S3TC_DXT1_EXT, 8),
                (GL_COMPRESSED_RGBA_S3TC_DXT1_EXT, 8),
                (GL_COMPRESSED_RGBA_S3TC_DXT3_EXT, 16),
                (GL_COMPRESSED_RGBA_S3TC_DXT5_EXT, 16),
            ] {
                if size == 16 && profile != GlesDriver::GoForce5500 {
                    continue;
                }
                cpu.write_mem(SCRATCH, &[0; 32]).unwrap();
                call(
                    &mut cpu,
                    &mut kernel,
                    gl_compressed_tex_image_2d,
                    &[GL_TEXTURE_2D, 0, fmt, 8, 4, 0, size * 2, SCRATCH],
                );
                assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
                let mut block = [255; 16];
                let end = size as usize - 8;
                block[end..end + 8].copy_from_slice(&[0, 248, 0, 0, 0, 0, 0, 0]);
                cpu.write_mem(SCRATCH, &block).unwrap();
                call(
                    &mut cpu,
                    &mut kernel,
                    gl_compressed_tex_sub_image_2d,
                    &[GL_TEXTURE_2D, 0, 4, 0, 4, 4, fmt, size, SCRATCH],
                );
                assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
                with_ctx(|c| {
                    let tex = &c.textures[&0];
                    assert_eq!(&tex.rgba[..3], &[0, 0, 0]);
                    assert_eq!(&tex.rgba[16..20], &[255, 0, 0, 255]);
                });
            }
        }
        reset_for_session();
    }

    #[test]
    fn nvidia_strings_formats_and_vbo_procedures_follow_the_selected_driver() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        for profile in [
            GlesDriver::GoForce5500,
            GlesDriver::Gizmondo,
            GlesDriver::Companion,
            GlesDriver::Generic,
        ] {
            set_driver(profile);
            let sc15 = profile == GlesDriver::GoForce5500;
            let generic = profile == GlesDriver::Generic;
            let ptr = call(&mut cpu, &mut kernel, gl_get_string, &[GL_EXTENSIONS]);
            let text = kernel
                .gles_strings
                .iter()
                .find(|(_, va)| **va == ptr)
                .unwrap()
                .0;
            let names: std::collections::HashSet<_> = text.split_whitespace().collect();
            assert_eq!(names.len(), text.split_whitespace().count());
            assert_eq!(names.contains("GL_NV_combiner_program"), !generic);
            for name in [
                "GL_OES_draw_texture",
                "GL_NV_attrib_stack",
                "GL_NV_residence",
            ] {
                assert_eq!(names.contains(name), sc15);
            }
            assert_eq!(names.contains("GL_EXT_bgra"), !generic && !sc15);
            assert_eq!(
                names.contains("GL_NV_texture_compression_dxt1"),
                !generic && !sc15
            );
            assert_eq!(names.contains("GL_EXT_texture_compression_s3tc"), sc15);
            assert_eq!(names.contains("GL_OES_vertex_buffer_object"), sc15);
            assert_eq!(names.contains("GL_IMG_texture_compression_pvrtc"), generic);
            assert_eq!(names.contains("GL_AMD_compressed_ATC_texture"), generic);
            assert_eq!(names.contains("GL_ANGLE_texture_compression_dxt5"), generic);
            assert_eq!(
                compressed_formats().any(|f| f == GL_COMPRESSED_RGBA_S3TC_DXT5_EXT),
                sc15 || generic
            );
            let version = call(
                &mut cpu,
                &mut kernel,
                egl_query_string,
                &[DISPLAY_HANDLE, EGL_VERSION],
            );
            let (minor, expected) = if sc15 {
                (2, "1.2")
            } else if generic {
                (1, "1.1 PocketHLE")
            } else {
                (1, "1.1")
            };
            assert_eq!(kernel.gles_strings.get(expected), Some(&version));
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    egl_initialize,
                    &[DISPLAY_HANDLE, 0, SCRATCH]
                ),
                EGL_TRUE
            );
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), minor);
            let egl = call(
                &mut cpu,
                &mut kernel,
                egl_query_string,
                &[DISPLAY_HANDLE, EGL_EXTENSIONS],
            );
            let egl_names = kernel
                .gles_strings
                .iter()
                .find(|(_, va)| **va == egl)
                .unwrap()
                .0;
            assert_eq!(
                egl_names
                    .split_whitespace()
                    .any(|name| name == "EGL_NV_system_time"),
                sc15
            );
            assert_eq!(
                egl_names
                    .split_whitespace()
                    .any(|name| name == "EGL_NV_nullwindow"),
                matches!(profile, GlesDriver::Companion | GlesDriver::GoForce5500)
            );
            let vendor = call(
                &mut cpu,
                &mut kernel,
                egl_query_string,
                &[DISPLAY_HANDLE, EGL_VENDOR],
            );
            assert_eq!(
                kernel
                    .gles_strings
                    .get(if generic { "PocketHLE" } else { "NVIDIA" }),
                Some(&vendor)
            );
            let apis = call(
                &mut cpu,
                &mut kernel,
                egl_query_string,
                &[DISPLAY_HANDLE, EGL_CLIENT_APIS],
            );
            if sc15 {
                assert_eq!(kernel.gles_strings.get("OpenGL_ES"), Some(&apis));
            } else {
                assert_eq!(apis, 0);
                assert_eq!(
                    call(&mut cpu, &mut kernel, egl_get_error, &[]),
                    EGL_BAD_PARAMETER
                );
            }
            for (name, _) in TIMER_PROCS {
                kernel
                    .dynamic_exports
                    .entry(pocket_kernel::GLES_CM_MODULE_HANDLE)
                    .or_default()
                    .insert(name.into(), 0x70001000);
                cpu.write_mem(SCRATCH, format!("{name}\0").as_bytes())
                    .unwrap();
                assert_eq!(
                    call(&mut cpu, &mut kernel, egl_get_proc_address, &[SCRATCH]),
                    if sc15 { 0x70001000 } else { 0 }
                );
            }
        }
        reset_for_session();
    }

    #[test]
    fn compressed_format_queries_and_extension_names_match_decoders() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let ptr = call(&mut cpu, &mut kernel, gl_get_string, &[GL_EXTENSIONS]);
        assert_ne!(ptr, 0);
        let text = kernel
            .gles_strings
            .keys()
            .find(|s| s.contains("GL_EXT_texture_compression_dxt1"))
            .unwrap();
        let names: std::collections::HashSet<_> = text.split_whitespace().collect();
        assert!(names.contains("GL_IMG_texture_compression_pvrtc"));
        assert!(names.contains("GL_ANGLE_texture_compression_dxt3"));
        assert!(names.contains("GL_ANGLE_texture_compression_dxt5"));
        assert!(!names.contains("GL_EXT_texture_compression_s3tc"));
        call(
            &mut cpu,
            &mut kernel,
            gl_get_integerv,
            &[GL_COMPRESSED_TEXTURE_FORMATS, SCRATCH],
        );
        let mut unique = std::collections::HashSet::new();
        for (i, fmt) in compressed_formats().enumerate() {
            assert_eq!(cpu.read_u32_le(SCRATCH + i as u32 * 4).unwrap(), fmt);
            assert!(unique.insert(fmt));
            let size = pocket_gles::texture::compressed_image_size(fmt, 4, 4).unwrap();
            let data = vec![0; size];
            assert!(
                pocket_gles::texture::decode_compressed_to_rgba(&data, 4, 4, fmt).is_some(),
                "format={fmt:x}"
            );
        }
        assert!(unique.contains(&GL_COMPRESSED_RGBA_S3TC_DXT5_EXT));
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
    }

    #[test]
    fn compressed_subimage_bridge_validates_before_reading_guest_bytes() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let fmt = GL_COMPRESSED_RGBA_S3TC_DXT5_EXT;
        cpu.write_mem(SCRATCH, &[0; 16]).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            gl_compressed_tex_image_2d,
            &[GL_TEXTURE_2D, 0, fmt, 4, 4, 0, 16, SCRATCH],
        );
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        let revision = with_ctx(|c| c.textures[&0].revision);
        let good = [GL_TEXTURE_2D, 0, 0, 0, 4, 4, fmt, 16, 0xdeadbeef];
        for (field, value, error) in [
            (0, 0xdead, GL_INVALID_ENUM),
            (1, u32::MAX, GL_INVALID_VALUE),
            (2, 1, GL_INVALID_VALUE),
            (6, GL_COMPRESSED_RGBA_S3TC_DXT3_EXT, GL_INVALID_OPERATION),
            (7, 15, GL_INVALID_VALUE),
        ] {
            let mut args = good;
            args[field] = value;
            call(&mut cpu, &mut kernel, gl_compressed_tex_sub_image_2d, &args);
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), error);
            assert_eq!(with_ctx(|c| c.textures[&0].revision), revision);
        }
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_sub_image_2d,
            &[
                GL_TEXTURE_2D,
                0,
                0,
                0,
                4,
                4,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                0xdeadbeef,
            ],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_OPERATION
        );
        assert_eq!(with_ctx(|c| c.textures[&0].revision), revision);
    }

    #[test]
    fn buffer_validation_precedes_guest_reads_and_preserves_store() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        call(&mut cpu, &mut kernel, gl_bind_buffer, &[GL_ARRAY_BUFFER, 7]);
        call(
            &mut cpu,
            &mut kernel,
            gl_buffer_data,
            &[GL_ARRAY_BUFFER, 8, 0, GL_STATIC_DRAW],
        );
        for (handler, args, error) in [
            (
                gl_buffer_data as crate::Handler,
                [GL_ARRAY_BUFFER, 8, 0xdeadbeef, 0x88e0],
                GL_INVALID_ENUM,
            ),
            (
                gl_buffer_data,
                [0xdead, 8, 0xdeadbeef, GL_STATIC_DRAW],
                GL_INVALID_ENUM,
            ),
            (
                gl_buffer_sub_data,
                [GL_ARRAY_BUFFER, 0, u32::MAX, 0xdeadbeef],
                GL_INVALID_VALUE,
            ),
            (
                gl_buffer_sub_data,
                [GL_ARRAY_BUFFER, u32::MAX, 1, 0xdeadbeef],
                GL_INVALID_VALUE,
            ),
            (
                gl_buffer_sub_data,
                [GL_ARRAY_BUFFER, 7, 2, 0xdeadbeef],
                GL_INVALID_VALUE,
            ),
            (
                gl_buffer_sub_data,
                [0xdead, 0, 1, 0xdeadbeef],
                GL_INVALID_ENUM,
            ),
        ] {
            call(&mut cpu, &mut kernel, handler, &args);
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), error);
            assert_eq!(with_ctx(|c| c.buffers[&7].as_bytes().len()), 8);
        }
        for handler in [gl_gen_buffers as crate::Handler, gl_delete_buffers] {
            call(&mut cpu, &mut kernel, handler, &[u32::MAX, 0xdeadbeef]);
            assert_eq!(
                call(&mut cpu, &mut kernel, gl_get_error, &[]),
                GL_INVALID_VALUE
            );
        }
        call(&mut cpu, &mut kernel, gl_bind_buffer, &[GL_ARRAY_BUFFER, 0]);
        call(
            &mut cpu,
            &mut kernel,
            gl_buffer_data,
            &[GL_ARRAY_BUFFER, 8, 0xdeadbeef, GL_STATIC_DRAW],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_OPERATION
        );
    }

    #[test]
    fn legacy_atc_upload_uses_the_encoded_length_of_a_padded_buffer() {
        use pocket_gles::*;
        let _guard = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.write_mem(SCRATCH, &[0; 16]).unwrap();
        let mut args = [
            GL_TEXTURE_2D,
            0,
            GL_ATC_RGBA_EXPLICIT_ALPHA_AMD,
            4,
            4,
            0,
            32,
            SCRATCH,
        ];
        call(&mut cpu, &mut kernel, gl_compressed_tex_image_2d, &args);
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        assert_eq!(with_ctx(|c| c.textures[&0].compressed[&0].bytes.len()), 16);
        args[6] = 33;
        call(&mut cpu, &mut kernel, gl_compressed_tex_image_2d, &args);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_VALUE
        );
    }

    #[test]
    fn compressed_upload_bridge_checks_size_and_border_before_guest_reads() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.write_mem(SCRATCH, &[0; 8]).unwrap();
        let good = [
            GL_TEXTURE_2D,
            0,
            GL_COMPRESSED_RGB_S3TC_DXT1_EXT,
            4,
            4,
            0,
            8,
            SCRATCH,
        ];
        call(&mut cpu, &mut kernel, gl_compressed_tex_image_2d, &good);
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        let revision = with_ctx(|c| c.textures[&0].revision);
        for (field, value, error) in [
            (6, 7, GL_INVALID_VALUE),
            (6, 9, GL_INVALID_VALUE),
            (5, 1, GL_INVALID_OPERATION),
            (7, 0xdeadbeef, GL_INVALID_OPERATION),
            (1, (-1i32) as u32, GL_INVALID_VALUE),
        ] {
            let mut args = good;
            args[field] = value;
            call(&mut cpu, &mut kernel, gl_compressed_tex_image_2d, &args);
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), error);
            assert_eq!(with_ctx(|c| c.textures[&0].revision), revision);
        }
        // NULL storage still requires the exact imageSize.
        let mut args = good;
        args[7] = 0;
        args[6] = 0;
        call(&mut cpu, &mut kernel, gl_compressed_tex_image_2d, &args);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_VALUE
        );
        args[6] = 8;
        call(&mut cpu, &mut kernel, gl_compressed_tex_image_2d, &args);
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        let mut args = good;
        args[2] = GL_PALETTE4_RGBA8_OES;
        args[5] = 1;
        args[6] = 72;
        args[7] = 0xdeadbeef;
        call(&mut cpu, &mut kernel, gl_compressed_tex_image_2d, &args);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_OPERATION
        );
    }

    #[test]
    fn lod_scalar_vector_and_fixed_apis_keep_fractional_signed_values() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (handler, value, expected) in [
            (
                gl_tex_parameterf as crate::Handler,
                (-1.25f32).to_bits(),
                -1.25,
            ),
            (
                gl_tex_parameterx as crate::Handler,
                (-81920i32) as u32,
                -1.25,
            ),
            (gl_tex_parameteri as crate::Handler, (-2i32) as u32, -2.),
        ] {
            call(
                &mut cpu,
                &mut kernel,
                handler,
                &[GL_TEXTURE_2D, GL_TEXTURE_MIN_LOD_SGIS, value],
            );
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
            assert_eq!(
                with_ctx(|c| c
                    .get_tex_parameter(GL_TEXTURE_2D, GL_TEXTURE_MIN_LOD_SGIS)
                    .unwrap()
                    .numbers()),
                [expected as f64]
            );
        }
        for (handler, word, expected) in [
            (es11::tex_fv as crate::Handler, 1.25f32.to_bits(), 1.25),
            (es11::tex_xv as crate::Handler, 81920, 1.25),
            (es11::tex_iv as crate::Handler, 2, 2.),
        ] {
            cpu.write_mem(SCRATCH, &word.to_le_bytes()).unwrap();
            call(
                &mut cpu,
                &mut kernel,
                handler,
                &[GL_TEXTURE_2D, GL_TEXTURE_MAX_LOD_SGIS, SCRATCH],
            );
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
            assert_eq!(
                with_ctx(|c| c
                    .get_tex_parameter(GL_TEXTURE_2D, GL_TEXTURE_MAX_LOD_SGIS)
                    .unwrap()
                    .numbers()),
                [expected as f64]
            );
        }
    }

    #[test]
    fn nvidia_component_counts_are_profile_only_and_keep_source_alpha() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let rgba = [
            10, 20, 30, 0, 40, 50, 60, 127, 70, 80, 90, 255, 100, 110, 120, 64,
        ];
        cpu.write_mem(SCRATCH, &rgba).unwrap();
        for profile in [false, true, false] {
            set_driver(if profile {
                GlesDriver::Gizmondo
            } else {
                GlesDriver::Generic
            });
            for count in 1..=4 {
                let args = [
                    GL_TEXTURE_2D,
                    0,
                    count,
                    2,
                    2,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    SCRATCH,
                ];
                let revision = with_ctx(|c| c.textures.get(&0).map(|t| t.revision));
                call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
                assert_eq!(
                    call(&mut cpu, &mut kernel, gl_get_error, &[]),
                    if profile {
                        GL_NO_ERROR
                    } else {
                        GL_INVALID_VALUE
                    }
                );
                if profile {
                    assert_eq!(with_ctx(|c| c.textures[&0].rgba.clone()), rgba);
                    assert_eq!(with_ctx(|c| c.textures[&0].formats[&0]), GL_RGBA);
                } else {
                    assert_eq!(
                        with_ctx(|c| c.textures.get(&0).map(|t| t.revision)),
                        revision
                    );
                }
            }
        }
        set_driver(GlesDriver::Gizmondo);
        // Retain rejection and atomicity for the native driver's invalid values,
        // and for invalid dimensions/source types or inaccessible source bytes.
        for (index, value, error) in [
            (2, 0, GL_INVALID_VALUE),
            (2, 0xdead, GL_INVALID_VALUE),
            (3, 3, GL_INVALID_VALUE),
            (5, 1, GL_INVALID_VALUE),
            (7, GL_UNSIGNED_SHORT_5_6_5, GL_INVALID_OPERATION),
            (8, 0xdeadbeef, GL_INVALID_OPERATION),
        ] {
            let revision = with_ctx(|c| c.textures[&0].revision);
            let mut args = [
                GL_TEXTURE_2D,
                0,
                3,
                2,
                2,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                SCRATCH,
            ];
            args[index] = value;
            call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), error);
            assert_eq!(with_ctx(|c| c.textures[&0].revision), revision);
            assert_eq!(with_ctx(|c| c.textures[&0].rgba.clone()), rgba);
        }
    }

    #[cfg(feature = "experimental-gpu-timing")]
    #[test]
    fn dxt1_timing_counts_only_transferred_blocks() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for format in [
            GL_COMPRESSED_RGB_S3TC_DXT1_EXT,
            GL_COMPRESSED_RGBA_S3TC_DXT1_EXT,
        ] {
            let (_, work) = timing::with_profile(Some(timing::Profile::GOFORCE4500), || {
                for (pixels, size, error) in [(0, 7, GL_INVALID_VALUE), (SCRATCH, 8, GL_NO_ERROR)] {
                    let image = [GL_TEXTURE_2D, 0, format, 8, 8, 0, 32, pixels];
                    call(&mut cpu, &mut kernel, gl_compressed_tex_image_2d, &image);
                    assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
                    let sub = [GL_TEXTURE_2D, 0, 4, 4, 4, 4, format, size, SCRATCH];
                    call(&mut cpu, &mut kernel, gl_compressed_tex_sub_image_2d, &sub);
                    assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), error);
                    assert_eq!(timing::deadline().is_some(), pixels != 0);
                }
            });
            let cost = |bytes| std::time::Duration::from_secs_f64(bytes / (41_802. * 1024.));
            assert_eq!(work.busy, cost(32.) + cost(8.));
        }
    }

    #[cfg(feature = "experimental-gpu-timing")]
    #[test]
    fn upload_timing_excludes_null_storage_invalid_calls_and_row_padding() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let mut image = [
            GL_TEXTURE_2D,
            0,
            GL_RGB,
            1,
            2,
            0,
            GL_RGB,
            GL_UNSIGNED_BYTE,
            0,
        ];
        let (_, work) = timing::with_profile(Some(timing::Profile::GOFORCE4500), || {
            call(&mut cpu, &mut kernel, gl_tex_image_2d, &image);
            image[8] = SCRATCH;
            image[5] = 1;
            call(&mut cpu, &mut kernel, gl_tex_image_2d, &image);
            assert_eq!(
                call(&mut cpu, &mut kernel, gl_get_error, &[]),
                GL_INVALID_VALUE
            );
            assert!(timing::deadline().is_none());
            image[5] = 0;
            call(&mut cpu, &mut kernel, gl_tex_image_2d, &image);
            let patch = [
                GL_TEXTURE_2D,
                0,
                0,
                0,
                1,
                2,
                GL_RGB,
                GL_UNSIGNED_BYTE,
                SCRATCH,
            ];
            call(&mut cpu, &mut kernel, gl_tex_sub_image_2d, &patch);
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        });
        assert_eq!(
            work.busy,
            2 * std::time::Duration::from_secs_f64(6. / (4888. * 1024.))
        );
    }

    #[test]
    fn gizmondo_bgra_uploads_preserve_alpha_and_unpack_alignment() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        // Distinct channels and alpha, including fully transparent menu texels.
        let bgra = [
            30, 20, 10, 0, 60, 50, 40, 128, 90, 80, 70, 255, 120, 110, 100, 64,
        ];
        cpu.write_mem(SCRATCH, &bgra).unwrap();
        let args = [
            GL_TEXTURE_2D,
            0,
            GL_RGBA,
            2,
            2,
            0,
            0x80E1,
            GL_UNSIGNED_BYTE,
            SCRATCH,
        ];
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_ENUM
        );
        set_driver(GlesDriver::Gizmondo);
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        assert_eq!(
            with_ctx(|c| c.textures[&0].rgba.clone()),
            [10, 20, 30, 0, 40, 50, 60, 128, 70, 80, 90, 255, 100, 110, 120, 64]
        );
        assert_eq!(with_ctx(|c| c.textures[&0].formats[&0]), GL_RGBA);
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_sub_image_2d,
            &[
                GL_TEXTURE_2D,
                0,
                1,
                1,
                1,
                1,
                0x80E1,
                GL_UNSIGNED_BYTE,
                SCRATCH,
            ],
        );
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        assert_eq!(
            with_ctx(|c| c.textures[&0].rgba[12..].to_vec()),
            [10, 20, 30, 0]
        );
        // Three-byte BGR rows use the same guest UNPACK_ALIGNMENT as RGB.
        cpu.write_mem(SCRATCH, &[3, 2, 1, 6, 5, 4, 99, 99, 9, 8, 7, 12, 11, 10])
            .unwrap();
        let bgr_args = [
            GL_TEXTURE_2D,
            0,
            GL_RGB,
            2,
            2,
            0,
            0x80E0,
            GL_UNSIGNED_BYTE,
            SCRATCH,
        ];
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &bgr_args);
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        assert_eq!(
            with_ctx(|c| c.textures[&0].rgba.clone()),
            [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );
        assert_eq!(with_ctx(|c| c.textures[&0].formats[&0]), GL_RGB);
        set_driver(GlesDriver::Generic);
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_ENUM
        );
    }

    #[test]
    fn gizmondo_driver_accepts_carmageddon_source_format_without_losing_alpha() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let pixels = [255, 255, 255, 0].repeat(4);
        cpu.write_mem(SCRATCH, &pixels).unwrap();
        let args = [
            GL_TEXTURE_2D,
            0,
            GL_RGB,
            2,
            2,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            SCRATCH,
        ];
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_OPERATION
        );
        set_driver(GlesDriver::Gizmondo);
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        assert_eq!(with_ctx(|c| c.textures[&0].rgba.clone()), pixels);
        assert_eq!(with_ctx(|c| c.textures[&0].formats[&0]), GL_RGBA);
        // No blanket relaxation of dimensions or packed formats.
        let mut bad = args;
        bad[3] = 3;
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &bad);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_VALUE
        );
        let mut bad = args;
        bad[7] = GL_UNSIGNED_SHORT_5_6_5;
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &bad);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_OPERATION
        );
        reset_for_session();
        assert!(!with_ctx(|c| c.driver.is_gizmondo()));
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_OPERATION
        );
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn window_swap_exports_all_internal_resolution_scales_to_host_framebuffer() {
        let _g = guard();
        for (policy, scale) in [(3, 2), (4, 3), (5, 4)] {
            reset_for_test(240, 320);
            let mut cpu = fresh_cpu();
            let mut kernel = fresh_kernel();
            set_internal_resolution(policy);
            set_gpu_renderer(true);
            with_ctx(|c| {
                c.clear_color = [1., 0., 0., 1.];
                c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
            });
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    egl_swap_buffers,
                    &[DISPLAY_HANDLE, SURFACE_HANDLE]
                ),
                EGL_TRUE
            );
            assert_eq!(
                kernel.framebuffer.presentation_size(),
                (240 * scale, 320 * scale)
            );
            assert_eq!(
                (kernel.framebuffer.width, kernel.framebuffer.height),
                (240, 320)
            );
            let mut image = Vec::new();
            kernel
                .framebuffer
                .cpu()
                .unwrap()
                .snapshot_presentation_rgba8888_into(&mut image);
            assert_eq!(image.len(), (240 * 320 * scale * scale * 4) as usize);
            assert_eq!(&image[..4], &[255, 0, 0, 255]);
        }
    }

    #[test]
    fn only_a_completed_window_swap_discards_ancillary_depth() {
        let _g = guard();
        reset_for_test(240, 320);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        with_ctx(|c| {
            c.target.depth.fill(0.125);
            c.state.depth_write = false;
            c.state.scissor = Some((0, 0, 1, 1));
            c.clear_depth = 0.25;
        });
        call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, SURFACE_HANDLE],
        );
        with_ctx(|c| {
            assert!(c.target.depth.iter().all(|d| *d == 1.));
            assert!(!c.state.depth_write);
            assert_eq!(c.state.scissor, Some((0, 0, 1, 1)));
            assert_eq!(c.clear_depth, 0.25);
            c.target.depth.fill(0.125);
        });
        // A cooperative retry has not presented anything yet.
        kernel.framebuffer.directdraw.last_present =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        cpu.write_reg(ArmReg::R0, DISPLAY_HANDLE).unwrap();
        cpu.write_reg(ArmReg::R1, SURFACE_HANDLE).unwrap();
        let t = thunk();
        {
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &t,
            };
            assert_eq!(
                egl_swap_buffers(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(t.thunk_va)
            );
        }
        assert!(with_ctx(|c| c.target.depth.iter().all(|d| *d == 0.125)));
        let attrs = [
            pocket_gles::EGL_WIDTH,
            2,
            pocket_gles::EGL_HEIGHT,
            2,
            EGL_NONE,
        ];
        cpu.write_mem(
            SCRATCH,
            &attrs
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let off = call(
            &mut cpu,
            &mut kernel,
            egl_create_pbuffer,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, SCRATCH],
        );
        assert_ne!(off, 0);
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[DISPLAY_HANDLE, off, off, CONTEXT_HANDLE],
        );
        with_ctx(|c| c.target.depth.fill(0.375));
        call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, off],
        );
        assert!(with_ctx(|c| c.target.depth.iter().all(|d| *d == 0.375)));
    }

    #[test]
    fn image_upload_bridge_checks_stack_parameters_before_unmapped_pixels() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(4, 4);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let args = [
            GL_TEXTURE_2D,
            0,
            GL_RGBA,
            2,
            2,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            0,
        ];
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &args);
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        let saved = with_ctx(|c| c.textures[&0].clone());
        for (index, value, error) in [
            (0, 0, GL_INVALID_ENUM),
            (2, 4, GL_INVALID_VALUE),
            (5, 1, GL_INVALID_VALUE),
            (3, 3, GL_INVALID_VALUE),
            (6, GL_RGB, GL_INVALID_OPERATION),
            (7, GL_UNSIGNED_SHORT_5_6_5, GL_INVALID_OPERATION),
        ] {
            let mut bad = args;
            bad[index] = value;
            bad[8] = 0xdead0000;
            call(&mut cpu, &mut kernel, gl_tex_image_2d, &bad);
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), error);
            assert_eq!(with_ctx(|c| c.textures[&0].revision), saved.revision);
        }
        let mut unreadable = args;
        unreadable[8] = 0xdead0000;
        call(&mut cpu, &mut kernel, gl_tex_image_2d, &unreadable);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_OPERATION
        );
        assert_eq!(with_ctx(|c| c.textures[&0].rgba.clone()), saved.rgba);
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_sub_image_2d,
            &[GL_TEXTURE_2D, 0, 0, 0, 0, 0, 0xdead, GL_UNSIGNED_BYTE, 0],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            GL_INVALID_ENUM
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_sub_image_2d,
            &[
                GL_TEXTURE_2D,
                0,
                2,
                2,
                0,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                0xdead0000,
            ],
        );
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
        assert_eq!(with_ctx(|c| c.textures[&0].revision), saved.revision);
    }
    #[test]
    fn image_upload_bridge_preserves_all_supported_formats_and_unpack_alignments() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(4, 4);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (format, ty) in [
            (GL_ALPHA, GL_UNSIGNED_BYTE),
            (GL_LUMINANCE, GL_UNSIGNED_BYTE),
            (GL_LUMINANCE_ALPHA, GL_UNSIGNED_BYTE),
            (GL_RGB, GL_UNSIGNED_BYTE),
            (GL_RGBA, GL_UNSIGNED_BYTE),
            (GL_RGB, GL_UNSIGNED_SHORT_5_6_5),
            (GL_RGBA, GL_UNSIGNED_SHORT_4_4_4_4),
            (GL_RGBA, GL_UNSIGNED_SHORT_5_5_5_1),
        ] {
            let row = pocket_gles::texture::bytes_per_texel(format, ty).unwrap() * 2;
            let tight: Vec<u8> = (0..row * 2).map(|i| (i * 17 + 3) as u8).collect();
            let expected = pocket_gles::texture::decode_to_rgba(&tight, 2, 2, format, ty).unwrap();
            for align in [1usize, 2, 4, 8] {
                let stride = row.div_ceil(align) * align;
                let mut padded = vec![0xcc; stride + row];
                padded[..row].copy_from_slice(&tight[..row]);
                padded[stride..].copy_from_slice(&tight[row..]);
                cpu.write_mem(SCRATCH, &padded).unwrap();
                call(
                    &mut cpu,
                    &mut kernel,
                    gl_pixel_store,
                    &[0x0cf5, align as u32],
                );
                call(
                    &mut cpu,
                    &mut kernel,
                    gl_tex_image_2d,
                    &[GL_TEXTURE_2D, 0, format, 2, 2, 0, format, ty, SCRATCH],
                );
                assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), GL_NO_ERROR);
                assert_eq!(with_ctx(|c| c.textures[&0].rgba.clone()), expected);
            }
        }
    }

    #[test]
    fn point_array_api_validates_and_exposes_captured_binding() {
        let _g = guard();
        reset_for_test(32, 32);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        assert!(handler_for("glPointSizePointerOES").is_some());
        call(
            &mut cpu,
            &mut kernel,
            gl_bind_buffer,
            &[pocket_gles::GL_ARRAY_BUFFER, 9],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_point_size_pointer,
            &[pocket_gles::GL_FIXED, 8, 16],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_bind_buffer,
            &[pocket_gles::GL_ARRAY_BUFFER, 0],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_enable_client_state,
            &[pocket_gles::GL_POINT_SIZE_ARRAY_OES],
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                es11::is_enabled,
                &[pocket_gles::GL_POINT_SIZE_ARRAY_OES]
            ),
            1
        );
        for (pname, value) in [
            (
                pocket_gles::GL_POINT_SIZE_ARRAY_TYPE_OES,
                pocket_gles::GL_FIXED,
            ),
            (pocket_gles::GL_POINT_SIZE_ARRAY_STRIDE_OES, 8),
            (pocket_gles::GL_POINT_SIZE_ARRAY_BUFFER_BINDING_OES, 9),
        ] {
            call(&mut cpu, &mut kernel, gl_get_integerv, &[pname, SCRATCH]);
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), value);
        }
        call(
            &mut cpu,
            &mut kernel,
            es11::get_pointer,
            &[pocket_gles::GL_POINT_SIZE_ARRAY_POINTER_OES, SCRATCH],
        );
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 16);
        let before = with_ctx(|c| c.point_size_array);
        for (ty, stride, error) in [
            (
                pocket_gles::GL_UNSIGNED_BYTE,
                0,
                pocket_gles::GL_INVALID_ENUM,
            ),
            (
                pocket_gles::GL_FLOAT,
                u32::MAX,
                pocket_gles::GL_INVALID_VALUE,
            ),
        ] {
            call(
                &mut cpu,
                &mut kernel,
                gl_point_size_pointer,
                &[ty, stride, 0],
            );
            assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), error);
            assert_eq!(with_ctx(|c| c.point_size_array), before);
        }
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_NO_ERROR
        );
    }

    #[test]
    fn sprite_boolean_setters_queries_are_per_unit_and_reset_between_sessions() {
        let _g = guard();
        reset_for_test(32, 32);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let target = pocket_gles::GL_POINT_SPRITE_OES;
        let pname = pocket_gles::GL_COORD_REPLACE_OES;
        call(&mut cpu, &mut kernel, gl_enable, &[target]);
        assert_eq!(call(&mut cpu, &mut kernel, es11::is_enabled, &[target]), 1);
        for (setter, vector, floating) in [
            (gl_tex_envf as crate::Handler, false, true),
            (gl_tex_envx, false, false),
            (es11::env_i, false, false),
            (gl_tex_envfv, true, true),
            (gl_tex_envxv, true, false),
            (es11::env_iv, true, false),
        ] {
            for enabled in [0, 1] {
                let word = if floating {
                    (enabled as f32).to_bits()
                } else {
                    enabled
                };
                cpu.write_mem(SCRATCH, &word.to_le_bytes()).unwrap();
                call(
                    &mut cpu,
                    &mut kernel,
                    setter,
                    &[target, pname, if vector { SCRATCH } else { word }],
                );
                call(
                    &mut cpu,
                    &mut kernel,
                    es11::get_env_i,
                    &[target, pname, SCRATCH + 32],
                );
                assert_eq!(cpu.read_u32_le(SCRATCH + 32).unwrap(), enabled);
                assert_eq!(
                    call(&mut cpu, &mut kernel, gl_get_error, &[]),
                    pocket_gles::GL_NO_ERROR
                );
            }
        }
        call(
            &mut cpu,
            &mut kernel,
            gl_active_texture,
            &[pocket_gles::GL_TEXTURE0 + 3],
        );
        call(
            &mut cpu,
            &mut kernel,
            es11::get_env_i,
            &[target, pname, SCRATCH],
        );
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 0);
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_envf,
            &[target, pname, 0.5f32.to_bits()],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_VALUE
        );
        call(&mut cpu, &mut kernel, gl_tex_envx, &[target, pname, 2]);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_VALUE
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_envf,
            &[pocket_gles::GL_TEXTURE_ENV, pname, 1f32.to_bits()],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_ENUM
        );
        reset_for_session();
        assert!(!with_ctx(|c| c.state.point_sprite));
        assert!(!with_ctx(|c| c.point_size_array.enabled));
        assert!(with_ctx(|c| c
            .state
            .point_coord_replace
            .iter()
            .all(|v| !*v)));
    }

    #[test]
    fn clear_color_is_clamped_in_state_and_invalid_masks_do_not_clear() {
        let _g = guard();
        reset_for_test(2, 2);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        call(&mut cpu, &mut kernel, gl_get_floatv, &[0x0c22, SCRATCH]);
        assert_eq!(cpu.read_mem(SCRATCH, 16).unwrap(), vec![0; 16]);
        call(
            &mut cpu,
            &mut kernel,
            gl_clear_colorf,
            &[-1f32, 2., 0.25, 1.5].map(f32::to_bits),
        );
        call(&mut cpu, &mut kernel, gl_get_floatv, &[0x0c22, SCRATCH]);
        for (i, value) in [0f32, 1., 0.25, 1.].into_iter().enumerate() {
            assert_eq!(
                cpu.read_u32_le(SCRATCH + i as u32 * 4).unwrap(),
                value.to_bits()
            );
        }
        call(
            &mut cpu,
            &mut kernel,
            gl_clear_colorx,
            &[(-65536i32) as u32, 131072, 16384, 98304],
        );
        with_ctx(|c| assert_eq!(c.clear_color, [0., 1., 0.25, 1.]));
        with_ctx(|c| c.target.color.fill(123));
        call(
            &mut cpu,
            &mut kernel,
            gl_clear,
            &[pocket_gles::GL_COLOR_BUFFER_BIT | 0x80000000],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_VALUE
        );
        with_ctx(|c| assert!(c.target.color.iter().all(|v| *v == 123)));
    }

    #[test]
    fn logic_and_subimage_entry_points_use_guest_arguments() {
        let _g = guard();
        reset_for_test(2, 2);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        call(&mut cpu, &mut kernel, gl_logic_op, &[0x1506]);
        call(
            &mut cpu,
            &mut kernel,
            gl_get_integerv,
            &[pocket_gles::GL_LOGIC_OP_MODE, SCRATCH],
        );
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 0x1506);
        with_ctx(|c| {
            c.target.color.fill(123);
            c.tex_image_2d(
                pocket_gles::GL_TEXTURE_2D,
                0,
                2,
                2,
                pocket_gles::GL_RGB,
                pocket_gles::GL_UNSIGNED_BYTE,
                &[0; 12],
            );
        });
        call(
            &mut cpu,
            &mut kernel,
            gl_copy_tex_sub_image_2d,
            &[pocket_gles::GL_TEXTURE_2D, 0, 1, 1, 0, 0, 1, 1],
        );
        assert_eq!(
            with_ctx(|c| c.textures[&0].rgba[12..16].to_vec()),
            vec![123, 123, 123, 255]
        );
        let format = pocket_gles::GL_COMPRESSED_RGB_S3TC_DXT1_EXT;
        with_ctx(|c| {
            c.compressed_tex_image_2d(pocket_gles::GL_TEXTURE_2D, 0, 4, 4, format, &[0; 8])
        });
        cpu.write_mem(SCRATCH, &[0, 248, 0, 0, 0, 0, 0, 0]).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            gl_compressed_tex_sub_image_2d,
            &[
                pocket_gles::GL_TEXTURE_2D,
                0,
                0,
                0,
                4,
                4,
                format,
                8,
                SCRATCH,
            ],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_NO_ERROR
        );
        assert_eq!(
            with_ctx(|c| c.textures[&0].rgba[..4].to_vec()),
            vec![255, 0, 0, 255]
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_compressed_tex_sub_image_2d,
            &[
                pocket_gles::GL_TEXTURE_2D,
                0,
                0,
                0,
                4,
                4,
                format,
                u32::MAX,
                SCRATCH,
            ],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_VALUE
        );
    }

    #[test]
    fn polygon_offset_fixed_queries_and_copy_texture_stack_arguments() {
        let _g = guard();
        reset_for_test(2, 2);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        call(
            &mut cpu,
            &mut kernel,
            gl_polygon_offsetx,
            &[98304, (-131072i32) as u32],
        );
        call(&mut cpu, &mut kernel, gl_get_floatv, &[0x8038, SCRATCH]);
        assert_eq!(f32::from_bits(cpu.read_u32_le(SCRATCH).unwrap()), 1.5);
        call(&mut cpu, &mut kernel, gl_get_floatv, &[0x2a00, SCRATCH]);
        assert_eq!(f32::from_bits(cpu.read_u32_le(SCRATCH).unwrap()), -2.);
        with_ctx(|c| {
            c.bind_texture(pocket_gles::GL_TEXTURE_2D, 7);
            c.target.color.fill(127);
        });
        call(
            &mut cpu,
            &mut kernel,
            gl_copy_tex_image_2d,
            &[
                pocket_gles::GL_TEXTURE_2D,
                0,
                pocket_gles::GL_RGB,
                0,
                0,
                2,
                2,
                0,
            ],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_NO_ERROR
        );
        with_ctx(|c| assert_eq!(c.textures[&7].rgba, [127, 127, 127, 255].repeat(4)));
        call(
            &mut cpu,
            &mut kernel,
            gl_copy_tex_image_2d,
            &[
                pocket_gles::GL_TEXTURE_2D,
                0,
                pocket_gles::GL_RGB,
                0,
                0,
                2,
                2,
                1,
            ],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_VALUE
        );
    }

    #[test]
    fn point_line_size_float_fixed_validation_and_queries() {
        let _lock = guard();
        reset_for_test(32, 32);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        call(&mut cpu, &mut kernel, gl_point_size, &[3.5f32.to_bits()]);
        call(&mut cpu, &mut kernel, gl_line_widthx, &[2 << 16]);
        call(&mut cpu, &mut kernel, gl_get_floatv, &[0x0b11, SCRATCH]);
        assert_eq!(cpu.read_mem(SCRATCH, 4).unwrap(), 3.5f32.to_le_bytes());
        call(&mut cpu, &mut kernel, gl_get_integerv, &[0x0b21, SCRATCH]);
        assert_eq!(cpu.read_mem(SCRATCH, 4).unwrap(), 2i32.to_le_bytes());
        call(&mut cpu, &mut kernel, gl_get_floatv, &[0x846d, SCRATCH]);
        assert_eq!(
            cpu.read_mem(SCRATCH, 8).unwrap(),
            [1f32.to_le_bytes(), 64f32.to_le_bytes()].concat()
        );
        for (handler, arg) in [
            (gl_point_size as crate::Handler, 0f32.to_bits()),
            (gl_line_width, f32::NAN.to_bits()),
            (gl_point_sizex, (-1i32) as u32),
            (gl_line_widthx, 0),
        ] {
            call(&mut cpu, &mut kernel, handler, &[arg]);
            assert_eq!(
                call(&mut cpu, &mut kernel, gl_get_error, &[]),
                pocket_gles::GL_INVALID_VALUE
            );
        }
        assert_eq!(with_ctx(|c| c.state.point_size), 3.5);
        assert_eq!(with_ctx(|c| c.state.line_width), 2.);
        reset_for_test(32, 32);
        assert_eq!(with_ctx(|c| c.state.point_size), 1.);
        assert_eq!(with_ctx(|c| c.state.line_width), 1.);
    }

    #[test]
    fn lighting_guest_float_fixed_setters_getters_errors_and_session_reset() {
        use pocket_gles::lighting::*;
        let _lock = guard();
        reset_for_test(32, 32);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        let input = SCRATCH;
        let output = SCRATCH + 0x100;
        let values = [0.25f32, 0.5, 0.75, 1.];
        cpu.write_mem(
            input,
            &values
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        call(&mut cpu, &mut kernel, gl_lightfv, &[0x4000, DIFFUSE, input]);
        call(
            &mut cpu,
            &mut kernel,
            gl_get_lightxv,
            &[0x4000, DIFFUSE, output],
        );
        let bytes = cpu.read_mem(output, 16).unwrap();
        let fixed: Vec<_> = bytes
            .chunks_exact(4)
            .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(fixed, [16384, 32768, 49152, 65536]);
        call(
            &mut cpu,
            &mut kernel,
            gl_materialx,
            &[0x0408, SHININESS, 32 * 65536],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_get_materialfv,
            &[0x0404, SHININESS, output],
        );
        assert_eq!(cpu.read_mem(output, 4).unwrap(), 32f32.to_le_bytes());
        call(
            &mut cpu,
            &mut kernel,
            gl_lightf,
            &[0x4000, SPOT_CUTOFF, 91f32.to_bits()],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_VALUE
        );
        call(&mut cpu, &mut kernel, gl_lightfv, &[0x4008, DIFFUSE, input]);
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_ENUM
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_lightfv,
            &[0x4000, DIFFUSE, 0xffff0000],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_OPERATION
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_light_modelx,
            &[MODEL_TWO_SIDE, 65536],
        );
        assert!(with_ctx(|c| c.lighting.two_sided));
        let _graph_gate = crate::directshow::TEST_GRAPH_GATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = crate::suspend_session();
        reset_for_session();
        assert_eq!(with_ctx(|c| c.lighting.lights[0].diffuse), [1.; 4]);
        assert!(!with_ctx(|c| c.lighting.two_sided));
        drop(saved);
        assert_eq!(with_ctx(|c| c.lighting.lights[0].diffuse), values);
        assert!(with_ctx(|c| c.lighting.two_sided));
    }

    fn assert_rgb_surface_rgba_readback(gpu: bool) {
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        reset_for_test(1, 1);
        if gpu {
            set_gpu_renderer(true);
            assert!(with_ctx(|c| c.gpu_active()));
        }
        for alpha in [0, 32768, 65536] {
            call(
                &mut cpu,
                &mut kernel,
                gl_clear_colorx,
                &[0, 0, 65280, alpha],
            );
            call(
                &mut cpu,
                &mut kernel,
                gl_clear,
                &[pocket_gles::GL_COLOR_BUFFER_BIT],
            );
            call(
                &mut cpu,
                &mut kernel,
                gl_read_pixels,
                &[0, 0, 1, 1, pocket_gles::GL_RGBA, GL_UNSIGNED_BYTE, SCRATCH],
            );
            assert_eq!(cpu.read_mem(SCRATCH, 4).unwrap(), [0, 0, 255, 255]);
            // RGB565 has no stored alpha, even before ReadPixels.
            assert_eq!(with_ctx(|c| c.target.color[3]), 255);
        }
    }

    #[test]
    fn rgba_readback_of_rgb_surface_does_not_leak_internal_alpha() {
        let _g = guard();
        assert_rgb_surface_rgba_readback(false);
    }

    #[test]
    #[ignore = "requires native GL/GLES2"]
    fn native_rgba_readback_of_rgb_surface_does_not_leak_internal_alpha() {
        let _g = guard();
        assert_rgb_surface_rgba_readback(true);
    }

    #[test]
    fn rgb_readback_respects_pack_alignment_and_preserves_padding() {
        let _g = guard();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        reset_for_test(1, 2);
        with_ctx(|c| c.target.color = vec![255, 0, 0, 255, 0, 0, 255, 255]);
        cpu.write_mem(SCRATCH, &[0x5a; 16]).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            gl_read_pixels,
            &[0, 0, 1, 2, pocket_gles::GL_RGB, GL_UNSIGNED_BYTE, SCRATCH],
        );
        assert_eq!(
            cpu.read_mem(SCRATCH, 8).unwrap(),
            [0, 0, 255, 0x5a, 255, 0, 0, 0x5a]
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_pixel_store,
            &[pocket_gles::GL_PACK_ALIGNMENT, 1],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_read_pixels,
            &[0, 0, 1, 2, pocket_gles::GL_RGB, GL_UNSIGNED_BYTE, SCRATCH],
        );
        assert_eq!(cpu.read_mem(SCRATCH, 6).unwrap(), [0, 0, 255, 255, 0, 0]);
        call(
            &mut cpu,
            &mut kernel,
            gl_pixel_store,
            &[pocket_gles::GL_PACK_ALIGNMENT, 3],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_VALUE
        );
        assert_eq!(PACK_ALIGNMENT.with(Cell::get), 1);
        let parent = suspend();
        assert_eq!(PACK_ALIGNMENT.with(Cell::get), 4);
        resume(parent);
        assert_eq!(PACK_ALIGNMENT.with(Cell::get), 1);
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_envx,
            &[
                0x8500,
                pocket_gles::GL_TEXTURE_LOD_BIAS_EXT,
                (-32768i32) as u32,
            ],
        );
        assert_eq!(with_ctx(|c| c.texture_units[0].lod_bias), -0.5);
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_envf,
            &[0x8500, pocket_gles::GL_TEXTURE_LOD_BIAS_EXT, 1f32.to_bits()],
        );
        assert_eq!(with_ctx(|c| c.texture_units[0].lod_bias), 1.);
        call(
            &mut cpu,
            &mut kernel,
            gl_bind_texture,
            &[pocket_gles::GL_TEXTURE_2D, 1],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_parameterf,
            &[
                pocket_gles::GL_TEXTURE_2D,
                pocket_gles::GL_TEXTURE_MAX_LEVEL_SGIS,
                2f32.to_bits(),
            ],
        );
        assert_eq!(with_ctx(|c| c.textures[&1].max_level), 2);
        for invalid in [-1f32, f32::NAN, f32::INFINITY] {
            call(
                &mut cpu,
                &mut kernel,
                gl_tex_parameterf,
                &[
                    pocket_gles::GL_TEXTURE_2D,
                    pocket_gles::GL_TEXTURE_MAX_LEVEL_SGIS,
                    invalid.to_bits(),
                ],
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, gl_get_error, &[]),
                pocket_gles::GL_INVALID_VALUE
            );
            assert_eq!(with_ctx(|c| c.textures[&1].max_level), 2);
        }
        call(
            &mut cpu,
            &mut kernel,
            gl_tex_parameterx,
            &[
                pocket_gles::GL_TEXTURE_2D,
                pocket_gles::GL_TEXTURE_MAX_LEVEL_SGIS,
                0,
            ],
        );
        assert_eq!(with_ctx(|c| c.textures[&1].max_level), 0);
    }

    fn offscreen_roundtrip(gpu: bool) {
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        reset_for_test(8, 8);
        if gpu {
            set_gpu_renderer(true);
            assert!(with_ctx(|c| c.gpu_active()));
        }
        with_ctx(|c| {
            c.clear_color = [1., 0., 0., 1.];
            c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
        });
        let attrs = [
            pocket_gles::EGL_WIDTH,
            2,
            pocket_gles::EGL_HEIGHT,
            2,
            EGL_NONE,
        ];
        cpu.write_mem(
            SCRATCH,
            &attrs
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let off = call(
            &mut cpu,
            &mut kernel,
            egl_create_pbuffer,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, SCRATCH],
        );
        assert_ne!(off, 0);
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[DISPLAY_HANDLE, off, off, CONTEXT_HANDLE],
        );
        with_ctx(|c| {
            c.clear_color = [0., 0., 1., 1.];
            c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
        });
        let counter = kernel.framebuffer.frame_counter;
        let anchor = std::time::Instant::now() + std::time::Duration::from_secs(1);
        kernel.framebuffer.directdraw.last_present = Some(anchor);
        call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, off],
        );
        assert_eq!(kernel.framebuffer.frame_counter, counter);
        assert_eq!(kernel.framebuffer.directdraw.last_present, Some(anchor));
        assert!(kernel.framebuffer.directdraw.pending.is_empty());
        kernel.framebuffer.directdraw.last_present = None;
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[DISPLAY_HANDLE, SURFACE_HANDLE, off, CONTEXT_HANDLE],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_read_pixels,
            &[
                0,
                0,
                1,
                1,
                pocket_gles::GL_RGB,
                GL_UNSIGNED_BYTE,
                SCRATCH + 128,
            ],
        );
        assert_eq!(cpu.read_mem(SCRATCH + 128, 3).unwrap(), [0, 0, 255]);
        with_ctx(|c| {
            c.sync_gpu();
            assert_eq!(&c.target.color[..4], &[255, 0, 0, 255]);
        });
        let parent = suspend();
        reset_for_test(3, 3);
        resume(parent);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_get_current_surface,
                &[pocket_gles::EGL_READ]
            ),
            off
        );
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[DISPLAY_HANDLE, off, off, CONTEXT_HANDLE],
        );
        call(
            &mut cpu,
            &mut kernel,
            egl_destroy_surface,
            &[DISPLAY_HANDLE, off],
        );
        assert!(SURFACES.with(|s| s.borrow().images.contains_key(&off)));
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[DISPLAY_HANDLE, 0, 0, 0],
        );
        assert!(!SURFACES.with(|s| s.borrow().images.contains_key(&off)));
        assert_eq!(call(&mut cpu, &mut kernel, egl_get_current_context, &[]), 0);
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[
                DISPLAY_HANDLE,
                SURFACE_HANDLE,
                SURFACE_HANDLE,
                CONTEXT_HANDLE,
            ],
        );
        for _ in 0..64 {
            let off = call(
                &mut cpu,
                &mut kernel,
                egl_create_pbuffer,
                &[DISPLAY_HANDLE, CONFIG_HANDLE, SCRATCH],
            );
            assert_ne!(off, 0);
            call(
                &mut cpu,
                &mut kernel,
                egl_destroy_surface,
                &[DISPLAY_HANDLE, off],
            );
        }
        assert_eq!(SURFACES.with(|s| s.borrow().images.len()), 1);
        // A bottom-up 24-bit DIB receives blue through the same writeback as GDI.
        let bm = kernel.gdi.register_dib(pocket_kernel::gdi::Bitmap::new_dib(
            2,
            2,
            24,
            SCRATCH + 256,
            8,
            true,
            vec![],
            false,
        ));
        let pix = call(
            &mut cpu,
            &mut kernel,
            egl_create_pixmap,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, bm, 0],
        );
        assert_ne!(pix, 0);
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[DISPLAY_HANDLE, pix, pix, CONTEXT_HANDLE],
        );
        with_ctx(|c| {
            c.clear_color = [0., 0., 1., 1.];
            c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
        });
        call(&mut cpu, &mut kernel, egl_wait, &[]);
        assert_eq!(
            &cpu.read_mem(SCRATCH + 256, 16).unwrap()[..6],
            &[255, 0, 0, 255, 0, 0]
        );
        assert_eq!(
            kernel.gdi.bitmap(bm).unwrap().pixels,
            [31, 0, 31, 0, 31, 0, 31, 0]
        );
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[
                DISPLAY_HANDLE,
                SURFACE_HANDLE,
                SURFACE_HANDLE,
                CONTEXT_HANDLE,
            ],
        );
        call(
            &mut cpu,
            &mut kernel,
            egl_destroy_surface,
            &[DISPLAY_HANDLE, pix],
        );
        assert_eq!(SURFACES.with(|s| s.borrow().images.len()), 1);
        // Deleting/reusing a name while another native context is parked
        // must not revive its same-revision old texture or retain its object.
        let off = call(
            &mut cpu,
            &mut kernel,
            egl_create_pbuffer,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, SCRATCH],
        );
        let positions = [-1f32, -1., 0., 1., -1., 0., 0., 1., 0.];
        cpu.write_mem(
            SCRATCH + 512,
            &positions
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        call(
            &mut cpu,
            &mut kernel,
            gl_vertex_pointer,
            &[3, pocket_gles::GL_FLOAT, 0, SCRATCH + 512],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_enable_client_state,
            &[pocket_gles::GL_VERTEX_ARRAY],
        );
        with_ctx(|c| {
            c.set_capability(pocket_gles::GL_TEXTURE_2D, true);
            c.bind_texture(pocket_gles::GL_TEXTURE_2D, 7);
            c.tex_image_2d(
                pocket_gles::GL_TEXTURE_2D,
                0,
                1,
                1,
                pocket_gles::GL_RGBA,
                GL_UNSIGNED_BYTE,
                &[255, 0, 0, 255],
            );
        });
        for surface in [SURFACE_HANDLE, off] {
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, surface, surface, CONTEXT_HANDLE],
            );
            with_ctx(|c| c.set_viewport(0, 0, c.target.width as i32, c.target.height as i32));
            call(
                &mut cpu,
                &mut kernel,
                gl_draw_arrays,
                &[pocket_gles::GL_TRIANGLES, 0, 3],
            );
        }
        cpu.write_mem(SCRATCH + 600, &7u32.to_le_bytes()).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            gl_delete_textures,
            &[1, SCRATCH + 600],
        );
        with_ctx(|c| {
            c.bind_texture(pocket_gles::GL_TEXTURE_2D, 7);
            c.tex_image_2d(
                pocket_gles::GL_TEXTURE_2D,
                0,
                1,
                1,
                pocket_gles::GL_RGBA,
                GL_UNSIGNED_BYTE,
                &[0, 255, 0, 255],
            );
        });
        for surface in [off, SURFACE_HANDLE] {
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, surface, surface, CONTEXT_HANDLE],
            );
            with_ctx(|c| c.set_viewport(0, 0, c.target.width as i32, c.target.height as i32));
            call(
                &mut cpu,
                &mut kernel,
                gl_draw_arrays,
                &[pocket_gles::GL_TRIANGLES, 0, 3],
            );
            with_ctx(|c| {
                c.sync_gpu();
                let index = ((c.target.height / 2) * c.target.width + c.target.width / 2) * 4;
                assert_eq!(
                    &c.target.color[index as usize..index as usize + 4],
                    &[0, 255, 0, 255]
                );
            });
        }
        call(
            &mut cpu,
            &mut kernel,
            egl_destroy_surface,
            &[DISPLAY_HANDLE, off],
        );
        release_gpu();
        reset_for_session();
    }
    #[test]
    fn egl_offscreen_images_read_draw_pixmap_teardown_and_parent_resume() {
        let _g = guard();
        offscreen_roundtrip(false);
    }
    #[test]
    #[ignore = "requires native OpenGL; offscreen images retain native colour and depth"]
    fn gpu_egl_offscreen_images_read_draw_pixmap_teardown_and_parent_resume() {
        let _g = guard();
        offscreen_roundtrip(true);
    }

    pub(super) fn fresh_cpu() -> StubCpu {
        let mut cpu = StubCpu::new();
        cpu.map_region(SCRATCH, 0x4000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x1000_0000, 0x4000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::Sp, 0x1000_2000).unwrap();
        cpu
    }

    #[test]
    fn every_ordinal_a_game_imports_reaches_a_handler() {
        let d = WinCeDispatcher::new();
        let registered: std::collections::HashSet<(String, String)> = d
            .registered_iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        // Call of Duty 2 imports these by ordinal only. If the ordinal
        // table or the handler map drifts, the game silently gets an
        // unimplemented stub instead of a renderer.
        for (dll, ordinal, name) in [
            ("libgles_cl.dll", 50u16, "glDrawElements"),
            ("libgles_cl.dll", 49, "glDrawArrays"),
            ("libgles_cl.dll", 97, "glTexImage2D"),
            ("libgles_cl.dll", 22, "eglSwapBuffers"),
            ("libgles_cm.dll", 64, "glDrawElements"),
            ("libgles_cm.dll", 63, "glDrawArrays"),
            ("libgles_cm.dll", 133, "glTexImage2D"),
            ("libgles_cm.dll", 29, "eglSwapBuffers"),
        ] {
            assert_eq!(
                gles_ord::lookup(dll, ordinal).as_deref(),
                Some(name),
                "{dll} #{ordinal} should be {name}"
            );
            for spelling in [
                name.to_string(),
                format!("ord:{ordinal}"),
                format!("#{ordinal}"),
            ] {
                assert!(
                    registered.contains(&(dll.to_string(), spelling.clone())),
                    "{dll}!{spelling} is not registered"
                );
            }
        }
    }

    #[test]
    fn integer_texture_parameters_are_exported_in_common_and_common_lite() {
        let _g = guard();
        let d = WinCeDispatcher::new();
        for dll in ["libgles_cm.dll", "libgles_cl.dll"] {
            assert!(d
                .registered_iter()
                .any(|(library, name)| { library == dll && name == "glTexParameteri" }));
        }
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let set = handler_for("glTexParameteri").unwrap();
        call(
            &mut cpu,
            &mut kernel,
            set,
            &[
                pocket_gles::GL_TEXTURE_2D,
                pocket_gles::GL_TEXTURE_MIN_FILTER,
                pocket_gles::GL_NEAREST,
            ],
        );
        with_ctx(|c| {
            assert_eq!(
                c.textures[&0].min_filter,
                pocket_gles::texture::Filter::Nearest
            );
        });
        call(
            &mut cpu,
            &mut kernel,
            set,
            &[
                pocket_gles::GL_TEXTURE_2D,
                pocket_gles::GL_TEXTURE_MAG_FILTER,
                pocket_gles::GL_LINEAR,
            ],
        );
        assert_eq!(call(&mut cpu, &mut kernel, gl_get_error, &[]), 0);
        call(
            &mut cpu,
            &mut kernel,
            set,
            &[
                0,
                pocket_gles::GL_TEXTURE_MIN_FILTER,
                pocket_gles::GL_NEAREST,
            ],
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, gl_get_error, &[]),
            pocket_gles::GL_INVALID_ENUM
        );
    }

    #[test]
    fn vendor_named_exports_are_registered_not_just_handled() {
        let d = WinCeDispatcher::new();
        let names: std::collections::HashSet<(String, String)> = d
            .registered_iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        for name in EXTRA_NAMED_EXPORTS {
            assert!(
                handler_for(name).is_some(),
                "{name} is listed as an extra export but has no handler"
            );
            assert!(
                names.contains(&("libgles_cm.dll".to_string(), name.to_string())),
                "libgles_cm.dll!{name} is not registered"
            );
        }
    }

    #[test]
    fn the_common_lite_profile_has_no_float_entry_points_registered() {
        // `libGLES_CL.dll` genuinely does not export `glFrustumf`; a
        // guest that found one would be reading a table we invented.
        let d = WinCeDispatcher::new();
        let names: std::collections::HashSet<String> = d
            .registered_iter()
            .filter(|(dll, _)| *dll == "libgles_cl.dll")
            .map(|(_, n)| n.to_string())
            .collect();
        assert!(names.contains("glFrustumx"));
        assert!(!names.contains("glFrustumf"));
        assert!(!names.contains("glColor4f"));
        // ...but the Common profile exports both.
        let cm: std::collections::HashSet<String> = d
            .registered_iter()
            .filter(|(dll, _)| *dll == "libgles_cm.dll")
            .map(|(_, n)| n.to_string())
            .collect();
        assert!(cm.contains("glFrustumf"));
        assert!(cm.contains("glFrustumx"));
    }

    #[test]
    fn pending_renderer_survives_suspension_and_snapshot_without_activation() {
        let _g = guard();
        reset_for_session();
        configure_gpu_renderer(true);
        set_internal_resolution(2);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_initialize, &[0xdead, 0, 0]),
            EGL_FALSE
        );
        assert!(with_ctx(|c| c.gpu_requested() && !c.gpu_active()));
        let parent = suspend();
        assert!(with_ctx(|c| !c.gpu_requested() && !c.gpu_active()));
        resume(parent);
        let saved = capture_egl_session().unwrap();
        reset_for_session();
        saved.restore().unwrap();
        with_ctx(|c| {
            assert!(c.gpu_requested() && !c.gpu_active());
            assert_eq!(c.render_resolution_policy(), 2);
        });
        configure_gpu_renderer(false);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_initialize,
                &[DISPLAY_HANDLE, 0, 0]
            ),
            EGL_TRUE
        );
        assert!(with_ctx(|c| !c.gpu_requested() && !c.gpu_active()));
        reset_for_session();
    }

    #[test]
    #[ignore = "requires host OpenGL to reproduce a legacy eager renderer"]
    fn legacy_snapshot_defers_only_an_unused_renderer() {
        let _g = guard();
        reset_for_session();
        set_gpu_renderer(true);
        assert!(with_ctx(|c| c.gpu_active()));
        let saved = capture_egl_session().unwrap();
        reset_for_session();
        saved.restore().unwrap();
        assert!(with_ctx(|c| c.gpu_requested() && !c.gpu_active()));

        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let display = call(&mut cpu, &mut kernel, egl_get_display, &[0]);
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_initialize, &[display, 0, 0]),
            EGL_TRUE
        );
        assert!(with_ctx(|c| c.gpu_active()));
        let saved = capture_egl_session().unwrap();
        reset_for_session();
        saved.restore().unwrap();
        assert!(with_ctx(|c| c.gpu_active()));
        reset_for_session();
    }

    #[test]
    #[ignore = "requires host OpenGL for scaled EGL rendering"]
    fn first_egl_initialization_uses_pending_resolution() {
        let _g = guard();
        reset_for_session();
        configure_gpu_renderer(true);
        set_internal_resolution(2);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let display = call(&mut cpu, &mut kernel, egl_get_display, &[0]);
        assert!(with_ctx(|c| !c.gpu_active()));
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_initialize, &[display, 0, 0]),
            EGL_TRUE
        );
        with_ctx(|c| {
            assert!(c.gpu_active());
            c.clear_color = [1., 0., 0., 1.];
            c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
            let mut guest = vec![0; 240 * 320 * 2];
            c.present_rgb565(&mut guest);
            assert_eq!(&guest[..2], &0xf800u16.to_le_bytes());
            let mut scaled = Vec::new();
            assert_eq!(c.scaled_rgb565_into(&mut scaled), Some((480, 640)));
            assert_eq!(&scaled[..2], &0xf800u16.to_le_bytes());
        });
        configure_gpu_renderer(false);
        assert!(with_ctx(|c| !c.gpu_active()));
        reset_for_session();
    }

    #[test]
    fn egl_initialize_reports_one_point_one() {
        let _g = guard();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let dpy = call(&mut cpu, &mut kernel, egl_get_display, &[0]);
        assert_ne!(dpy, 0, "eglGetDisplay must not return EGL_NO_DISPLAY");
        let ok = call(
            &mut cpu,
            &mut kernel,
            egl_initialize,
            &[dpy, SCRATCH, SCRATCH + 4],
        );
        assert_eq!(ok, EGL_TRUE);
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 1);
        assert_eq!(cpu.read_u32_le(SCRATCH + 4).unwrap(), 1);
    }

    #[test]
    fn egl_initialize_rejects_a_display_it_never_handed_out() {
        let _g = guard();
        reset_for_test(64, 64);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let ok = call(&mut cpu, &mut kernel, egl_initialize, &[0xdead, 0, 0]);
        assert_eq!(ok, EGL_FALSE);
        let err = call(&mut cpu, &mut kernel, egl_get_error, &[]);
        assert_eq!(err, EGL_BAD_DISPLAY);
        // The error is sticky-then-cleared, GL style.
        assert_eq!(call(&mut cpu, &mut kernel, egl_get_error, &[]), EGL_SUCCESS);
    }

    pub(super) fn write_egl_attributes(cpu: &mut StubCpu, pairs: &[(u32, u32)]) {
        let mut bytes = Vec::new();
        for &(key, value) in pairs {
            bytes.extend(key.to_le_bytes());
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend(EGL_NONE.to_le_bytes());
        cpu.write_mem(SCRATCH, &bytes).unwrap();
    }

    fn rgba_pbuffer_roundtrip(gpu: bool) {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(8, 8);
        set_gpu_renderer(gpu);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        write_egl_attributes(&mut cpu, &[(EGL_WIDTH, 8), (EGL_HEIGHT, 8)]);
        let surface = call(
            &mut cpu,
            &mut kernel,
            egl_create_pbuffer,
            &[DISPLAY_HANDLE, CONFIG_RGBA_HANDLE, SCRATCH],
        );
        assert_ne!(surface, 0);
        let context = call(
            &mut cpu,
            &mut kernel,
            egl_create_context,
            &[DISPLAY_HANDLE, CONFIG_RGBA_HANDLE, CONTEXT_HANDLE, 0],
        );
        assert_ne!(context, 0);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, surface, surface, CONTEXT_HANDLE]
            ),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            EGL_BAD_MATCH
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, surface, surface, context]
            ),
            EGL_TRUE
        );
        with_ctx(|c| {
            if gpu {
                assert!(c.gpu_active());
            }
            assert!(!c.target.rgb565);
            c.clear_color = [0.25, 0.5, 0.75, 0.25];
            c.clear(GL_COLOR_BUFFER_BIT);
        });
        call(
            &mut cpu,
            &mut kernel,
            gl_read_pixels,
            &[0, 0, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, SCRATCH + 256],
        );
        let pixel = cpu.read_mem(SCRATCH + 256, 4).unwrap();
        for (actual, expected) in pixel.iter().zip([64u8, 128, 191, 64]) {
            assert!(actual.abs_diff(expected) <= 1, "{pixel:?}");
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[
                    DISPLAY_HANDLE,
                    SURFACE_HANDLE,
                    SURFACE_HANDLE,
                    CONTEXT_HANDLE
                ]
            ),
            EGL_TRUE
        );
        with_ctx(|c| assert!(c.target.rgb565));
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_destroy_context,
                &[DISPLAY_HANDLE, context]
            ),
            EGL_TRUE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_destroy_surface,
                &[DISPLAY_HANDLE, surface]
            ),
            EGL_TRUE
        );
    }

    #[test]
    fn egl_rgba_pbuffer_preserves_alpha_and_rejects_mismatched_context() {
        rgba_pbuffer_roundtrip(false);
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn gpu_egl_rgba_pbuffer_preserves_alpha_and_rejects_mismatched_context() {
        rgba_pbuffer_roundtrip(true);
    }

    #[test]
    fn egl_selection_filters_actual_attachments_without_writing_nonmatches() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(8, 8);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (attrs, expected) in [
            (vec![], CONFIG_HANDLE),
            (
                vec![(EGL_RED_SIZE, 5), (EGL_GREEN_SIZE, 6), (EGL_DEPTH_SIZE, 16)],
                CONFIG_RGBA_HANDLE,
            ),
            (vec![(EGL_ALPHA_SIZE, 8)], CONFIG_RGBA_HANDLE),
            (
                vec![
                    (EGL_ALPHA_SIZE, 8),
                    (EGL_SURFACE_TYPE, EGL_WINDOW_BIT | EGL_PBUFFER_BIT),
                ],
                CONFIG_RGBA_HANDLE,
            ),
            (vec![(EGL_STENCIL_SIZE, 8)], 0),
            (vec![(EGL_SAMPLE_BUFFERS, 1)], 0),
            (vec![(EGL_RENDERABLE_TYPE, 4)], 0),
            (
                vec![(EGL_CONFIG_ID, 1), (EGL_STENCIL_SIZE, 8)],
                CONFIG_HANDLE,
            ),
            (vec![(EGL_CONFIG_ID, 2)], CONFIG_RGBA_HANDLE),
        ] {
            write_egl_attributes(&mut cpu, &attrs);
            cpu.write_mem(SCRATCH + 0x100, &0xaaaaaaaau32.to_le_bytes())
                .unwrap();
            let ok = call(
                &mut cpu,
                &mut kernel,
                egl_choose_config,
                &[DISPLAY_HANDLE, SCRATCH, SCRATCH + 0x100, 1, SCRATCH + 0x104],
            );
            assert_eq!(ok, EGL_TRUE, "{attrs:?}");
            assert_eq!(
                cpu.read_u32_le(SCRATCH + 0x104).unwrap(),
                u32::from(expected != 0)
            );
            assert_eq!(
                cpu.read_u32_le(SCRATCH + 0x100).unwrap(),
                if expected != 0 { expected } else { 0xaaaaaaaa }
            );
            assert_eq!(call(&mut cpu, &mut kernel, egl_get_error, &[]), EGL_SUCCESS);
        }
    }

    #[test]
    fn egl_choose_config_sorts_before_applying_output_capacity() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(8, 8);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let out = SCRATCH + 0x100;
        let num = out + 8;
        for (color, expected) in [
            (vec![], [CONFIG_HANDLE, CONFIG_RGBA_HANDLE]),
            (
                vec![(EGL_BUFFER_SIZE, 16)],
                [CONFIG_HANDLE, CONFIG_RGBA_HANDLE],
            ),
            (
                vec![(EGL_RED_SIZE, u32::MAX)],
                [CONFIG_HANDLE, CONFIG_RGBA_HANDLE],
            ),
            (vec![(EGL_RED_SIZE, 5)], [CONFIG_RGBA_HANDLE, CONFIG_HANDLE]),
            (
                vec![
                    (EGL_RED_SIZE, 5),
                    (EGL_GREEN_SIZE, 6),
                    (EGL_BLUE_SIZE, 5),
                    (EGL_ALPHA_SIZE, 0),
                ],
                [CONFIG_RGBA_HANDLE, CONFIG_HANDLE],
            ),
            (
                vec![(EGL_RED_SIZE, 5), (EGL_RED_SIZE, 0)],
                [CONFIG_HANDLE, CONFIG_RGBA_HANDLE],
            ),
        ] {
            let mut attrs = color;
            attrs.push((EGL_SURFACE_TYPE, EGL_PBUFFER_BIT));
            write_egl_attributes(&mut cpu, &attrs);
            for size in [1, 2] {
                assert_eq!(
                    call(
                        &mut cpu,
                        &mut kernel,
                        egl_choose_config,
                        &[DISPLAY_HANDLE, SCRATCH, out, size, num]
                    ),
                    EGL_TRUE
                );
                assert_eq!(cpu.read_u32_le(num).unwrap(), size);
                assert_eq!(cpu.read_u32_le(out).unwrap(), expected[0], "{attrs:?}");
                if size == 2 {
                    assert_eq!(cpu.read_u32_le(out + 4).unwrap(), expected[1], "{attrs:?}");
                }
            }
        }
        // RGBA8 windows stay available to clients requesting window+pbuffer alpha.
        assert_ne!(
            call(
                &mut cpu,
                &mut kernel,
                egl_create_window_surface,
                &[DISPLAY_HANDLE, CONFIG_RGBA_HANDLE, 1, 0]
            ),
            EGL_NO_SURFACE
        );
        assert_eq!(call(&mut cpu, &mut kernel, egl_get_error, &[]), EGL_SUCCESS);
        assert_ne!(
            call(
                &mut cpu,
                &mut kernel,
                egl_create_window_surface,
                &[DISPLAY_HANDLE, CONFIG_HANDLE, 2, 0]
            ),
            EGL_NO_SURFACE
        );
    }

    #[test]
    fn egl_configuration_enumeration_checks_capacity_display_and_initialization() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(8, 8);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let out = SCRATCH + 0x100;
        let num = out + 4;
        for (configs, size, count) in [(0, 0, 2), (out, 0, 0), (out, 1, 1), (0, u32::MAX, 2)] {
            cpu.write_mem(out, &0xaaaaaaaau32.to_le_bytes()).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    egl_get_configs,
                    &[DISPLAY_HANDLE, configs, size, num]
                ),
                EGL_TRUE
            );
            assert_eq!(cpu.read_u32_le(num).unwrap(), count);
            assert_eq!(
                cpu.read_u32_le(out).unwrap(),
                if configs != 0 && size == 1 {
                    CONFIG_HANDLE
                } else {
                    0xaaaaaaaa
                }
            );
        }
        for (args, error) in [
            ([0xdead, out, 1, num], EGL_BAD_DISPLAY),
            ([DISPLAY_HANDLE, out, u32::MAX, num], EGL_BAD_PARAMETER),
            ([DISPLAY_HANDLE, out, 1, 0], EGL_BAD_PARAMETER),
        ] {
            cpu.write_mem(num, &0xbbbbbbbbu32.to_le_bytes()).unwrap();
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_get_configs, &args),
                EGL_FALSE
            );
            assert_eq!(call(&mut cpu, &mut kernel, egl_get_error, &[]), error);
            assert_eq!(cpu.read_u32_le(num).unwrap(), 0xbbbbbbbb);
        }
        call(&mut cpu, &mut kernel, egl_terminate, &[DISPLAY_HANDLE]);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_choose_config,
                &[DISPLAY_HANDLE, 0xdeadbeef, out, 1, num]
            ),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            EGL_NOT_INITIALIZED
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_initialize,
                &[DISPLAY_HANDLE, 0, 0]
            ),
            EGL_TRUE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_get_configs,
                &[DISPLAY_HANDLE, 0, 0, num]
            ),
            EGL_TRUE
        );
        assert_eq!(cpu.read_u32_le(num).unwrap(), 2);
    }

    #[test]
    fn egl_bad_attributes_leave_config_outputs_untouched() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(8, 8);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for attrs in [
            vec![(0xdead, 0)],
            vec![(EGL_RED_SIZE, u32::MAX - 1)],
            vec![(EGL_LEVEL, u32::MAX)],
        ] {
            write_egl_attributes(&mut cpu, &attrs);
            cpu.write_mem(SCRATCH + 0x100, &[0xaa; 8]).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    egl_choose_config,
                    &[DISPLAY_HANDLE, SCRATCH, SCRATCH + 0x100, 1, SCRATCH + 0x104]
                ),
                EGL_FALSE
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_get_error, &[]),
                EGL_BAD_ATTRIBUTE
            );
            assert_eq!(cpu.read_mem(SCRATCH + 0x100, 8).unwrap(), [0xaa; 8]);
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_choose_config,
                &[
                    DISPLAY_HANDLE,
                    0xdeadbeef,
                    SCRATCH + 0x100,
                    1,
                    SCRATCH + 0x104
                ]
            ),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            EGL_BAD_ATTRIBUTE
        );
        assert_eq!(cpu.read_mem(SCRATCH + 0x100, 8).unwrap(), [0xaa; 8]);
    }

    #[test]
    fn egl_config_validation_applies_to_queries_and_resource_creation() {
        use pocket_gles::*;
        let _g = guard();
        reset_for_test(8, 8);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let surfaces = SURFACES.with(|s| s.borrow().images.len());
        for handler in [
            egl_create_window_surface as crate::Handler,
            egl_create_context,
            egl_create_pixmap,
            egl_create_pbuffer,
        ] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    handler,
                    &[DISPLAY_HANDLE, 0xdead, 0xdeadbeef, 0]
                ),
                0
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_get_error, &[]),
                EGL_BAD_CONFIG
            );
            assert_eq!(SURFACES.with(|s| s.borrow().images.len()), surfaces);
        }
        cpu.write_mem(SCRATCH + 0x100, &0xaaaaaaaau32.to_le_bytes())
            .unwrap();
        for (args, error) in [
            (
                [DISPLAY_HANDLE, 0xdead, EGL_RED_SIZE, SCRATCH + 0x100],
                EGL_BAD_CONFIG,
            ),
            (
                [0xdead, CONFIG_HANDLE, EGL_RED_SIZE, SCRATCH + 0x100],
                EGL_BAD_DISPLAY,
            ),
            (
                [DISPLAY_HANDLE, CONFIG_HANDLE, 0xdead, SCRATCH + 0x100],
                EGL_BAD_ATTRIBUTE,
            ),
            (
                [DISPLAY_HANDLE, CONFIG_HANDLE, EGL_RED_SIZE, 0],
                EGL_BAD_PARAMETER,
            ),
        ] {
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_get_config_attrib, &args),
                EGL_FALSE
            );
            assert_eq!(call(&mut cpu, &mut kernel, egl_get_error, &[]), error);
            assert_eq!(cpu.read_u32_le(SCRATCH + 0x100).unwrap(), 0xaaaaaaaa);
        }
        write_egl_attributes(&mut cpu, &[(0xdead, 0)]);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_create_window_surface,
                &[DISPLAY_HANDLE, CONFIG_HANDLE, 0x1234, SCRATCH]
            ),
            0
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            EGL_BAD_ATTRIBUTE
        );
        assert_eq!(SURFACES.with(|s| s.borrow().images.len()), surfaces);
    }

    #[test]
    fn goforce_window_surface_ignores_attributes_but_validates_other_arguments() {
        use pocket_gles::{
            EGL_BAD_ATTRIBUTE, EGL_BAD_CONFIG, EGL_BAD_NATIVE_WINDOW, EGL_NOT_INITIALIZED,
        };
        let _g = guard();
        reset_for_test(64, 64);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        write_egl_attributes(&mut cpu, &[(EGL_DEPTH_SIZE, 16)]);
        for profile in [false, true] {
            set_driver(if profile {
                GlesDriver::Gizmondo
            } else {
                GlesDriver::Generic
            });
            for attributes in [SCRATCH, 0xffff0000] {
                assert_eq!(
                    call(
                        &mut cpu,
                        &mut kernel,
                        egl_create_window_surface,
                        &[DISPLAY_HANDLE, CONFIG_HANDLE, 0x1234, attributes]
                    ),
                    if profile {
                        SURFACE_HANDLE
                    } else {
                        EGL_NO_SURFACE
                    }
                );
                assert_eq!(
                    call(&mut cpu, &mut kernel, egl_get_error, &[]),
                    if profile {
                        EGL_SUCCESS
                    } else {
                        EGL_BAD_ATTRIBUTE
                    }
                );
            }
        }
        for (display, config, window, error) in [
            (0xdead, CONFIG_HANDLE, 0x1234, EGL_BAD_DISPLAY),
            (DISPLAY_HANDLE, 0xdead, 0x1234, EGL_BAD_CONFIG),
            (DISPLAY_HANDLE, CONFIG_HANDLE, 0, EGL_BAD_NATIVE_WINDOW),
        ] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    egl_create_window_surface,
                    &[display, config, window, SCRATCH]
                ),
                EGL_NO_SURFACE
            );
            assert_eq!(call(&mut cpu, &mut kernel, egl_get_error, &[]), error);
        }
        SURFACES.with(|s| s.borrow_mut().initialized = false);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_create_window_surface,
                &[DISPLAY_HANDLE, CONFIG_HANDLE, 0x1234, SCRATCH]
            ),
            EGL_NO_SURFACE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            EGL_NOT_INITIALIZED
        );
    }

    #[test]
    fn egl_session_starts_without_a_current_context() {
        let _g = guard();
        reset_for_session();
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        assert_eq!(call(&mut cpu, &mut kernel, egl_get_current_context, &[]), 0);
        assert_eq!(call(&mut cpu, &mut kernel, egl_get_current_display, &[]), 0);
        for selector in [pocket_gles::EGL_DRAW, pocket_gles::EGL_READ] {
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_get_current_surface, &[selector]),
                0
            );
        }
    }

    #[test]
    fn egl_window_after_probe_termination_uses_a_live_surface() {
        let _g = guard();
        reset_for_session();
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_initialize,
                &[DISPLAY_HANDLE, 0, 0]
            ),
            EGL_TRUE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_terminate, &[DISPLAY_HANDLE]),
            EGL_TRUE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_initialize,
                &[DISPLAY_HANDLE, 0, 0]
            ),
            EGL_TRUE
        );
        let context = call(
            &mut cpu,
            &mut kernel,
            egl_create_context,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, 0, 0],
        );
        let surface = call(
            &mut cpu,
            &mut kernel,
            egl_create_window_surface,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, 0x1234, 0],
        );
        assert_ne!(surface, EGL_NO_SURFACE);
        assert_ne!(surface, SURFACE_HANDLE);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, surface, surface, context]
            ),
            EGL_TRUE
        );
        assert!(SURFACES.with(|s| !s.borrow().images.contains_key(&SURFACE_HANDLE)));
    }

    #[test]
    fn egl_release_thread_preserves_display_objects_and_client_state() {
        let _g = guard();
        reset_for_test(8, 8);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        with_ctx(|c| {
            c.current_color = [0.2, 0.3, 0.4, 1.];
            c.bind_texture(pocket_gles::GL_TEXTURE_2D, 17);
        });
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_release_thread, &[]),
            EGL_TRUE
        );
        assert!(SURFACES.with(|s| s.borrow().initialized));
        assert!(SURFACES.with(|s| s.borrow().images.contains_key(&SURFACE_HANDLE)));
        assert_eq!(call(&mut cpu, &mut kernel, egl_get_current_context, &[]), 0);
        with_ctx(|c| {
            assert!(c.textures.contains_key(&17));
            assert_eq!(c.current_color, [0.2, 0.3, 0.4, 1.]);
        });
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[
                    DISPLAY_HANDLE,
                    SURFACE_HANDLE,
                    SURFACE_HANDLE,
                    CONTEXT_HANDLE
                ]
            ),
            EGL_TRUE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_current_context, &[]),
            CONTEXT_HANDLE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_query_context,
                &[DISPLAY_HANDLE, CONTEXT_HANDLE, EGL_CONFIG_ID, SCRATCH]
            ),
            EGL_TRUE
        );
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 1);
    }

    fn egl_deferred_destroy_roundtrip(gpu: bool) {
        reset_for_test(8, 8);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        set_driver(GlesDriver::Gizmondo);
        set_internal_resolution(2);
        set_gpu_renderer(gpu);
        with_ctx(|c| {
            c.clear_color = [1., 0., 0., 1.];
            c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
            c.bind_texture(pocket_gles::GL_TEXTURE_2D, 17);
            c.bind_buffer(pocket_gles::GL_ARRAY_BUFFER, 23);
            c.current_color = [0., 0., 1., 1.];
        });
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_destroy_context,
                &[DISPLAY_HANDLE, CONTEXT_HANDLE]
            ),
            EGL_TRUE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_current_context, &[]),
            CONTEXT_HANDLE
        );
        with_ctx(|c| {
            assert!(c.textures.contains_key(&17));
            assert_eq!(c.gpu_active(), gpu);
        });
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_make_current, &[0xdead, 0, 0, 0]),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            EGL_BAD_DISPLAY
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_current_context, &[]),
            CONTEXT_HANDLE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_release_thread, &[]),
            EGL_TRUE
        );
        assert!(!SURFACES.with(|s| s.borrow().context_alive));
        with_ctx(|c| {
            assert!(c.textures.is_empty());
            assert!(c.buffers.is_empty());
            assert_eq!(c.current_color, [1.; 4]);
            assert!(c.driver.is_gizmondo());
        });
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_query_context,
                &[DISPLAY_HANDLE, CONTEXT_HANDLE, EGL_CONFIG_ID, SCRATCH]
            ),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_CONTEXT
        );
        let replacement = call(
            &mut cpu,
            &mut kernel,
            egl_create_context,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, 0, 0],
        );
        assert_ne!(replacement, 0);
        assert_ne!(replacement, CONTEXT_HANDLE);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, SURFACE_HANDLE, SURFACE_HANDLE, replacement]
            ),
            EGL_TRUE
        );
        with_ctx(|c| {
            c.sync_gpu();
            assert_eq!(&c.target.color[..4], &[255, 0, 0, 255]);
            assert!(c.target.rgb565);
            assert_eq!(c.gpu_active(), gpu);
            assert_eq!(c.state.viewport, (0, 0, 8, 8));
            if gpu {
                let mut pixels = vec![];
                assert_eq!(c.scaled_rgb565_into(&mut pixels), Some((16, 16)));
            }
        });
    }

    #[test]
    fn egl_context_destroy_is_deferred_and_preserves_software_surface_pixels() {
        let _g = guard();
        egl_deferred_destroy_roundtrip(false);
    }

    #[test]
    #[ignore = "requires host OpenGL"]
    fn egl_context_destroy_is_deferred_and_preserves_gpu_surface_pixels() {
        let _g = guard();
        egl_deferred_destroy_roundtrip(true);
    }

    #[test]
    fn egl_termination_is_deferred_and_cannot_resurrect_resources() {
        let _g = guard();
        reset_for_test(8, 8);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_terminate, &[0xdead]),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            EGL_BAD_DISPLAY
        );
        assert!(SURFACES.with(|s| s.borrow().initialized));
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_terminate, &[DISPLAY_HANDLE]),
            EGL_TRUE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_current_context, &[]),
            CONTEXT_HANDLE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[
                    DISPLAY_HANDLE,
                    SURFACE_HANDLE,
                    SURFACE_HANDLE,
                    CONTEXT_HANDLE
                ]
            ),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_NOT_INITIALIZED
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_initialize,
                &[DISPLAY_HANDLE, 0, 0]
            ),
            EGL_TRUE
        );
        let replacement = call(
            &mut cpu,
            &mut kernel,
            egl_create_context,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, 0, 0],
        );
        assert_ne!(replacement, 0);
        assert_ne!(replacement, CONTEXT_HANDLE);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, 0, 0, 0]
            ),
            EGL_TRUE
        );
        assert!(!SURFACES.with(|s| s.borrow().images.contains_key(&SURFACE_HANDLE)));
        assert!(!SURFACES.with(|s| s.borrow().context_alive));
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[
                    DISPLAY_HANDLE,
                    SURFACE_HANDLE,
                    SURFACE_HANDLE,
                    CONTEXT_HANDLE
                ]
            ),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_CONTEXT
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_terminate, &[DISPLAY_HANDLE]),
            EGL_TRUE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_terminate, &[DISPLAY_HANDLE]),
            EGL_TRUE
        );
    }

    fn window_recreation_after_destroy(gpu: bool) {
        for profile in [false, true] {
            for terminate in [false, true] {
                reset_for_test(8, 8);
                set_driver(if profile {
                    GlesDriver::Gizmondo
                } else {
                    GlesDriver::Generic
                });
                set_internal_resolution(2);
                set_gpu_renderer(gpu);
                let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
                let window = 0x1234;
                SURFACES.with(|s| {
                    s.borrow_mut()
                        .images
                        .get_mut(&SURFACE_HANDLE)
                        .unwrap()
                        .window = Some(window)
                });
                with_ctx(|c| {
                    c.clear_color = [1., 0., 0., 1.];
                    c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
                });
                call(
                    &mut cpu,
                    &mut kernel,
                    egl_destroy_context,
                    &[DISPLAY_HANDLE, CONTEXT_HANDLE],
                );
                call(
                    &mut cpu,
                    &mut kernel,
                    egl_destroy_surface,
                    &[DISPLAY_HANDLE, SURFACE_HANDLE],
                );
                if terminate {
                    call(&mut cpu, &mut kernel, egl_terminate, &[DISPLAY_HANDLE]);
                    call(
                        &mut cpu,
                        &mut kernel,
                        egl_initialize,
                        &[DISPLAY_HANDLE, 0, 0],
                    );
                }
                let replacement = call(
                    &mut cpu,
                    &mut kernel,
                    egl_create_context,
                    &[DISPLAY_HANDLE, CONFIG_HANDLE, 0, 0],
                );
                let surface = call(
                    &mut cpu,
                    &mut kernel,
                    egl_create_window_surface,
                    &[DISPLAY_HANDLE, CONFIG_HANDLE, window, 0],
                );
                assert_ne!(surface, 0);
                assert_ne!(surface, SURFACE_HANDLE);
                // Allocating a new image must not release the still-current old backing.
                with_ctx(|c| {
                    c.sync_gpu();
                    assert_eq!(&c.target.color[..4], &[255, 0, 0, 255]);
                });
                assert_eq!(
                    call(
                        &mut cpu,
                        &mut kernel,
                        egl_make_current,
                        &[DISPLAY_HANDLE, surface, surface, replacement]
                    ),
                    EGL_TRUE
                );
                SURFACES.with(|s| {
                    let s = s.borrow();
                    assert!(!s.images.contains_key(&SURFACE_HANDLE));
                    assert!(!s.contexts.contains_key(&CONTEXT_HANDLE));
                    assert_eq!(s.images[&surface].window, Some(window));
                });
                with_ctx(|c| {
                    c.clear_color = [0., 1., 0., 1.];
                    c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
                    c.sync_gpu();
                    assert_eq!(&c.target.color[..4], &[0, 255, 0, 255]);
                    assert_eq!(c.gpu_active(), gpu);
                });
                let duplicate = call(
                    &mut cpu,
                    &mut kernel,
                    egl_create_window_surface,
                    &[DISPLAY_HANDLE, CONFIG_HANDLE, window, 0],
                );
                assert_eq!(duplicate, if profile { surface } else { 0 });
            }
        }
    }

    #[test]
    fn egl_recreated_window_keeps_deferred_old_pixels_until_rebind() {
        let _g = guard();
        window_recreation_after_destroy(false);
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn gpu_egl_recreated_window_keeps_deferred_old_pixels_until_rebind() {
        let _g = guard();
        window_recreation_after_destroy(true);
    }

    #[test]
    fn egl_context_creation_and_queries_validate_without_modifying_the_binding() {
        let _g = guard();
        reset_for_test(8, 8);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        write_egl_attributes(&mut cpu, &[(EGL_DEPTH_SIZE, 16)]);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_create_context,
                &[DISPLAY_HANDLE, CONFIG_HANDLE, 0, SCRATCH]
            ),
            0
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_ATTRIBUTE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_create_context,
                &[DISPLAY_HANDLE, CONFIG_HANDLE, 0xdead, 0]
            ),
            0
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_CONTEXT
        );
        cpu.write_mem(SCRATCH, &0xaaaaaaaau32.to_le_bytes())
            .unwrap();
        for (args, error) in [
            (
                [0xdead, CONTEXT_HANDLE, EGL_CONFIG_ID, SCRATCH],
                EGL_BAD_DISPLAY,
            ),
            (
                [DISPLAY_HANDLE, 0xdead, EGL_CONFIG_ID, SCRATCH],
                pocket_gles::EGL_BAD_CONTEXT,
            ),
            (
                [DISPLAY_HANDLE, CONTEXT_HANDLE, 0xdead, SCRATCH],
                pocket_gles::EGL_BAD_ATTRIBUTE,
            ),
            (
                [DISPLAY_HANDLE, CONTEXT_HANDLE, EGL_CONFIG_ID, 0],
                pocket_gles::EGL_BAD_PARAMETER,
            ),
        ] {
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_query_context, &args),
                EGL_FALSE
            );
            assert_eq!(call(&mut cpu, &mut kernel, egl_get_error, &[]), error);
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 0xaaaaaaaa);
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_get_current_context, &[]),
                CONTEXT_HANDLE
            );
        }
        for args in [
            [DISPLAY_HANDLE, 0, SURFACE_HANDLE, CONTEXT_HANDLE],
            [DISPLAY_HANDLE, SURFACE_HANDLE, SURFACE_HANDLE, 0],
            [DISPLAY_HANDLE, SURFACE_HANDLE, 0, CONTEXT_HANDLE],
        ] {
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_make_current, &args),
                EGL_FALSE
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_get_error, &[]),
                pocket_gles::EGL_BAD_MATCH
            );
            assert_eq!(
                call(&mut cpu, &mut kernel, egl_get_current_context, &[]),
                CONTEXT_HANDLE
            );
        }
    }

    #[test]
    fn egl_native_wait_and_service_exports_validate_their_own_abi() {
        let _g = guard();
        reset_for_test(8, 8);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        let counter = kernel.framebuffer.frame_counter;
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_wait_native, &[0]),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_PARAMETER
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_wait_native, &[0x305b]),
            EGL_TRUE
        );
        assert_eq!(kernel.framebuffer.frame_counter, counter);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_surface_attrib,
                &[DISPLAY_HANDLE, SURFACE_HANDLE, 0x3083, 17]
            ),
            EGL_TRUE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_surface_attrib,
                &[DISPLAY_HANDLE, SURFACE_HANDLE, 0xdead, 0]
            ),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_ATTRIBUTE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_swap_interval,
                &[DISPLAY_HANDLE, u32::MAX]
            ),
            EGL_TRUE
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                handler_for("eglSwapIntervalNV").unwrap(),
                &[DISPLAY_HANDLE, 0]
            ),
            EGL_TRUE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_bind_api, &[0x30a0]),
            EGL_TRUE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_bind_api, &[0x30a2]),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_PARAMETER
        );
        assert_eq!(call(&mut cpu, &mut kernel, egl_query_api, &[]), 0x30a0);
        call(&mut cpu, &mut kernel, egl_release_thread, &[]);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_swap_interval,
                &[DISPLAY_HANDLE, 1]
            ),
            EGL_FALSE
        );
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_CONTEXT
        );
    }

    #[test]
    fn choose_config_yields_one_config_and_describes_it_as_rgb565() {
        let _g = guard();
        reset_for_test(64, 64);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        // An EGL_NONE-terminated empty attribute list.
        cpu.write_mem(SCRATCH, &EGL_NONE.to_le_bytes()).unwrap();
        let ok = call(
            &mut cpu,
            &mut kernel,
            egl_choose_config,
            &[DISPLAY_HANDLE, SCRATCH, SCRATCH + 0x10, 1, SCRATCH + 0x20],
        );
        assert_eq!(ok, EGL_TRUE);
        assert_eq!(cpu.read_u32_le(SCRATCH + 0x20).unwrap(), 1);
        let config = cpu.read_u32_le(SCRATCH + 0x10).unwrap();
        assert_eq!(config, CONFIG_HANDLE);

        for (attr, want) in [
            (EGL_RED_SIZE, 5),
            (EGL_GREEN_SIZE, 6),
            (EGL_BLUE_SIZE, 5),
            (EGL_DEPTH_SIZE, 16),
            (EGL_BUFFER_SIZE, 16),
        ] {
            let ok = call(
                &mut cpu,
                &mut kernel,
                egl_get_config_attrib,
                &[DISPLAY_HANDLE, config, attr, SCRATCH + 0x30],
            );
            assert_eq!(ok, EGL_TRUE, "attrib 0x{attr:04x}");
            assert_eq!(
                cpu.read_u32_le(SCRATCH + 0x30).unwrap(),
                want,
                "attrib 0x{attr:04x}"
            );
        }
    }

    #[test]
    fn an_unknown_config_attribute_is_a_bad_attribute_not_a_zero() {
        let _g = guard();
        reset_for_test(64, 64);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let ok = call(
            &mut cpu,
            &mut kernel,
            egl_get_config_attrib,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, 0x9999, SCRATCH],
        );
        assert_eq!(ok, EGL_FALSE);
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_error, &[]),
            pocket_gles::EGL_BAD_ATTRIBUTE
        );
    }

    #[test]
    fn create_window_surface_sizes_the_target_from_the_framebuffer() {
        let _g = guard();
        reset_for_session();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        call(
            &mut cpu,
            &mut kernel,
            egl_initialize,
            &[DISPLAY_HANDLE, 0, 0],
        );
        let context = call(
            &mut cpu,
            &mut kernel,
            egl_create_context,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, 0, 0],
        );
        let (w, h) = (kernel.framebuffer.width, kernel.framebuffer.height);
        let surf = call(
            &mut cpu,
            &mut kernel,
            egl_create_window_surface,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, 0x1234, 0],
        );
        assert_ne!(surf, EGL_NO_SURFACE);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, surf, surf, context]
            ),
            EGL_TRUE
        );
        with_ctx(|c| {
            assert_eq!((c.target.width, c.target.height), (w, h));
            assert_eq!(c.state.viewport, (0, 0, w as i32, h as i32));
        });
    }

    #[cfg(feature = "experimental-gpu-timing")]
    #[test]
    fn console_finish_retries_preserve_the_fence_and_blank_credit() {
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        reset_for_test(kernel.framebuffer.width, kernel.framebuffer.height);
        let t = thunk();
        let key = (
            kernel.current_thread,
            t.thunk_va,
            cpu.read_reg(ArmReg::Sp).unwrap(),
        );
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        };
        let blank = std::time::Instant::now();
        ctx.kernel
            .framebuffer
            .directdraw
            .recent_blank
            .insert(key.0, blank);
        timing::with_profile(Some(timing::Profile::GOFORCE4500), || {
            timing::upload(1024 * 1024);
            let fence = timing::deadline().unwrap();
            assert_eq!(
                gl_finish(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(t.thunk_va)
            );
            assert_eq!(ctx.kernel.framebuffer.directdraw.pending[&key], fence);
            timing::upload(1024);
            assert!(timing::deadline().unwrap() > fence);
            assert!(
                crate::ddraw::wait_once(&mut ctx, |_, _| panic!("repeated submission"))
                    .unwrap()
                    .is_some()
            );
            ctx.kernel.framebuffer.directdraw.pending.insert(key, blank);
            assert_eq!(gl_finish(&mut ctx).unwrap(), VOID);
            assert!(ctx.kernel.framebuffer.directdraw.pending.is_empty());
            assert_eq!(
                ctx.kernel.framebuffer.directdraw.recent_blank[&key.0],
                blank
            );
        });
    }

    #[cfg(feature = "experimental-gpu-timing")]
    #[test]
    fn console_swaps_follow_lcd_phase_without_overriding_frame_limits() {
        use pocket_kernel::framebuffer::DirectDrawTiming;
        let mut clock = DirectDrawTiming::default();
        let start = clock.epoch;
        clock.last_present = Some(start + std::time::Duration::from_millis(2));
        let late = start + std::time::Duration::from_millis(21);
        for profile in [
            None,
            Some(timing::Profile::INTEL2700G),
            Some(timing::Profile::GOFORCE5500),
        ] {
            timing::with_profile(profile, || {
                assert_eq!(window_deadline(timing::sync_timing().1, &clock, late), late)
            });
        }
        timing::with_profile(Some(timing::Profile::GOFORCE4500), || {
            for limit in [None, Some(60)] {
                clock.frame_rate_limit = limit;
                for (ms, ticks) in [(3, 1), (11, 1), (21, 2), (42, 3)] {
                    let ready = start + std::time::Duration::from_millis(ms);
                    assert_eq!(
                        window_deadline(timing::sync_timing().1, &clock, ready),
                        start + DirectDrawTiming::PERIOD * ticks
                    );
                }
            }
            for limit in [0, 10, 15, 20, 30, 45, 120] {
                clock.frame_rate_limit = Some(limit);
                assert_eq!(
                    window_deadline(timing::sync_timing().1, &clock, late),
                    clock.present_deadline(late)
                );
            }
        });
    }

    fn window_swap_timing(gpu: bool) {
        use pocket_kernel::framebuffer::DirectDrawTiming;
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        reset_for_test(kernel.framebuffer.width, kernel.framebuffer.height);
        if gpu {
            set_gpu_renderer(true);
            assert!(with_ctx(|c| c.gpu_active()));
        }
        // First presentation has no artificial startup delay.
        call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, SURFACE_HANDLE],
        );
        let previous = kernel.framebuffer.directdraw.last_present.unwrap();
        let presented = kernel.framebuffer.presentation_stats.completed();
        assert_eq!(presented, 1);
        with_ctx(|c| {
            c.clear_color = [1., 0., 0., 1.];
            c.clear(pocket_gles::GL_COLOR_BUFFER_BIT);
        });
        // Force a future anchor: even a slow CI runner must exercise retry.
        let anchor = std::time::Instant::now() + std::time::Duration::from_millis(5);
        kernel.framebuffer.directdraw.last_present = Some(anchor);
        let before = kernel.framebuffer.resident_cpu().unwrap().pixels.clone();
        let counter = kernel.framebuffer.frame_counter;
        cpu.write_reg(ArmReg::R0, DISPLAY_HANDLE).unwrap();
        cpu.write_reg(ArmReg::R1, SURFACE_HANDLE).unwrap();
        let t = thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        };
        assert_eq!(
            egl_swap_buffers(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(t.thunk_va)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), DISPLAY_HANDLE);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), SURFACE_HANDLE);
        assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, before);
        assert_eq!(ctx.kernel.framebuffer.frame_counter, counter);
        let key = (0, t.thunk_va, ctx.cpu.read_reg(ArmReg::Sp).unwrap());
        assert_eq!(
            ctx.kernel.framebuffer.presentation_stats.completed(),
            presented
        );
        let deadline = ctx.kernel.framebuffer.directdraw.pending[&key];
        assert_eq!(deadline, anchor + DirectDrawTiming::PERIOD);
        // Each retry retains the same deadline and intact arguments.
        loop {
            match egl_swap_buffers(&mut ctx).unwrap() {
                DispatchOutcome::JumpTo(pc) => {
                    assert_eq!(pc, t.thunk_va);
                    assert_eq!(ctx.kernel.framebuffer.directdraw.pending[&key], deadline);
                    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), DISPLAY_HANDLE);
                }
                DispatchOutcome::ReturnedR0(EGL_TRUE) => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(ctx.kernel.framebuffer.directdraw.pending.is_empty());
        assert_eq!(
            ctx.kernel.framebuffer.presentation_stats.completed(),
            presented + 1
        );
        assert!(ctx.kernel.framebuffer.directdraw.last_present.unwrap() >= deadline);
        assert!(ctx.kernel.framebuffer.directdraw.last_present.unwrap() > previous);
        assert_eq!(
            &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
            &[0, 0xf8]
        );
        // Identical frames are still paced; pixel changes cannot be the clock.
        let first = ctx.kernel.framebuffer.directdraw.last_present.unwrap();
        let started = std::time::Instant::now();
        loop {
            match egl_swap_buffers(&mut ctx).unwrap() {
                DispatchOutcome::ReturnedR0(EGL_TRUE) => break,
                DispatchOutcome::JumpTo(pc) => {
                    assert_eq!(pc, t.thunk_va);
                    assert!(started.elapsed() < std::time::Duration::from_secs(2));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(
            ctx.kernel.framebuffer.directdraw.last_present.unwrap()
                >= first + DirectDrawTiming::PERIOD
        );
        assert_eq!(
            ctx.kernel.framebuffer.presentation_stats.completed(),
            presented + 2
        );
        // Resuming a late process does not produce a catch-up burst.
        ctx.kernel.framebuffer.directdraw.last_present =
            Some(std::time::Instant::now() - DirectDrawTiming::PERIOD * 10);
        assert_eq!(
            egl_swap_buffers(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(EGL_TRUE)
        );
        assert_eq!(
            egl_swap_buffers(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(t.thunk_va)
        );
        // Drain this final pending wait before ending the test.
        let started = std::time::Instant::now();
        loop {
            match egl_swap_buffers(&mut ctx).unwrap() {
                DispatchOutcome::ReturnedR0(EGL_TRUE) => break,
                DispatchOutcome::JumpTo(pc) => {
                    assert_eq!(pc, t.thunk_va);
                    assert!(started.elapsed() < std::time::Duration::from_secs(2));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn fps_caps_apply_to_every_internal_resolution_policy() {
        let _g = guard();
        for policy in [1, 2, 3, 4, 5] {
            let mut cpu = fresh_cpu();
            let mut kernel = fresh_kernel();
            reset_for_test(240, 320);
            set_internal_resolution(policy);
            set_gpu_renderer(true);
            assert!(with_ctx(|c| c.gpu_active()));
            with_ctx(|c| c.clear(pocket_gles::GL_COLOR_BUFFER_BIT));
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    egl_swap_buffers,
                    &[DISPLAY_HANDLE, SURFACE_HANDLE]
                ),
                EGL_TRUE
            );
            for fps in [10u32, 15, 20, 30, 45, 60] {
                let anchor = std::time::Instant::now() + std::time::Duration::from_secs(1);
                kernel.framebuffer.directdraw.frame_rate_limit = Some(fps);
                kernel.framebuffer.directdraw.last_present = Some(anchor);
                kernel.framebuffer.directdraw.pending.clear();
                cpu.write_reg(ArmReg::R0, DISPLAY_HANDLE).unwrap();
                cpu.write_reg(ArmReg::R1, SURFACE_HANDLE).unwrap();
                let t = thunk();
                let mut ctx = CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut kernel,
                    thunk: &t,
                };
                assert_eq!(
                    egl_swap_buffers(&mut ctx).unwrap(),
                    DispatchOutcome::JumpTo(t.thunk_va)
                );
                let key = (0, t.thunk_va, ctx.cpu.read_reg(ArmReg::Sp).unwrap());
                assert_eq!(
                    ctx.kernel.framebuffer.directdraw.pending[&key],
                    anchor
                        + std::time::Duration::from_nanos(
                            1_000_000_000u64.div_ceil(u64::from(fps))
                        ),
                    "policy={policy} fps={fps}"
                );
            }
        }
    }

    #[test]
    fn window_swaps_pace_software_and_preserve_retry_arguments() {
        let _g = guard();
        window_swap_timing(false);
    }

    #[test]
    #[ignore = "requires host OpenGL; native swaps use the same modeled LCD clock"]
    fn window_swaps_pace_native_gpu_and_preserve_retry_arguments() {
        let _g = guard();
        window_swap_timing(true);
    }

    #[test]
    fn multisample_window_resize_preserves_the_other_binding() {
        let _g = guard();
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());
        reset_for_session();
        set_driver(GlesDriver::Intel2700G);
        kernel.framebuffer.resize(8, 8);
        call(
            &mut cpu,
            &mut kernel,
            egl_initialize,
            &[DISPLAY_HANDLE, 0, 0],
        );
        let config = egl_config::CONFIG_MSAA_4X;
        let [draw, read] = [1, 2].map(|window| {
            call(
                &mut cpu,
                &mut kernel,
                egl_create_window_surface,
                &[DISPLAY_HANDLE, config, window, 0],
            )
        });
        let context = call(
            &mut cpu,
            &mut kernel,
            egl_create_context,
            &[DISPLAY_HANDLE, config, 0, 0],
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_make_current,
                &[DISPLAY_HANDLE, draw, read, context]
            ),
            EGL_TRUE
        );
        kernel.framebuffer.resize(12, 16);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_swap_buffers,
                &[DISPLAY_HANDLE, read]
            ),
            EGL_TRUE
        );
        let dimensions = |c: &mut Context| (c.target.width, c.target.height, c.sample_count());
        assert_eq!(with_ctx(dimensions), (8, 8, 4));
        assert_eq!(with_read_ctx(dimensions), (12, 16, 4));
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                egl_swap_buffers,
                &[DISPLAY_HANDLE, draw]
            ),
            EGL_TRUE
        );
        assert_eq!(with_ctx(dimensions), (12, 16, 4));
        reset_for_session();
    }

    #[test]
    fn swap_buffers_presents_the_clear_colour_to_the_framebuffer() {
        let _g = guard();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let (w, h) = (kernel.framebuffer.width, kernel.framebuffer.height);
        reset_for_test(w, h);
        let before = kernel.framebuffer.frame_counter;

        // glClearColor(1, 0, 0, 1) in 16.16 fixed point, then clear and
        // swap — the CL profile's only clear-colour entry point.
        call(
            &mut cpu,
            &mut kernel,
            gl_clear_colorx,
            &[
                pocket_gles::fixed::ONE as u32,
                0,
                0,
                pocket_gles::fixed::ONE as u32,
            ],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_clear,
            &[pocket_gles::GL_COLOR_BUFFER_BIT],
        );
        let ok = call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, SURFACE_HANDLE],
        );
        assert_eq!(ok, EGL_TRUE);
        assert!(
            kernel.framebuffer.frame_counter > before,
            "swap must mark the framebuffer dirty"
        );
        // Pure red in RGB565 little-endian is 0xF800.
        assert_eq!(
            &kernel.framebuffer.resident_cpu().unwrap().pixels[0..2],
            &[0x00, 0xF8],
            "framebuffer should hold red"
        );
    }

    #[test]
    fn a_fixed_point_triangle_lands_in_the_framebuffer() {
        let _g = guard();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let (w, h) = (kernel.framebuffer.width, kernel.framebuffer.height);
        reset_for_test(w, h);

        // A GL_FIXED vertex array covering most of the viewport,
        // counter-clockwise so a default front-face setting keeps it.
        let verts: [f32; 9] = [
            -0.9, -0.9, 0.0, //
            0.9, -0.9, 0.0, //
            0.0, 0.9, 0.0,
        ];
        let bytes: Vec<u8> = verts
            .iter()
            .flat_map(|v| pocket_gles::fixed::from_f32(*v).to_le_bytes())
            .collect();
        cpu.write_mem(SCRATCH, &bytes).unwrap();

        call(&mut cpu, &mut kernel, gl_clear_colorx, &[0, 0, 0, 0]);
        call(
            &mut cpu,
            &mut kernel,
            gl_clear,
            &[pocket_gles::GL_COLOR_BUFFER_BIT],
        );
        // glColor4x(0, 1, 0, 1) — green.
        call(
            &mut cpu,
            &mut kernel,
            gl_color4x,
            &[
                0,
                pocket_gles::fixed::ONE as u32,
                0,
                pocket_gles::fixed::ONE as u32,
            ],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_enable_client_state,
            &[pocket_gles::GL_VERTEX_ARRAY],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_vertex_pointer,
            &[3, pocket_gles::GL_FIXED, 0, SCRATCH],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_draw_arrays,
            &[pocket_gles::GL_TRIANGLES, 0, 3],
        );
        call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, SURFACE_HANDLE],
        );

        // The triangle's centroid is at the middle of the screen.
        let mid = ((h / 2) * w + w / 2) as usize * 2;
        let px = u16::from_le_bytes([
            kernel.framebuffer.resident_cpu().unwrap().pixels[mid],
            kernel.framebuffer.resident_cpu().unwrap().pixels[mid + 1],
        ]);
        assert_eq!(px, 0x07E0, "centre pixel should be pure green in RGB565");
        // A corner is outside the triangle and must stay cleared.
        assert_eq!(
            u16::from_le_bytes([
                kernel.framebuffer.resident_cpu().unwrap().pixels[0],
                kernel.framebuffer.resident_cpu().unwrap().pixels[1]
            ]),
            0,
            "corner should still be black"
        );
    }

    #[test]
    fn capability_vectors_fill_both_words_and_keep_following_memory_intact() {
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for pname in [0x0d3a, 0x0b12, 0x0b22, 0x846d, 0x846e] {
            cpu.write_mem(SCRATCH, &[0xa5; 16]).unwrap();
            call(&mut cpu, &mut kernel, gl_get_integerv, &[pname, SCRATCH]);
            assert!(cpu.read_u32_le(SCRATCH).unwrap() > 0);
            assert!(cpu.read_u32_le(SCRATCH + 4).unwrap() > 0);
            assert_eq!(cpu.read_u32_le(SCRATCH + 8).unwrap(), 0xa5a5a5a5);
            cpu.write_mem(SCRATCH, &[0xa5; 16]).unwrap();
            call(&mut cpu, &mut kernel, gl_get_floatv, &[pname, SCRATCH]);
            assert!(f32::from_bits(cpu.read_u32_le(SCRATCH).unwrap()) > 0.);
            assert!(f32::from_bits(cpu.read_u32_le(SCRATCH + 4).unwrap()) > 0.);
            assert_eq!(cpu.read_u32_le(SCRATCH + 8).unwrap(), 0xa5a5a5a5);
        }
        for (pname, value) in [
            (0x8b9a, pocket_gles::GL_UNSIGNED_BYTE),
            (0x8b9b, pocket_gles::GL_RGBA),
        ] {
            call(&mut cpu, &mut kernel, gl_get_integerv, &[pname, SCRATCH]);
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), value);
        }
    }

    #[test]
    fn profile_string_follows_the_calling_library() {
        let _guard = guard();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(SCRATCH, b"glGetString\0").unwrap();
        for (module, address) in [
            (pocket_kernel::GLES_CM_MODULE_HANDLE, 0x1234),
            (pocket_kernel::GLES_CL_MODULE_HANDLE, 0x2345),
        ] {
            kernel
                .dynamic_exports
                .entry(module)
                .or_default()
                .insert("glGetString".into(), address);
        }
        for (dll, profile) in [
            ("libGLES_CM.dll", "CM"),
            ("libgles_cl", "CL"),
            ("libgles_cm", "CM"),
        ] {
            let mut t = thunk();
            t.dll = dll.into();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &t,
            };
            ctx.cpu.write_reg(ArmReg::R0, SCRATCH).unwrap();
            let expected = if profile == "CM" { 0x1234 } else { 0x2345 };
            assert!(
                matches!(egl_get_proc_address(&mut ctx).unwrap(),DispatchOutcome::ReturnedR0(ptr) if ptr==expected)
            );
            ctx.cpu
                .write_reg(ArmReg::R0, pocket_gles::GL_VERSION)
                .unwrap();
            let DispatchOutcome::ReturnedR0(ptr) = gl_get_string(&mut ctx).unwrap() else {
                panic!()
            };
            assert_eq!(
                cpu.read_mem(ptr, 17).unwrap(),
                format!("OpenGL ES-{profile} 1.1\0").as_bytes()
            );
        }
    }

    #[test]
    fn cold_image_faults_escape_draws_matrix_uploads_and_egl_lists() {
        let _guard = guard();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let addr = 0x6000_0000;
        crate::guest_memory::map_unfunded_page(&mut cpu, addr);
        with_ctx(|c| {
            c.set_vertex_pointer(3, pocket_gles::GL_FLOAT, 0, addr);
            c.set_client_state(pocket_gles::GL_VERTEX_ARRAY, true);
        });
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk(),
        };
        ctx.cpu
            .write_reg(ArmReg::R0, pocket_gles::GL_TRIANGLES)
            .unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, 3).unwrap();
        let fault = |error| matches!(error, KernelError::Cpu(pocket_cpu::CpuError::ImageOutOfMemory { va }) if va == addr);
        assert!(gl_draw_arrays(&mut ctx).is_err_and(fault));
        ctx.cpu.write_reg(ArmReg::R1, 3).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, GL_UNSIGNED_BYTE).unwrap();
        ctx.cpu.write_reg(ArmReg::R3, addr).unwrap();
        assert!(gl_draw_elements(&mut ctx).is_err_and(fault));
        assert!(read_matrix(ctx.cpu, addr, f32::from_bits).is_err_and(fault));
        assert!(egl_config::read_pairs(&mut ctx, addr).is_err_and(fault));
    }

    #[test]
    fn get_string_hands_back_a_stable_guest_pointer() {
        let _g = guard();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let first = call(
            &mut cpu,
            &mut kernel,
            gl_get_string,
            &[pocket_gles::GL_VERSION],
        );
        assert_ne!(first, 0);
        let again = call(
            &mut cpu,
            &mut kernel,
            gl_get_string,
            &[pocket_gles::GL_VERSION],
        );
        assert_eq!(first, again, "the pointer must not move between calls");
        let bytes = cpu.read_mem(first, 17).unwrap();
        let text = String::from_utf8_lossy(&bytes[..16]).to_string();
        assert_eq!(text, "OpenGL ES-CL 1.1");
        assert_eq!(bytes[16], 0, "must be NUL-terminated");
    }

    #[test]
    fn extensions_advertise_core_texture_env_combine_alias() {
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let pointer = call(
            &mut cpu,
            &mut kernel,
            gl_get_string,
            &[pocket_gles::GL_EXTENSIONS],
        );
        let extensions = kernel
            .gles_strings
            .iter()
            .find_map(|(text, &address)| (address == pointer).then_some(text))
            .unwrap();
        assert!(extensions
            .split_ascii_whitespace()
            .any(|name| name == "GL_ARB_texture_env_combine"));
    }

    #[cfg(feature = "experimental-gpu-timing")]
    #[test]
    fn profiled_graphics_identity_is_scoped_to_the_running_game() {
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        for (profile, vendor, name, version) in [
            (
                timing::Profile::INTEL2700G,
                "Intel(r) Corporation",
                "Intel(r) 2700G Multimedia Accelerator",
                "OpenGL ES-CL 1.0",
            ),
            (
                timing::Profile::GOFORCE5500,
                "NVIDIA",
                "NVIDIA GoForce 5500",
                "OpenGL ES-CM 1.0",
            ),
            (
                timing::Profile::GOFORCE4500,
                "NVIDIA",
                "NVIDIA GoForce 4500",
                "OpenGL ES-CL 1.1",
            ),
        ] {
            timing::with_profile(Some(profile), || {
                for (key, text) in [
                    (pocket_gles::GL_VENDOR, vendor),
                    (pocket_gles::GL_RENDERER, name),
                    (pocket_gles::GL_VERSION, version),
                ] {
                    let ptr = call(&mut cpu, &mut kernel, gl_get_string, &[key]);
                    assert_eq!(kernel.gles_strings.get(text), Some(&ptr));
                    assert_eq!(
                        cpu.read_mem(ptr, text.len() as u32 + 1).unwrap(),
                        [text.as_bytes(), &[0]].concat()
                    );
                }
                timing::with_profile(None, || assert!(profile_adapter().is_none()));
                assert_eq!(profile_adapter().unwrap().name, name);
            });
            assert!(profile_adapter().is_none());
        }
        timing::with_profile(Some(timing::Profile::GOFORCE4500), || {
            let mut import = thunk();
            import.dll = "libGLES_CM.dll".into();
            cpu.write_reg(ArmReg::R0, pocket_gles::GL_VERSION).unwrap();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &import,
            };
            let DispatchOutcome::ReturnedR0(ptr) = gl_get_string(&mut ctx).unwrap() else {
                panic!("glGetString did not return");
            };
            assert_eq!(kernel.gles_strings.get("OpenGL ES-CM 1.1"), Some(&ptr));
        });
    }

    #[test]
    fn renderer_reports_software_when_no_gpu_is_active() {
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let pointer = call(
            &mut cpu,
            &mut kernel,
            gl_get_string,
            &[pocket_gles::GL_RENDERER],
        );
        assert_ne!(pointer, 0);
        assert_eq!(
            cpu.read_mem(pointer, b"PocketHLE Software Rasterizer\0".len() as u32)
                .unwrap(),
            b"PocketHLE Software Rasterizer\0".to_vec()
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                gl_get_string,
                &[pocket_gles::GL_RENDERER]
            ),
            pointer
        );
        assert!(!with_ctx(|c| c.gpu_active()));
    }

    #[test]
    fn gen_textures_writes_distinct_non_zero_names() {
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        call(&mut cpu, &mut kernel, gl_gen_textures, &[3, SCRATCH]);
        let names: Vec<u32> = (0..3)
            .map(|i| cpu.read_u32_le(SCRATCH + i * 4).unwrap())
            .collect();
        assert!(names.iter().all(|&n| n != 0), "0 is not a texture name");
        assert_eq!(
            names.iter().collect::<std::collections::HashSet<_>>().len(),
            3,
            "names must be distinct"
        );
    }

    #[test]
    fn a_fixed_point_matrix_is_read_without_transposing() {
        let _g = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        // Column-major translate(2, 3, 4): the translation sits in the
        // last column, i.e. elements 12..15.
        let mut m = [0f32; 16];
        m[0] = 1.0;
        m[5] = 1.0;
        m[10] = 1.0;
        m[15] = 1.0;
        m[12] = 2.0;
        m[13] = 3.0;
        m[14] = 4.0;
        let bytes: Vec<u8> = m
            .iter()
            .flat_map(|v| pocket_gles::fixed::from_f32(*v).to_le_bytes())
            .collect();
        cpu.write_mem(SCRATCH, &bytes).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            gl_matrix_mode,
            &[pocket_gles::GL_MODELVIEW],
        );
        call(&mut cpu, &mut kernel, gl_load_matrixx, &[SCRATCH]);
        with_ctx(|c| {
            let cur = c.modelview.current();
            assert_eq!((cur[12], cur[13], cur[14]), (2.0, 3.0, 4.0));
        });
    }

    #[test]
    fn x51v_common_lite_contract_without_gpu_timing() {
        let _g = guard();
        reset_for_test(64, 64);
        set_driver(GlesDriver::Intel2700G);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        for (key, expected) in [
            (pocket_gles::GL_VENDOR, "Intel(r) Corporation"),
            (
                pocket_gles::GL_RENDERER,
                "Intel(r) 2700G Multimedia Accelerator",
            ),
            (pocket_gles::GL_VERSION, "OpenGL ES-CL 1.0"),
            (
                pocket_gles::GL_EXTENSIONS,
                concat!(
                    "GL_OES_byte_coordinates GL_OES_compressed_paletted_texture ",
                    "GL_OES_fixed_point GL_OES_read_format GL_IMG_texture_compression_pvrtc ",
                    "GL_IMG_texture_env_enhanced_fixed_function"
                ),
            ),
        ] {
            let ptr = call(&mut cpu, &mut kernel, gl_get_string, &[key]);
            assert_eq!(kernel.gles_strings.get(expected), Some(&ptr));
        }
        assert_eq!(egl_version(), (0, "1.0 build 1"));
        for (key, expected) in [
            (EGL_VENDOR, "Imagination Technologies"),
            (EGL_EXTENSIONS, "EGL_IMG_power_management"),
        ] {
            let ptr = call(
                &mut cpu,
                &mut kernel,
                egl_query_string,
                &[DISPLAY_HANDLE, key],
            );
            assert_eq!(kernel.gles_strings.get(expected), Some(&ptr));
        }
        cpu.write_mem(SCRATCH, b"glActiveTexture\0").unwrap();
        assert_eq!(
            call(&mut cpu, &mut kernel, egl_get_proc_address, &[SCRATCH]),
            0
        );
        for (key, values) in [
            (0xd33, vec![2048]),
            (0x80e8, vec![65536]),
            (0x80e9, vec![65536]),
            (0xd3a, vec![1024, 1024]),
            (0xd50, vec![3]),
            (0xd36, vec![16]),
            (0xd38, vec![2]),
            (0xd39, vec![2]),
            (0xb12, vec![1, 1]),
            (0xb22, vec![1, 1]),
            (0x846d, vec![1, 32]),
            (0x846e, vec![1, 32]),
            (
                0x86a3,
                (0x8b90..=0x8b99)
                    .chain([0x8c01, 0x8c03, 0x8c00, 0x8c02])
                    .collect(),
            ),
        ] {
            call(&mut cpu, &mut kernel, gl_get_integerv, &[key, SCRATCH]);
            for (i, v) in values.into_iter().enumerate() {
                assert_eq!(
                    cpu.read_u32_le(SCRATCH + i as u32 * 4).unwrap(),
                    v,
                    "{key:#x}"
                );
            }
        }
        assert_eq!(with_ctx(|c| c.take_error()), pocket_gles::GL_NO_ERROR);
        for key in [pocket_gles::GL_MAX_TEXTURE_LOD_BIAS_EXT, 0x8871, 0x8872] {
            call(&mut cpu, &mut kernel, gl_get_integerv, &[key, SCRATCH]);
            assert_eq!(with_ctx(|c| c.take_error()), pocket_gles::GL_INVALID_ENUM);
        }
        call(&mut cpu, &mut kernel, gl_matrix_mode, &[0x88c0]);
        assert_eq!(with_ctx(|c| c.take_error()), pocket_gles::GL_INVALID_ENUM);
        reset_for_session();
    }

    #[test]
    fn intel2700g_profile_queries_and_session_reset_do_not_leak() {
        let _g = guard();
        reset_for_test(64, 64);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        set_driver(GlesDriver::Intel2700G);
        call(
            &mut cpu,
            &mut kernel,
            gl_polygon_offsetx,
            &[0xfe000000, 0xfe000000],
        );
        with_ctx(|c| assert_eq!(c.state.polygon_offset_parameters(), (0., -512.)));
        for (raw, expected) in [
            (0x7fffffffu32, 32767.),
            (0x8000ffff, -32768.),
            (0xffffc000, -1.),
        ] {
            call(&mut cpu, &mut kernel, gl_polygon_offsetx, &[0x10000, raw]);
            with_ctx(|c| assert_eq!(c.state.polygon_offset_parameters(), (0., expected)));
        }

        call(
            &mut cpu,
            &mut kernel,
            gl_get_integerv,
            &[pocket_gles::GL_DEPTH_BITS, SCRATCH],
        );
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 24);
        call(
            &mut cpu,
            &mut kernel,
            egl_get_config_attrib,
            &[DISPLAY_HANDLE, CONFIG_HANDLE, EGL_DEPTH_SIZE, SCRATCH],
        );
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 24);
        reset_for_test(64, 64);
        call(
            &mut cpu,
            &mut kernel,
            gl_polygon_offsetx,
            &[0xfe000000, 0xfe000000],
        );
        with_ctx(|c| assert_eq!(c.state.polygon_offset_parameters(), (-512., -512.)));
        call(
            &mut cpu,
            &mut kernel,
            gl_get_integerv,
            &[pocket_gles::GL_DEPTH_BITS, SCRATCH],
        );
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 16);
    }

    #[test]
    fn glgetintegerv_answers_the_queries_a_renderer_branches_on() {
        let _g = guard();
        reset_for_test(64, 64);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (pname, want) in [
            (pocket_gles::GL_MAX_TEXTURE_SIZE, 1024u32),
            (pocket_gles::GL_MAX_TEXTURE_UNITS, 4u32),
            (pocket_gles::GL_DEPTH_BITS, 16),
            (pocket_gles::GL_NUM_COMPRESSED_TEXTURE_FORMATS, 21u32),
        ] {
            call(&mut cpu, &mut kernel, gl_get_integerv, &[pname, SCRATCH]);
            assert_eq!(
                cpu.read_u32_le(SCRATCH).unwrap(),
                want,
                "pname 0x{pname:04x}"
            );
        }
        // GL_VIEWPORT writes four values.
        call(&mut cpu, &mut kernel, gl_viewport, &[0, 0, 240u32, 320u32]);
        call(
            &mut cpu,
            &mut kernel,
            gl_get_integerv,
            &[pocket_gles::GL_VIEWPORT, SCRATCH],
        );
        assert_eq!(cpu.read_u32_le(SCRATCH + 8).unwrap(), 240);
        assert_eq!(cpu.read_u32_le(SCRATCH + 12).unwrap(), 320);
    }

    #[test]
    fn fogx_takes_the_mode_as_an_enum_not_as_fixed_point() {
        let _g = guard();
        reset_for_test(320, 240);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());

        // Xtrakt calls glFogx(GL_FOG_MODE, GL_LINEAR) during start-up.
        // 16.16-decoding the enum gives 9729/65536 = 0.148453, which
        // `set_fog` rejects — and the stray GL_INVALID_ENUM then fails
        // the game's next `glGetError`, its VBO capability probe.
        call(
            &mut cpu,
            &mut kernel,
            gl_fogx,
            &[pocket_gles::GL_FOG_MODE, pocket_gles::GL_LINEAR],
        );
        with_ctx(|c| {
            assert_eq!(c.take_error(), pocket_gles::GL_NO_ERROR);
            assert_eq!(c.state.fog_mode, pocket_gles::raster::FogMode::Linear);
        });

        // The scalar parameters really are fixed-point.
        call(
            &mut cpu,
            &mut kernel,
            gl_fogx,
            &[pocket_gles::GL_FOG_END, 0x0002_0000],
        );
        with_ctx(|c| {
            assert_eq!(c.take_error(), pocket_gles::GL_NO_ERROR);
            assert_eq!(c.state.fog_end, 2.0);
        });
    }

    #[test]
    fn fogf_takes_the_mode_as_a_float_encoded_enum() {
        let _g = guard();
        reset_for_test(320, 240);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());

        // The Common profile spells the same enum as a float, so the
        // fixed-point exception must not leak into `glFogf`.
        call(
            &mut cpu,
            &mut kernel,
            gl_fogf,
            &[
                pocket_gles::GL_FOG_MODE,
                (pocket_gles::GL_EXP2 as f32).to_bits(),
            ],
        );
        with_ctx(|c| {
            assert_eq!(c.take_error(), pocket_gles::GL_NO_ERROR);
            assert_eq!(c.state.fog_mode, pocket_gles::raster::FogMode::Exp2);
        });
    }

    #[test]
    fn fogxv_reads_the_mode_as_an_enum_and_the_colour_as_fixed_point() {
        let _g = guard();
        reset_for_test(320, 240);
        let (mut cpu, mut kernel) = (fresh_cpu(), fresh_kernel());

        cpu.write_mem(SCRATCH, &pocket_gles::GL_EXP.to_le_bytes())
            .unwrap();
        call(
            &mut cpu,
            &mut kernel,
            gl_fogxv,
            &[pocket_gles::GL_FOG_MODE, SCRATCH],
        );
        with_ctx(|c| {
            assert_eq!(c.take_error(), pocket_gles::GL_NO_ERROR);
            assert_eq!(c.state.fog_mode, pocket_gles::raster::FogMode::Exp);
        });

        for (i, v) in [0x0001_0000u32, 0, 0x0000_8000, 0x0001_0000]
            .iter()
            .enumerate()
        {
            cpu.write_mem(SCRATCH + i as u32 * 4, &v.to_le_bytes())
                .unwrap();
        }
        call(
            &mut cpu,
            &mut kernel,
            gl_fogxv,
            &[pocket_gles::GL_FOG_COLOR, SCRATCH],
        );
        with_ctx(|c| assert_eq!(c.state.fog_color, [1.0, 0.0, 0.5, 1.0]));
    }

    #[test]
    fn standalone_egl_exports_use_the_shared_handlers() {
        let d = WinCeDispatcher::new();
        let names: std::collections::HashSet<_> = d
            .registered_iter()
            .filter(|(dll, _)| *dll == "libegl.dll")
            .map(|(_, name)| name.to_string())
            .collect();
        for name in EGL_NAMED_EXPORTS {
            assert!(names.contains(*name), "missing EGL export: {name}");
            assert!(handler_for(name).is_some());
        }
        assert!(!names.contains("glDrawElements"));
        assert!(!names.contains("ord:29"));
        assert_eq!(
            pocket_kernel::guest_3d_module("\\Windows\\libEGL.dll"),
            Some(pocket_kernel::EGL_MODULE_HANDLE)
        );
    }

    #[test]
    fn load_library_and_get_module_handle_agree_on_the_gles_handle() {
        // The dynamic-export table is keyed by these handles, so a
        // mismatch would make every `GetProcAddress` return null.
        assert_eq!(
            pocket_kernel::guest_3d_module("\\Windows\\libGLES_CL.dll"),
            Some(pocket_kernel::GLES_CL_MODULE_HANDLE)
        );
        assert_eq!(
            pocket_kernel::guest_3d_module("libgles_cm"),
            Some(pocket_kernel::GLES_CM_MODULE_HANDLE)
        );
        assert_eq!(pocket_kernel::guest_3d_module("gx.dll"), None);
    }

    /// Call of Duty 2 opens GAPI for its key mapping but renders only
    /// through EGL, so the synthetic framebuffer is mapped and stays
    /// zero-filled. `eglSwapBuffers` has to push the presented pixels
    /// into that mapping, otherwise the end-of-slice GAPI readback sees
    /// a difference, copies the zeros back and blanks every frame.
    #[test]
    fn swap_buffers_pushes_pixels_into_a_mapped_gapi_framebuffer() {
        let _g = guard();
        reset_for_test(240, 320);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let (w, h) = (kernel.framebuffer.width, kernel.framebuffer.height);
        cpu.map_region(
            pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE,
            kernel.framebuffer.resident_cpu().unwrap().pixels.len() as u32,
            Prot::READ | Prot::WRITE,
        )
        .unwrap();
        kernel.fb_mapped = true;

        // Paint the render target a colour that is not the zero-fill.
        with_ctx(|c| {
            c.target.resize(w, h);
            for px in c.target.color.chunks_exact_mut(4) {
                px.copy_from_slice(&[0xff, 0x00, 0x00, 0xff]);
            }
        });
        call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, SURFACE_HANDLE],
        );

        let presented = kernel.framebuffer.resident_cpu().unwrap().pixels.clone();
        assert!(
            presented.iter().any(|&b| b != 0),
            "swap should have presented non-black pixels"
        );
        let guest = cpu
            .read_mem(
                pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE,
                presented.len() as u32,
            )
            .unwrap();
        assert_eq!(
            guest, presented,
            "the guest GAPI mapping must match what was presented"
        );
    }
    #[test]
    #[ignore = "requires host OpenGL; exercises guest GLES and presentation"]
    fn gpu_guest_draw_readpixels_gapi_and_parent_resume() {
        let _lock = guard();
        reset_for_test(32, 32);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        kernel.framebuffer.resize(32, 32);
        cpu.map_region(
            pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE,
            kernel.framebuffer.resident_cpu().unwrap().pixels.len() as u32,
            Prot::READ | Prot::WRITE,
        )
        .unwrap();
        kernel.fb_mapped = true;
        set_gpu_renderer(true);
        assert!(with_ctx(|c| c.gpu_active()));
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let renderer = call(
            &mut cpu,
            &mut kernel,
            gl_get_string,
            &[pocket_gles::GL_RENDERER],
        );
        assert_ne!(renderer, 0);
        let mut expected_renderer = with_ctx(|c| c.renderer_name().as_bytes().to_vec());
        expected_renderer.push(0);
        assert_eq!(
            cpu.read_mem(renderer, expected_renderer.len() as u32)
                .unwrap(),
            expected_renderer
        );

        let vertices: [f32; 9] = [-0.9, -0.9, 0., 0.9, -0.9, 0., 0., 0.9, 0.];
        let bytes: Vec<u8> = vertices.iter().flat_map(|v| v.to_le_bytes()).collect();
        cpu.write_mem(SCRATCH, &bytes).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            gl_vertex_pointer,
            &[3, pocket_gles::GL_FLOAT, 0, SCRATCH],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_enable_client_state,
            &[pocket_gles::GL_VERTEX_ARRAY],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_clear,
            &[pocket_gles::GL_COLOR_BUFFER_BIT | pocket_gles::GL_DEPTH_BUFFER_BIT],
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_draw_arrays,
            &[pocket_gles::GL_TRIANGLES, 0, 3],
        );
        call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, SURFACE_HANDLE],
        );
        let pixel = ((16 * 32 + 16) * 2) as usize;
        assert_eq!(
            &kernel.framebuffer.resident_cpu().unwrap().pixels[pixel..pixel + 2],
            &[255, 255]
        );
        assert_eq!(
            cpu.read_mem(
                pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE,
                kernel.framebuffer.resident_cpu().unwrap().pixels.len() as u32
            )
            .unwrap(),
            kernel.framebuffer.resident_cpu().unwrap().pixels
        );
        call(
            &mut cpu,
            &mut kernel,
            gl_read_pixels,
            &[
                16,
                16,
                1,
                1,
                pocket_gles::GL_RGBA,
                pocket_gles::GL_UNSIGNED_BYTE,
                SCRATCH + 256,
            ],
        );
        assert_eq!(cpu.read_mem(SCRATCH + 256, 4).unwrap(), [255; 4]);
        with_ctx(|c| c.bind_texture(pocket_gles::GL_TEXTURE_2D, 3));
        call(
            &mut cpu,
            &mut kernel,
            gl_copy_tex_image_2d,
            &[
                pocket_gles::GL_TEXTURE_2D,
                0,
                pocket_gles::GL_RGB,
                16,
                16,
                1,
                1,
                0,
            ],
        );
        with_ctx(|c| assert_eq!(c.textures[&3].rgba, [255; 4]));
        let parent = suspend();
        set_gpu_renderer(true);
        assert!(with_ctx(|c| c.gpu_active()));
        release_gpu();
        resume(parent);
        with_ctx(|c| c.current_color = [1., 0., 0., 1.]);
        call(
            &mut cpu,
            &mut kernel,
            gl_draw_arrays,
            &[pocket_gles::GL_TRIANGLES, 0, 3],
        );
        call(
            &mut cpu,
            &mut kernel,
            egl_swap_buffers,
            &[DISPLAY_HANDLE, SURFACE_HANDLE],
        );
        assert_eq!(
            &kernel.framebuffer.resident_cpu().unwrap().pixels[pixel..pixel + 2],
            &[0, 248]
        );
        call(&mut cpu, &mut kernel, egl_terminate, &[DISPLAY_HANDLE]);
        // EGL 1.1 retains current resources until the next valid unbind.
        assert!(with_ctx(|c| c.gpu_active()));
        call(
            &mut cpu,
            &mut kernel,
            egl_make_current,
            &[DISPLAY_HANDLE, 0, 0, 0],
        );
        assert!(!with_ctx(|c| c.gpu_active()));
        call(
            &mut cpu,
            &mut kernel,
            egl_initialize,
            &[DISPLAY_HANDLE, 0, 0],
        );
        assert!(with_ctx(|c| c.gpu_active()));
        release_gpu();
        reset_for_session();
    }
    #[test]
    fn es11_core_additions_are_registered_by_name_without_replacing_vendor_ordinals() {
        let d = WinCeDispatcher::new();
        for name in [
            "glClipPlanef",
            "glClipPlanex",
            "glColor4ub",
            "glGetBooleanv",
            "glGetBufferParameteriv",
            "glGetClipPlanef",
            "glGetClipPlanex",
            "glGetFixedv",
            "glGetPointerv",
            "glGetTexEnvfv",
            "glGetTexEnviv",
            "glGetTexEnvxv",
            "glGetTexParameterfv",
            "glGetTexParameteriv",
            "glGetTexParameterxv",
            "glIsBuffer",
            "glIsEnabled",
            "glIsTexture",
            "glPointParameterf",
            "glPointParameterfv",
            "glPointParameterx",
            "glPointParameterxv",
            "glTexEnvi",
            "glTexEnviv",
            "glTexParameterfv",
            "glTexParameteriv",
            "glTexParameterxv",
        ] {
            assert!(handler_for(name).is_some(), "{name}");
            assert!(EXTRA_NAMED_EXPORTS.contains(&name), "{name}");
            for dll in ["libgles_cm.dll", "libgles_cl.dll"] {
                assert!(
                    d.registered_iter()
                        .any(|(library, symbol)| library == dll && symbol == name),
                    "{dll}!{name}"
                );
            }
        }
    }
}

/// Deferred kernel image adapter; not active in the main framebuffer yet.
pub mod deferred_frame;

/// Host-only density floor for Gizmondo CPU/media frames. Keep actual texture storage and
/// guest coordinates unchanged; frontend fitting applies the same downscale as GLES.
pub fn gizmondo_presentation_size(policy: u8, logical: [u32; 2], texture: [u32; 2]) -> [u32; 2] {
    let scale = pocket_gles::gpu::render_scale_for(policy, logical[0], logical[1]);
    [
        texture[0].max(logical[0] * scale),
        texture[1].max(logical[1] * scale),
    ]
}

#[cfg(test)]
mod presentation_density_tests {
    use super::gizmondo_presentation_size;
    #[test]
    fn gizmondo_cpu_density_matches_gles_without_resizing_storage() {
        for policy in 1..=7 {
            for logical in [[320, 240], [240, 320], [640, 480]] {
                let scale = pocket_gles::gpu::render_scale_for(policy, logical[0], logical[1]);
                let dense = logical.map(|n| n * scale);
                assert_eq!(gizmondo_presentation_size(policy, logical, logical), dense);
                assert_eq!(gizmondo_presentation_size(policy, logical, dense), dense);
            }
        }
        assert_eq!(
            gizmondo_presentation_size(3, [320, 240], [1280, 960]),
            [1280, 960]
        );
        assert_eq!(
            gizmondo_presentation_size(7, [2560, 1440], [2560, 1440]),
            [2560, 1440]
        );
    }
}
