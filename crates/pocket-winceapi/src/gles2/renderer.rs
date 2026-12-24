//! Native GLES calls and bounded copies from the guest address space.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr, CString};

use pocket_gles::gpu::{
    configured_shared_context_source, ProgrammableFrameExport, ProgrammableHost,
    SharedContextSource, SharedFrame,
};

use pocket_gles::GL_TEXTURE0;

use super::{error, CallCtx, Result};

mod guest_io;
mod names;
use guest_io::GlIo;
use names::{Kind, ObjectNames};

const FRAMEBUFFER: u32 = 0x8d40;
const RENDERBUFFER: u32 = 0x8d41;
const TEXTURE_2D: u32 = 0x0de1;
const RGBA: u32 = 0x1908;
const UNSIGNED_BYTE: u32 = 0x1401;
const ARRAY_BUFFER: u32 = 0x8892;
const ELEMENT_BUFFER: u32 = 0x8893;
const MAX_TRANSFER: usize = 64 * 1024 * 1024;

macro_rules! invoke {
    ($renderer:expr, $name:expr, ($($arg:expr => $ty:ty),* $(,)?), $ret:ty) => {{
        let function: unsafe extern "system" fn($($ty),*) -> $ret =
            unsafe { std::mem::transmute($renderer.symbol($name)?) };
        unsafe { function($($arg),*) }
    }};
}

mod checkpoint;
mod object_calls;
mod query_calls;
mod shader_calls;
mod texture_calls;
mod vertex_calls;

mod retained;
mod textures;
mod uniforms;
use uniforms::UniformLocations;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct ClientAttribute {
    address: u32,
    size: i32,
    kind: u32,
    normalized: u8,
    stride: i32,
    bytes_per_vertex: usize,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CompiledShader {
    kind: u32,
    source: Vec<u8>,
}

#[derive(Default)]
struct StagedBuffer {
    name: u32,
    uploaded: Vec<u8>,
}

/// One contiguous upload minimizes both bytes and GL calls for a reused buffer.
fn changed_range(previous: &[u8], current: &[u8]) -> Option<std::ops::Range<usize>> {
    let previous = &previous[..current.len()];
    let start = previous.iter().zip(current).position(|(a, b)| a != b)?;
    let end = previous.iter().zip(current).rposition(|(a, b)| a != b)? + 1;
    Some(start..end)
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ContextSnapshot {
    width: u32,
    height: u32,
    scale: u32,
    native: checkpoint::NativeCheckpoint,
}

impl ContextSnapshot {
    pub(super) fn restore(self, resolution_policy: u8) -> std::result::Result<Renderer, String> {
        let mut renderer = Renderer::new(self.width, self.height, resolution_policy)
            .map_err(|error| error.to_string())?;
        if renderer.scale != self.scale {
            return Err("host cannot restore the saved GLES2 surface scale".into());
        }
        self.native.restore(&mut renderer)?;
        Ok(renderer)
    }
}

pub(super) struct Renderer {
    host: ProgrammableHost,
    edits: Option<Box<textures::Textures>>,
    symbols: HashMap<String, *const c_void>,
    width: u32,
    height: u32,
    default_fbo: u32,
    scale: u32,
    viewport: [i32; 4],
    scissor: [i32; 4],
    logical_fbo: u32,
    logical_color: u32,
    blit: &'static str,
    logical_readback: Vec<u8>,
    window_color: u32,
    window_depth_stencil: u32,
    framebuffer: u32,
    array: u32,
    elements: u32,
    client_indices: StagedBuffer,
    client_vertices: HashMap<u32, StagedBuffer>,
    guest_buffers: HashSet<u32>,
    index_data: HashMap<u32, Vec<u8>>,
    client_attributes: BTreeMap<u32, ClientAttribute>,
    enabled_attributes: HashSet<u32>,
    attribute_zero: [f32; 4],
    max_attributes: u32,
    active_texture: u32,
    texture_units: u32,
    configured_attributes: HashSet<u32>,
    unpack: usize,
    pack: usize,
    guest_error: u32,
    texture_levels: HashMap<(u32, u32, i32), checkpoint::Level>,
    retained: retained::RetainedImages,
    names: Option<Box<ObjectNames>>,
    native_compressed_formats: Vec<i32>,
    guest_textures: HashSet<u32>,
    guest_renderbuffers: HashSet<u32>,
    guest_framebuffers: HashSet<u32>,
    desktop_shader_sources: HashMap<u32, Vec<u8>>,
    compiled_shaders: HashMap<u32, CompiledShader>,
    linked_programs: HashMap<u32, Vec<CompiledShader>>,
    attribute_bindings: HashMap<u32, BTreeMap<Vec<u8>, u32>>,
    failed_program: Option<(u32, checkpoint::ProgramInterface)>,
    deleted_programs: HashSet<u32>,
    uniform_locations: HashMap<u32, UniformLocations>,
    // Used only while a restored program needs uniform relocation.
    uniform_program: u32,
    deleted_shaders: HashSet<u32>,
    export: Option<ProgrammableFrameExport>,
    export_failed: bool,
    readback: Vec<u8>,
}

impl Renderer {
    fn symbol(&mut self, name: &str) -> Result<*const c_void> {
        if let Some(&address) = self.symbols.get(name) {
            return Ok(address);
        }
        let c_name = CString::new(name).map_err(|_| error("Invalid GL symbol"))?;
        let address = self.host.load(&c_name).cast_const();
        if address.is_null() {
            return Err(error(format!("Host GL has no {name}")));
        }
        self.symbols.insert(name.to_owned(), address);
        Ok(address)
    }

    pub(super) fn new(width: u32, height: u32, policy: u8) -> Result<Self> {
        let bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        if width == 0 || height == 0 || bytes.is_none_or(|bytes| bytes > MAX_TRANSFER) {
            return Err(error("Invalid GLES2 framebuffer size"));
        }
        let host = configured_shared_context_source()
            .and_then(|source| match ProgrammableHost::shared(&source) {
                Ok(host) => Some(host),
                Err(error) => {
                    log::warn!("GLES2 shared context unavailable: {error}");
                    None
                }
            })
            // Match the UI's native API even without a share source: desktop
            // OpenGL on desktop, OpenGL ES on Android.
            .map_or_else(
                || {
                    ProgrammableHost::new().or_else(|reason| {
                        if cfg!(all(unix, not(target_os = "android"))) {
                            // Keep rendering on hosts which expose only ES.
                            log::debug!(
                                "Owned desktop OpenGL unavailable ({reason}); trying OpenGL ES"
                            );
                            ProgrammableHost::new_programmable()
                        } else {
                            Err(reason)
                        }
                    })
                },
                Ok,
            )
            .map_err(error)?;
        let mut renderer = Self {
            edits: textures::Textures::for_pack(),
            host,
            symbols: HashMap::new(),
            width,
            height,
            default_fbo: 0,
            scale: 1,
            viewport: [0, 0, width as i32, height as i32],
            scissor: [0, 0, width as i32, height as i32],
            logical_fbo: 0,
            logical_color: 0,
            blit: "glBlitFramebuffer",
            logical_readback: Vec::new(),
            window_color: 0,
            window_depth_stencil: 0,
            framebuffer: 0,
            array: 0,
            elements: 0,
            client_indices: StagedBuffer::default(),
            client_vertices: HashMap::new(),
            guest_buffers: HashSet::new(),
            index_data: HashMap::new(),
            client_attributes: BTreeMap::new(),
            enabled_attributes: HashSet::new(),
            attribute_zero: [0., 0., 0., 1.],
            max_attributes: 0,
            active_texture: GL_TEXTURE0,
            texture_units: 0,
            configured_attributes: HashSet::new(),
            unpack: 4,
            pack: 4,
            guest_error: 0,
            texture_levels: HashMap::new(),
            retained: Default::default(),
            names: Some(Box::default()),
            native_compressed_formats: Vec::new(),
            guest_textures: HashSet::new(),
            guest_renderbuffers: HashSet::new(),
            guest_framebuffers: HashSet::new(),
            desktop_shader_sources: HashMap::new(),
            compiled_shaders: HashMap::new(),
            linked_programs: HashMap::new(),
            attribute_bindings: HashMap::new(),
            failed_program: None,
            deleted_programs: HashSet::new(),
            uniform_locations: HashMap::new(),
            uniform_program: 0,
            deleted_shaders: HashSet::new(),
            export: None,
            export_failed: false,
            readback: Vec::new(),
        };
        let mut fbo = 0;
        let mut color = 0;
        let mut depth_stencil = 0;
        let r = &mut renderer;
        r.configure_scale(policy)?;
        let (render_width, render_height) = r.render_size();
        invoke!(r, "glGenFramebuffers", (1 => i32, &mut fbo => *mut u32), ());
        invoke!(r, "glBindFramebuffer", (FRAMEBUFFER => u32, fbo => u32), ());
        invoke!(r, "glGenTextures", (1 => i32, &mut color => *mut u32), ());
        invoke!(r, "glBindTexture", (TEXTURE_2D => u32, color => u32), ());
        invoke!(r, "glTexImage2D", (TEXTURE_2D => u32, 0 => i32, RGBA as i32 => i32,
            render_width as i32 => i32, render_height as i32 => i32, 0 => i32, RGBA => u32,
            UNSIGNED_BYTE => u32, std::ptr::null() => *const c_void), ());
        invoke!(r, "glFramebufferTexture2D", (FRAMEBUFFER => u32, 0x8ce0 => u32,
            TEXTURE_2D => u32, color => u32, 0 => i32), ());
        invoke!(r, "glGenRenderbuffers", (1 => i32, &mut depth_stencil => *mut u32), ());
        invoke!(r, "glBindRenderbuffer", (RENDERBUFFER => u32, depth_stencil => u32), ());
        invoke!(r, "glRenderbufferStorage", (RENDERBUFFER => u32, 0x88f0 => u32,
            render_width as i32 => i32, render_height as i32 => i32), ());
        for attachment in [0x8d00, 0x8d20] {
            invoke!(r, "glFramebufferRenderbuffer", (FRAMEBUFFER => u32, attachment => u32,
                RENDERBUFFER => u32, depth_stencil => u32), ());
        }
        let status = invoke!(r, "glCheckFramebufferStatus", (FRAMEBUFFER => u32), u32);
        if status != 0x8cd5 {
            return Err(error(format!(
                "GLES2 window framebuffer incomplete ({status:#x})"
            )));
        }
        invoke!(r, "glBindTexture", (TEXTURE_2D => u32, 0 => u32), ());
        invoke!(r, "glBindRenderbuffer", (RENDERBUFFER => u32, 0 => u32), ());
        r.apply_window_rects()?;
        r.default_fbo = fbo;
        r.window_color = color;
        r.window_depth_stencil = depth_stencil;
        let mut max_attributes = 0i32;
        let mut texture_units = 0i32;
        invoke!(r, "glGetIntegerv", (0x8869 => u32, &mut max_attributes => *mut i32), ());
        invoke!(r, "glGetIntegerv", (0x8b4d => u32, &mut texture_units => *mut i32), ());
        r.max_attributes = max_attributes.clamp(0, 32) as u32;
        r.texture_units = texture_units.max(0) as u32;
        let mut count = 0i32;
        invoke!(r, "glGetIntegerv", (0x86a2 => u32, &mut count => *mut i32), ());
        if (1..=4096).contains(&count) {
            let mut formats = vec![0; count as usize];
            invoke!(r, "glGetIntegerv", (0x86a3 => u32, formats.as_mut_ptr() => *mut i32), ());
            r.native_compressed_formats = formats;
        }
        Ok(renderer)
    }

    pub(super) fn capture_context(&mut self) -> std::result::Result<ContextSnapshot, String> {
        Ok(ContextSnapshot {
            width: self.width,
            height: self.height,
            scale: self.scale,
            native: checkpoint::NativeCheckpoint::capture(self)
                .map_err(|error| error.to_string())?,
        })
    }

    pub(super) fn render_size(&self) -> (u32, u32) {
        (self.width * self.scale, self.height * self.scale)
    }

    fn configure_scale(&mut self, policy: u8) -> Result<()> {
        let scale = pocket_gles::gpu::render_scale_for(policy, self.width, self.height);
        if scale == 1 {
            return Ok(());
        }
        let read_string = |renderer: &mut Self, parameter| -> Result<String> {
            let ptr = invoke!(renderer, "glGetString", (parameter => u32), *const c_char);
            Ok(if ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned()
            })
        };
        let version = read_string(self, 0x1f02)?;
        let major = version
            .trim_start_matches("OpenGL ES ")
            .split('.')
            .next()
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(0);
        let extensions = read_string(self, 0x1f03)?;
        let blit = if major >= 3
            || extensions
                .split_ascii_whitespace()
                .any(|s| s == "GL_ARB_framebuffer_object")
        {
            "glBlitFramebuffer"
        } else if extensions
            .split_ascii_whitespace()
            .any(|s| s == "GL_EXT_framebuffer_blit")
        {
            "glBlitFramebufferEXT"
        } else {
            log::warn!(
                "GLES2 internal resolution stays native: host lacks scaled framebuffer blits"
            );
            return Ok(());
        };
        if self.symbol(blit).is_err() {
            log::warn!("GLES2 internal resolution stays native: {blit} is unavailable");
            return Ok(());
        }
        let mut max_texture = 0i32;
        let mut max_renderbuffer = 0i32;
        let mut max_viewport = [0i32; 2];
        invoke!(self, "glGetIntegerv", (0x0d33 => u32, &mut max_texture => *mut i32), ());
        invoke!(self, "glGetIntegerv", (0x84e8 => u32, &mut max_renderbuffer => *mut i32), ());
        invoke!(self, "glGetIntegerv", (0x0d3a => u32, max_viewport.as_mut_ptr() => *mut i32), ());
        let (width, height) = ((self.width * scale) as i32, (self.height * scale) as i32);
        if width > max_viewport[0]
            || height > max_viewport[1]
            || width.max(height) > max_texture.min(max_renderbuffer)
            || width as usize * height as usize * 4 > MAX_TRANSFER
        {
            log::warn!("GLES2 internal resolution stays native: {width}x{height} exceeds render target limits");
            return Ok(());
        }

        let (mut fbo, mut texture) = (0u32, 0u32);
        invoke!(self, "glGenFramebuffers", (1 => i32, &mut fbo => *mut u32), ());
        invoke!(self, "glGenTextures", (1 => i32, &mut texture => *mut u32), ());
        invoke!(self, "glBindTexture", (TEXTURE_2D => u32, texture => u32), ());
        let (w, h) = (self.width as i32, self.height as i32);
        invoke!(self, "glTexImage2D", (TEXTURE_2D => u32, 0 => i32, RGBA as i32 => i32,
            w => i32, h => i32, 0 => i32, RGBA => u32, UNSIGNED_BYTE => u32,
            std::ptr::null() => *const c_void), ());
        invoke!(self, "glBindFramebuffer", (FRAMEBUFFER => u32, fbo => u32), ());
        invoke!(self, "glFramebufferTexture2D", (FRAMEBUFFER => u32, 0x8ce0 => u32,
            TEXTURE_2D => u32, texture => u32, 0 => i32), ());
        let status = invoke!(self, "glCheckFramebufferStatus", (FRAMEBUFFER => u32), u32);
        if status != 0x8cd5 {
            return Err(error(format!(
                "GLES2 logical framebuffer incomplete ({status:#x})"
            )));
        }
        self.scale = scale;
        self.blit = blit;
        self.logical_fbo = fbo;
        self.logical_color = texture;
        Ok(())
    }

    fn set_rect(&mut self, name: &str, rect: [i32; 4]) -> Result<()> {
        let scale = if self.framebuffer == 0 {
            self.scale as i32
        } else {
            1
        };
        let [x, y, w, h] = rect.map(|n| n.saturating_mul(scale));
        invoke!(self, name, (x => i32, y => i32, w => i32, h => i32), ());
        Ok(())
    }

    fn apply_window_rects(&mut self) -> Result<()> {
        self.set_rect("glViewport", self.viewport)?;
        self.set_rect("glScissor", self.scissor)
    }

    fn resolve_window(&mut self) -> Result<()> {
        let (width, height) = self.render_size();
        let (w, h) = (self.width as i32, self.height as i32);
        let (source, target) = (self.default_fbo, self.logical_fbo);
        let scissor = invoke!(self, "glIsEnabled", (0x0c11 => u32), u8) != 0;
        if scissor {
            invoke!(self, "glDisable", (0x0c11 => u32), ());
        }
        invoke!(self, "glBindFramebuffer", (0x8ca8 => u32, source => u32), ());
        invoke!(self, "glBindFramebuffer", (0x8ca9 => u32, target => u32), ());
        let blit = self.blit;
        invoke!(self, blit, (0 => i32, 0 => i32, width as i32 => i32, height as i32 => i32,
            0 => i32, 0 => i32, w => i32, h => i32, 0x4000 => u32, 0x2601 => u32), ());
        if scissor {
            invoke!(self, "glEnable", (0x0c11 => u32), ());
        }
        Ok(())
    }

    fn with_logical_read_target<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if self.scale == 1 || self.framebuffer != 0 {
            return read(self);
        }
        self.resolve_window()?;
        let (target, restore) = (self.logical_fbo, self.default_fbo);
        invoke!(self, "glBindFramebuffer", (FRAMEBUFFER => u32, target => u32), ());
        let result = read(self);
        invoke!(self, "glBindFramebuffer", (FRAMEBUFFER => u32, restore => u32), ());
        result
    }

    fn snapshot(&mut self, source: &SharedContextSource) -> Option<SharedFrame> {
        if self.export_failed {
            return None;
        }
        let snapshot = (|| -> Result<Option<SharedFrame>> {
            // The transport checks native errors after copying. Preserve a
            // pending guest error before it can be mistaken for a copy failure.
            for _ in 0..8 {
                let pending = invoke!(self, "glGetError", (), u32);
                if pending == 0 {
                    break;
                }
                self.reject(pending);
            }
            let size = self.render_size();
            let export = match self.export.as_mut() {
                Some(export) => export,
                None => self
                    .export
                    .insert(ProgrammableFrameExport::new(&self.host, source).map_err(error)?),
            };
            let fbo = self.default_fbo;
            let restore = if self.framebuffer == 0 {
                fbo
            } else {
                self.framebuffer
            };
            export
                .snapshot(&self.host, fbo, restore, size)
                .map_err(error)
        })();
        match snapshot {
            Ok(frame) => frame,
            Err(error) => {
                log::warn!("GLES2 shared frame export unavailable: {error}");
                self.export_failed = true;
                None
            }
        }
    }

    pub(super) fn present(&mut self, ctx: &mut CallCtx<'_>) -> Result<()> {
        self.host.bind_client_api().map_err(error)?;
        self.host.make_current().map_err(error)?;
        self.poll_preview();
        ctx.kernel.framebuffer.resize(self.width, self.height);
        let shared = crate::gles::publish_shared_window(ctx, |source| self.snapshot(source))?;
        if !shared {
            self.readback_window(ctx)?;
        }
        crate::directshow::service(ctx)?;
        if ctx.kernel.fb_mapped
            && !ctx
                .cpu
                .deferred_memory_pending(pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE)
        {
            ctx.cpu.write_mem(
                pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE,
                &ctx.kernel.framebuffer.cpu().map_err(error)?.pixels,
            )?;
        }
        ctx.kernel.gx_last_pushed_counter = ctx.kernel.framebuffer.frame_counter;
        ctx.kernel.framebuffer.directdraw.last_present = Some(std::time::Instant::now());
        ctx.kernel.framebuffer.presentation_stats.record_present();
        Ok(())
    }

    fn readback_window(&mut self, ctx: &mut CallCtx<'_>) -> Result<()> {
        let default_fbo = self.default_fbo;
        let previous = if self.framebuffer == 0 {
            default_fbo
        } else {
            self.framebuffer
        };
        let (width, height) = self.render_size();
        invoke!(self, "glBindFramebuffer", (FRAMEBUFFER => u32, default_fbo => u32), ());
        self.readback
            .resize(width as usize * height as usize * 4, 0);
        let pixels = self.readback.as_mut_ptr().cast();
        let pack = self.pack as i32;
        if pack > 4 {
            invoke!(self, "glPixelStorei", (0x0d05 => u32, 4 => i32), ());
        }
        invoke!(self, "glReadPixels", (0 => i32, 0 => i32, width as i32 => i32,
            height as i32 => i32, RGBA => u32, UNSIGNED_BYTE => u32, pixels => *mut c_void), ());
        if self.scale > 1 {
            self.resolve_window()?;
            let logical = self.logical_fbo;
            let (w, h) = (self.width, self.height);
            invoke!(self, "glBindFramebuffer", (FRAMEBUFFER => u32, logical => u32), ());
            self.logical_readback.resize(w as usize * h as usize * 4, 0);
            let pixels = self.logical_readback.as_mut_ptr().cast();
            invoke!(self, "glReadPixels", (0 => i32, 0 => i32, w as i32 => i32, h as i32 => i32,
                RGBA => u32, UNSIGNED_BYTE => u32, pixels => *mut c_void), ());
        }
        if pack > 4 {
            invoke!(self, "glPixelStorei", (0x0d05 => u32, pack => i32), ());
        }
        invoke!(self, "glBindFramebuffer", (FRAMEBUFFER => u32, previous => u32), ());
        pocket_kernel::framebuffer::gapi_memory::discard(ctx.cpu)?;
        ctx.kernel.framebuffer.overwrite_rgb565(|rgb, native| {
            native.resize(self.readback.len(), 0);
            let stride = width as usize * 4;
            for (dest, source) in native
                .chunks_exact_mut(stride)
                .zip(self.readback.rchunks_exact(stride))
            {
                dest.copy_from_slice(source);
                for pixel in dest.chunks_exact_mut(4) {
                    pixel[3] = 255;
                }
            }
            let logical = if self.scale > 1 {
                &self.logical_readback
            } else {
                &self.readback
            };
            let stride = self.width as usize * 4;
            for (source, dest) in logical
                .rchunks_exact(stride)
                .zip(rgb.chunks_exact_mut(stride / 2))
            {
                for (pixel, dest) in source.chunks_exact(4).zip(dest.chunks_exact_mut(2)) {
                    let packed = ((pixel[0] as u16 & 0xf8) << 8)
                        | ((pixel[1] as u16 & 0xfc) << 3)
                        | (pixel[2] as u16 >> 3);
                    dest.copy_from_slice(&packed.to_le_bytes());
                }
            }
            Some((width, height))
        });
        ctx.kernel.framebuffer.observe_ips();
        Ok(())
    }

    /// Bind reusable storage and upload only the bytes that changed.
    fn upload_client_buffer(
        &mut self,
        target: u32,
        staging: &mut StagedBuffer,
        data: Vec<u8>,
    ) -> Result<()> {
        if staging.name == 0 {
            invoke!(self, "glGenBuffers", (1 => i32, &mut staging.name => *mut u32), ());
            if staging.name == 0 {
                return Err(error("Host GL could not allocate a client staging buffer"));
            }
        }
        invoke!(self, "glBindBuffer", (target => u32, staging.name => u32), ());
        if data.len() > staging.uploaded.len() {
            invoke!(self, "glBufferData", (target => u32, data.len() as isize => isize,
                data.as_ptr().cast() => *const c_void, 0x88e0 => u32), ());
            staging.uploaded = data;
        } else if let Some(range) = changed_range(&staging.uploaded, &data) {
            let bytes = &data[range.clone()];
            invoke!(self, "glBufferSubData", (target => u32, range.start as isize => isize,
                bytes.len() as isize => isize, bytes.as_ptr().cast() => *const c_void), ());
            staging.uploaded[range].copy_from_slice(bytes);
        }
        Ok(())
    }

    fn stage_attributes(&mut self, ctx: &mut GlIo<'_, '_>, last_vertex: usize) -> Result<()> {
        let active: Vec<_> = self
            .client_attributes
            .iter()
            .filter(|(index, _)| self.enabled_attributes.contains(index))
            .map(|(&index, &attribute)| (index, attribute))
            .collect();
        if active.is_empty() {
            return Ok(());
        }
        // Read guest memory before changing host bindings. Attribute buffers
        // remain alive until replaced or the context closes.
        let arrays = active
            .into_iter()
            .map(|(index, attribute)| {
                let stride = if attribute.stride == 0 {
                    attribute.bytes_per_vertex
                } else {
                    attribute.stride as usize
                };
                let size = last_vertex
                    .checked_mul(stride)
                    .and_then(|offset| offset.checked_add(attribute.bytes_per_vertex))
                    .filter(|&n| n <= MAX_TRANSFER)
                    .ok_or_else(|| error("GLES2 client attribute exceeds the supported size"))?;
                let mut data = ctx.read_mem(attribute.address, size as u32)?;
                // Upload only the bytes belonging to this attribute. Guest
                // interleaved layouts otherwise resend the same stride gaps
                // for every enabled attribute.
                if stride > attribute.bytes_per_vertex {
                    for vertex in 1..=last_vertex {
                        let source = vertex * stride;
                        let destination = vertex * attribute.bytes_per_vertex;
                        data.copy_within(source..source + attribute.bytes_per_vertex, destination);
                    }
                    data.truncate((last_vertex + 1) * attribute.bytes_per_vertex);
                } else if stride < attribute.bytes_per_vertex {
                    let packed = (last_vertex + 1)
                        .checked_mul(attribute.bytes_per_vertex)
                        .filter(|&bytes| bytes <= MAX_TRANSFER)
                        .ok_or_else(|| {
                            error("GLES2 packed vertex data exceeds the supported size")
                        })?;
                    let mut expanded = Vec::with_capacity(packed);
                    for vertex in 0..=last_vertex {
                        let source = vertex * stride;
                        expanded
                            .extend_from_slice(&data[source..source + attribute.bytes_per_vertex]);
                    }
                    data = expanded;
                }
                Ok((index, attribute, data))
            })
            .collect::<Result<Vec<_>>>()?;
        let upload = (|| {
            for (index, attribute, data) in arrays {
                let mut staging = self.client_vertices.remove(&index).unwrap_or_default();
                let result = self.upload_client_buffer(ARRAY_BUFFER, &mut staging, data);
                self.client_vertices.insert(index, staging);
                result?;
                invoke!(self, "glVertexAttribPointer", (index => u32, attribute.size => i32,
                    attribute.kind => u32, attribute.normalized => u8, 0 => i32,
                    std::ptr::null() => *const c_void), ());
            }
            Ok(())
        })();
        let bound = self.array;
        invoke!(self, "glBindBuffer", (ARRAY_BUFFER => u32, bound => u32), ());
        upload
    }

    pub(super) fn gl(&mut self, name: &str, ctx: &mut CallCtx<'_>) -> Result<u32> {
        let mut names = self.names.take().expect("renderer object names");
        let result = self.gl_inner(name, &mut GlIo::live(ctx, name, &mut names));
        self.names = Some(names);
        result
    }

    fn gl_inner(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        self.host.make_programmable_current().map_err(error)?;
        macro_rules! u {
            ($index:expr) => {
                ctx.arg_u32($index)?
            };
        }
        macro_rules! i {
            ($index:expr) => {
                u!($index) as i32
            };
        }
        macro_rules! f {
            ($index:expr) => {
                f32::from_bits(u!($index))
            };
        }
        macro_rules! gl {
            ($($arg:expr => $ty:ty),* $(,)?) => {
                invoke!(self, name, ($($arg => $ty),*), ())
            };
        }
        // Ordinary sessions retain the native-location fast path. Only a
        // restored program whose linker changed locations needs a table lookup.
        let uniform_location = if name.starts_with("glUniform") {
            match self.uniform_host(self.uniform_program, i!(0)) {
                Some(location) => location,
                None => return Ok(self.reject(0x0502)),
            }
        } else {
            0
        };
        match name {
            "glCreateProgram" => {
                let host = invoke!(self, name, (), u32);
                self.uniform_locations.remove(&host);
                return ctx.created(Kind::Program, host);
            }
            "glCreateShader" => {
                let host = invoke!(self, name, (u!(0) => u32), u32);
                return ctx.created(Kind::Shader, host);
            }
            "glIsProgram" | "glIsShader" | "glIsEnabled" => {
                return Ok(u32::from(invoke!(self, name, (u!(0) => u32), u8)));
            }
            "glCheckFramebufferStatus" => {
                return Ok(invoke!(self, name, (u!(0) => u32), u32));
            }
            "glIsBuffer" | "glIsFramebuffer" | "glIsRenderbuffer" | "glIsTexture" => {
                return self.call_is_object(name, ctx)
            }
            "glGetString" => return self.call_get_string(ctx),
            "glGetError" => {
                let pending = std::mem::take(&mut self.guest_error);
                return Ok(if pending != 0 {
                    pending
                } else {
                    invoke!(self, name, (), u32)
                });
            }
            "glFinish" | "glFlush" => gl!(),
            "glClear" | "glCullFace" | "glDepthFunc" | "glDisable" | "glEnable"
            | "glValidateProgram" | "glFrontFace" | "glBlendEquation" | "glStencilMask" => {
                gl!(u!(0) => u32)
            }
            "glCompileShader" => {
                let shader = u!(0);
                gl!(shader => u32);
                self.remember_compiled_shader(shader)?;
            }
            "glLinkProgram" => return self.call_link_program(name, ctx),
            "glActiveTexture" => return self.call_active_texture(name, ctx),
            "glEnableVertexAttribArray" | "glDisableVertexAttribArray" => {
                return self.call_toggle_attribute(name, ctx)
            }
            "glAttachShader"
            | "glBlendFunc"
            | "glBlendEquationSeparate"
            | "glStencilMaskSeparate" => {
                gl!(u!(0) => u32, u!(1) => u32);
            }
            "glDeleteShader" => {
                let shader = u!(0);
                gl!(shader => u32);
                if self.desktop_shader_sources.contains_key(&shader) {
                    self.deleted_shaders.insert(shader);
                    self.reap_shader_sources()?;
                }
            }
            "glDeleteProgram" | "glUseProgram" => return self.call_program_lifetime(name, ctx),
            "glDetachShader" => {
                gl!(u!(0) => u32, u!(1) => u32);
                self.reap_shader_sources()?;
            }
            "glBindTexture" => return self.call_bind_texture(name, ctx),
            "glBindRenderbuffer" => return self.call_bind_renderbuffer(name, ctx),
            "glBlendColor" => gl!(f!(0) => f32, f!(1) => f32, f!(2) => f32, f!(3) => f32),
            "glBlendFuncSeparate" | "glStencilOpSeparate" => {
                gl!(u!(0) => u32, u!(1) => u32, u!(2) => u32, u!(3) => u32);
            }
            "glClearStencil" => gl!(i!(0) => i32),
            "glStencilFunc" => gl!(u!(0) => u32, i!(1) => i32, u!(2) => u32),
            "glStencilFuncSeparate" => gl!(u!(0) => u32, u!(1) => u32, i!(2) => i32, u!(3) => u32),
            "glStencilOp" => gl!(u!(0) => u32, u!(1) => u32, u!(2) => u32),
            "glHint" => {
                let target = u!(0);
                if target != 0x8192 {
                    // GL_GENERATE_MIPMAP_HINT
                    return Ok(self.reject(0x0500));
                }
                gl!(target => u32, u!(1) => u32);
            }
            "glLineWidth" => gl!(f!(0) => f32),
            "glPolygonOffset" => gl!(f!(0) => f32, f!(1) => f32),
            "glSampleCoverage" => gl!(f!(0) => f32, u!(1) as u8 => u8),
            "glBindBuffer" => return self.call_bind_buffer(name, ctx),
            "glBindFramebuffer" => return self.call_bind_framebuffer(name, ctx),
            "glDepthMask" => gl!(u!(0) as u8 => u8),
            "glColorMask" => {
                gl!(u!(0) as u8 => u8, u!(1) as u8 => u8, u!(2) as u8 => u8, u!(3) as u8 => u8)
            }
            "glClearDepthf" if !self.host.es => {
                invoke!(self, "glClearDepth", (f!(0) as f64 => f64), ());
            }
            "glDepthRangef" if !self.host.es => {
                invoke!(self, "glDepthRange", (f!(0) as f64 => f64, f!(1) as f64 => f64), ());
            }
            "glClearDepthf" => gl!(f!(0) => f32),
            "glDepthRangef" => gl!(f!(0) => f32, f!(1) => f32),
            "glClearColor" => gl!(f!(0) => f32, f!(1) => f32, f!(2) => f32, f!(3) => f32),
            "glScissor" | "glViewport" => return self.call_viewport_or_scissor(name, ctx),
            "glTexParameteri" => {
                self.sampler_changed(u!(0));
                gl!(u!(0) => u32, u!(1) => u32, i!(2) => i32);
            }
            "glTexParameterf" => {
                self.sampler_changed(u!(0));
                gl!(u!(0) => u32, u!(1) => u32, f!(2) => f32);
            }
            "glTexParameterfv"
            | "glTexParameteriv"
            | "glGetTexParameterfv"
            | "glGetTexParameteriv" => return self.call_texture_parameter(name, ctx),
            "glPixelStorei" => return self.call_pixel_storei(name, ctx),
            "glRenderbufferStorage" => gl!(u!(0) => u32, u!(1) => u32, i!(2) => i32, i!(3) => i32),
            "glGetFramebufferAttachmentParameteriv" => {
                return self.call_get_framebuffer_attachment_parameteriv(name, ctx)
            }
            "glGetRenderbufferParameteriv" => {
                return self.call_get_renderbuffer_parameteriv(name, ctx)
            }
            "glFramebufferTexture2D" => return self.call_framebuffer_texture_2d(name, ctx),
            "glFramebufferRenderbuffer" => return self.call_framebuffer_renderbuffer(name, ctx),
            "glGenBuffers" | "glGenFramebuffers" | "glGenRenderbuffers" | "glGenTextures" => {
                return self.call_generate_objects(name, ctx)
            }
            "glDeleteBuffers"
            | "glDeleteFramebuffers"
            | "glDeleteRenderbuffers"
            | "glDeleteTextures" => return self.call_delete_objects(name, ctx),
            "glBufferData" => return self.call_buffer_data(name, ctx),
            "glGetBufferParameteriv" => return self.call_get_buffer_parameteriv(name, ctx),
            "glBufferSubData" => return self.call_buffer_sub_data(name, ctx),
            "glVertexAttrib1f" => {
                if u!(0) == 0 {
                    self.attribute_zero = [f!(1), 0., 0., 1.];
                }
                gl!(u!(0) => u32, f!(1) => f32);
            }
            "glVertexAttrib2f" => {
                if u!(0) == 0 {
                    self.attribute_zero = [f!(1), f!(2), 0., 1.];
                }
                gl!(u!(0) => u32, f!(1) => f32, f!(2) => f32);
            }
            "glVertexAttrib3f" => {
                if u!(0) == 0 {
                    self.attribute_zero = [f!(1), f!(2), f!(3), 1.];
                }
                gl!(u!(0) => u32, f!(1) => f32, f!(2) => f32, f!(3) => f32);
            }
            "glVertexAttrib4f" => {
                if u!(0) == 0 {
                    self.attribute_zero = [f!(1), f!(2), f!(3), f!(4)];
                }
                gl!(u!(0) => u32, f!(1) => f32, f!(2) => f32, f!(3) => f32, f!(4) => f32);
            }
            "glVertexAttrib1fv" | "glVertexAttrib2fv" | "glVertexAttrib3fv"
            | "glVertexAttrib4fv" => return self.call_vertex_vector(name, ctx),
            "glVertexAttribPointer" => return self.call_vertex_attrib_pointer(name, ctx),
            "glGetVertexAttribPointerv" => return self.call_get_vertex_attrib_pointerv(name, ctx),
            "glGetVertexAttribfv" | "glGetVertexAttribiv" => {
                return self.call_vertex_value(name, ctx)
            }
            "glDrawArrays" => return self.call_draw_arrays(ctx),
            "glDrawElements" => return self.call_draw_elements(ctx),
            "glGenerateMipmap" => return self.call_generate_mipmap(name, ctx),
            "glTexImage2D" => return self.call_tex_image_2d(name, ctx),
            "glTexSubImage2D" => return self.call_tex_sub_image_2d(name, ctx),
            "glCopyTexImage2D" | "glCopyTexSubImage2D" => return self.call_copy_texture(name, ctx),
            "glCompressedTexSubImage2D" => return self.call_compressed_tex_sub_image_2d(name, ctx),
            "glCompressedTexImage2D" => return self.call_compressed_tex_image_2d(name, ctx),
            "glShaderSource" => return self.call_shader_source(name, ctx),
            "glReleaseShaderCompiler" => {
                if self.host.es {
                    gl!();
                }
            }
            "glShaderBinary" => return Ok(self.reject(0x0500)),
            "glGetShaderPrecisionFormat" => {
                return self.call_get_shader_precision_format(name, ctx)
            }
            "glGetShaderSource" => return self.call_get_shader_source(name, ctx),
            "glGetActiveAttrib" | "glGetActiveUniform" => {
                return self.call_active_variable(name, ctx)
            }
            "glGetUniformfv" | "glGetUniformiv" => return self.call_read_uniform(name, ctx),
            "glGetProgramiv" | "glGetShaderiv" => {
                return self.call_program_or_shader_parameter(name, ctx)
            }
            "glGetProgramInfoLog" | "glGetShaderInfoLog" => return self.call_info_log(name, ctx),
            "glGetUniformLocation" | "glBindAttribLocation" | "glGetAttribLocation" => {
                return self.call_variable_location(name, ctx)
            }
            "glGetAttachedShaders" => return self.call_get_attached_shaders(name, ctx),
            "glReadPixels" => return self.call_read_pixels(name, ctx),
            "glGetIntegerv" | "glGetBooleanv" | "glGetFloatv" => {
                return self.call_query_state(name, ctx)
            }
            "glUniform1i" => gl!(uniform_location => i32, i!(1) => i32),
            "glUniform2i" => gl!(uniform_location => i32, i!(1) => i32, i!(2) => i32),
            "glUniform3i" => gl!(uniform_location => i32, i!(1) => i32, i!(2) => i32, i!(3) => i32),
            "glUniform4i" => {
                gl!(uniform_location => i32, i!(1) => i32, i!(2) => i32, i!(3) => i32, i!(4) => i32)
            }
            "glUniform1f" => gl!(uniform_location => i32, f!(1) => f32),
            "glUniform2f" => gl!(uniform_location => i32, f!(1) => f32, f!(2) => f32),
            "glUniform3f" => gl!(uniform_location => i32, f!(1) => f32, f!(2) => f32, f!(3) => f32),
            "glUniform4f" => {
                gl!(uniform_location => i32, f!(1) => f32, f!(2) => f32, f!(3) => f32, f!(4) => f32)
            }
            "glUniform1fv" | "glUniform2fv" | "glUniform3fv" | "glUniform4fv" | "glUniform1iv"
            | "glUniform2iv" | "glUniform3iv" | "glUniform4iv" => {
                return self.call_uniform_vector(name, ctx, uniform_location)
            }
            "glUniformMatrix2fv" | "glUniformMatrix3fv" | "glUniformMatrix4fv" => {
                return self.call_uniform_matrix(name, ctx, uniform_location)
            }
            _ => {
                log::warn!("Unsupported guest GLES2 call {name}");
                return Ok(self.reject(0x0502));
            }
        }
        Ok(0)
    }

    fn uniform_host(&self, program: u32, location: i32) -> Option<i32> {
        self.uniform_locations
            .get(&program)
            .map_or(Some(location), |locations| locations.host(location))
    }

    fn uniform_guest(&self, program: u32, location: i32) -> Option<i32> {
        self.uniform_locations
            .get(&program)
            .map_or(Some(location), |locations| locations.guest(location))
    }

    fn reap_shader_sources(&mut self) -> Result<()> {
        for shader in std::mem::take(&mut self.deleted_shaders) {
            if invoke!(self, "glIsShader", (shader => u32), u8) == 0 {
                self.desktop_shader_sources.remove(&shader);
                self.compiled_shaders.remove(&shader);
            } else {
                self.deleted_shaders.insert(shader);
            }
        }
        for program in std::mem::take(&mut self.deleted_programs) {
            if invoke!(self, "glIsProgram", (program => u32), u8) == 0 {
                self.linked_programs.remove(&program);
                self.attribute_bindings.remove(&program);
                self.uniform_locations.remove(&program);
            } else {
                self.deleted_programs.insert(program);
            }
        }
        Ok(())
    }

    fn reject(&mut self, code: u32) -> u32 {
        if self.guest_error == 0 {
            self.guest_error = code;
        }
        0
    }
}

fn translate_query_name(io: &GlIo<'_, '_>, kind: Kind, value: u32, float: bool) -> u32 {
    if float {
        (io.guest_name(kind, f32::from_bits(value) as u32) as f32).to_bits()
    } else {
        io.guest_name(kind, value)
    }
}

fn transfer_size(count: i32, size: usize) -> Result<usize> {
    usize::try_from(count)
        .ok()
        .and_then(|n| n.checked_mul(size))
        .filter(|&n| n <= MAX_TRANSFER)
        .ok_or_else(|| error("GLES2 transfer exceeds the supported size"))
}

fn read_words(ctx: &mut GlIo<'_, '_>, address: u32, count: usize) -> Result<Vec<u32>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    Ok(ctx
        .read_mem(address, (count * 4) as u32)?
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect())
}

fn write_words(ctx: &mut GlIo<'_, '_>, address: u32, values: &[u32]) -> Result<()> {
    if !values.is_empty() {
        let bytes: Vec<_> = values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        ctx.write_mem(address, &bytes)?;
    }
    Ok(())
}

fn optional_bytes(ctx: &mut GlIo<'_, '_>, address: u32, size: usize) -> Result<Option<Vec<u8>>> {
    if address == 0 || size == 0 {
        Ok(None)
    } else {
        Ok(Some(ctx.read_mem(address, size as u32)?))
    }
}

fn data_pointer(bytes: &Option<Vec<u8>>) -> *const c_void {
    bytes
        .as_ref()
        .map_or(std::ptr::null(), |bytes| bytes.as_ptr().cast())
}

fn texture_size(width: i32, height: i32, format: u32, kind: u32, align: usize) -> Option<usize> {
    let width = usize::try_from(width).ok()?;
    let height = usize::try_from(height).ok()?;
    if width == 0 || height == 0 {
        return Some(0);
    }
    let components = match (format, kind) {
        (0x1906 | 0x1909, UNSIGNED_BYTE) => 1,
        (0x190a, UNSIGNED_BYTE) => 2,
        (0x1907, UNSIGNED_BYTE) => 3,
        (RGBA, UNSIGNED_BYTE) => 4,
        (0x1907, 0x8363) | (RGBA, 0x8033 | 0x8034) => 2,
        _ => return None,
    };
    let row = width.checked_mul(components)?;
    let stride = row.checked_add(align - 1)? & !(align - 1);
    stride
        .checked_mul(height - 1)?
        .checked_add(row)
        .filter(|&size| size <= MAX_TRANSFER)
}

// Desktop GLSL reserves GL_* macro names. Alias the complete ES token,
// including uses in defined(), without changing identifiers such as GL_ES2.
fn append_es_source(out: &mut Vec<u8>, source: &[u8]) {
    let identifier = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    for token in source.chunk_by(|a, b| identifier(*a) == identifier(*b)) {
        out.extend_from_slice(if token == b"GL_ES" {
            b"POCKETHLE_ES_PROFILE"
        } else {
            token
        });
    }
}

fn desktop_shader(source: &[u8]) -> Vec<u8> {
    let mut output = b"#version 120\n#define POCKETHLE_ES_PROFILE 1\n#define lowp\n#define mediump\n#define highp\n".to_vec();
    for line in source.split_inclusive(|&byte| byte == b'\n') {
        let trimmed = line.trim_ascii_start();
        if trimmed.starts_with(b"#version ") {
            output.push(b'\n');
        } else if let Some(declaration) = trimmed
            .strip_prefix(b"precision")
            .filter(|rest| rest.first().is_some_and(u8::is_ascii_whitespace))
        {
            if let Some(end) = declaration.iter().position(|&byte| byte == b';') {
                append_es_source(&mut output, &declaration[end + 1..]);
            } else {
                append_es_source(&mut output, line);
            }
        } else {
            append_es_source(&mut output, line);
        }
    }
    output
}

#[cfg(all(test, unix))]
mod tests {
    fn read_words(ctx: &mut CallCtx<'_>, address: u32, count: usize) -> Result<Vec<u32>> {
        super::read_words(
            &mut GlIo::live(ctx, "", &mut ObjectNames::default()),
            address,
            count,
        )
    }

    fn write_words(ctx: &mut CallCtx<'_>, address: u32, values: &[u32]) -> Result<()> {
        super::write_words(
            &mut GlIo::live(ctx, "", &mut ObjectNames::default()),
            address,
            values,
        )
    }

    use super::*;
    use pocket_gles::gpu::{with_shared_context_source, Renderer as NativeRenderer};
    use pocket_kernel::Thunk;
    use pocket_pe::ImportBinding;
    use std::sync::{atomic::AtomicBool, Arc};

    #[test]
    fn desktop_profile_macro_respects_token_boundaries() {
        let mut out = Vec::new();
        append_es_source(
            &mut out,
            b"#if defined(GL_ES) && GL_ES == 1\nGL_ES2 MY_GL_ES",
        );
        assert_eq!(
            out,
            b"#if defined(POCKETHLE_ES_PROFILE) && POCKETHLE_ES_PROFILE == 1\nGL_ES2 MY_GL_ES"
        );
    }

    #[test]
    fn desktop_shader_preserves_code_after_a_precision_declaration() {
        let source =
            b"#version 100\nprecision mediump float;void main(){gl_FragColor = vec4(1.0);}\n";
        assert_eq!(
            desktop_shader(source),
            b"#version 120\n#define POCKETHLE_ES_PROFILE 1\n#define lowp\n#define mediump\n#define highp\n\nvoid main(){gl_FragColor = vec4(1.0);}\n"
        );
    }

    #[test]
    #[ignore = "requires native OpenGL with shared contexts"]
    fn checkpoint_restores_resources_and_preserves_guest_names_in_live_share_group() -> Result<()> {
        use pocket_cpu::regs::ArmReg::{R0, R1, R2, R3};
        let ui = NativeRenderer::new(8, 8).map_err(error)?;
        let (mut cpu, mut kernel, _) = crate::bluetooth::tests::setup();
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "libglesv2.dll".into(),
            binding: ImportBinding::Name("glDrawArrays".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        let call = |renderer: &mut Renderer, ctx: &mut CallCtx<'_>, name, args: &[u32]| {
            for (reg, &value) in [R0, R1, R2, R3].into_iter().zip(args) {
                ctx.cpu.write_reg(reg, value)?;
            }
            write_words(ctx, 0x4000, args.get(4..).unwrap_or_default())?;
            renderer.gl(name, ctx)
        };
        with_shared_context_source(Some(ui.shared_context_source()), || {
            let mut renderer = Renderer::new(8, 8, 1)?;
            let program = call(&mut renderer, &mut ctx, "glCreateProgram", &[])?;
            for (kind, source) in [
                (
                    0x8b31,
                    "attribute vec2 v; void main(){gl_Position=vec4(v,0.0,1.0);}",
                ),
                (
                    0x8b30,
                    "precision mediump float; uniform vec4 tint; void main(){gl_FragColor=tint;}",
                ),
            ] {
                ctx.cpu.write_mem(0x2000, source.as_bytes())?;
                write_words(&mut ctx, 0x1000, &[0x2000, source.len() as u32])?;
                let shader = call(&mut renderer, &mut ctx, "glCreateShader", &[kind])?;
                call(
                    &mut renderer,
                    &mut ctx,
                    "glShaderSource",
                    &[shader, 1, 0x1000, 0x1004],
                )?;
                call(&mut renderer, &mut ctx, "glCompileShader", &[shader])?;
                call(
                    &mut renderer,
                    &mut ctx,
                    "glGetShaderiv",
                    &[shader, 0x8b81, 0x1010],
                )?;
                assert_eq!(read_words(&mut ctx, 0x1010, 1)?, [1]);
                call(
                    &mut renderer,
                    &mut ctx,
                    "glAttachShader",
                    &[program, shader],
                )?;
            }
            ctx.cpu.write_mem(0x2000, b"v\0")?;
            call(
                &mut renderer,
                &mut ctx,
                "glBindAttribLocation",
                &[program, 0, 0x2000],
            )?;
            call(&mut renderer, &mut ctx, "glLinkProgram", &[program])?;
            call(
                &mut renderer,
                &mut ctx,
                "glGetProgramiv",
                &[program, 0x8b82, 0x1010],
            )?;
            assert_eq!(read_words(&mut ctx, 0x1010, 1)?, [1]);
            // Linking retains an executable even when the application detaches
            // and deletes every shader afterwards. Snapshot must retain that
            // executable, rather than relinking an empty attachment list.
            call(
                &mut renderer,
                &mut ctx,
                "glGetAttachedShaders",
                &[program, 2, 0x1010, 0x1020],
            )?;
            let attached = read_words(&mut ctx, 0x1020, 2)?;
            for shader in attached {
                call(
                    &mut renderer,
                    &mut ctx,
                    "glDetachShader",
                    &[program, shader],
                )?;
                call(&mut renderer, &mut ctx, "glDeleteShader", &[shader])?;
            }
            call(&mut renderer, &mut ctx, "glUseProgram", &[program])?;
            ctx.cpu.write_mem(0x2000, b"tint\0")?;
            let tint = call(
                &mut renderer,
                &mut ctx,
                "glGetUniformLocation",
                &[program, 0x2000],
            )?;
            assert_ne!(tint, u32::MAX);
            call(&mut renderer, &mut ctx, "glGenBuffers", &[1, 0x1000])?;
            let vertices = read_words(&mut ctx, 0x1000, 1)?[0];
            call(
                &mut renderer,
                &mut ctx,
                "glBindBuffer",
                &[ARRAY_BUFFER, vertices],
            )?;
            let points = [-1.0f32, -1.0, 3.0, -1.0, -1.0, 3.0].map(f32::to_bits);
            write_words(&mut ctx, 0x2000, &points)?;
            call(
                &mut renderer,
                &mut ctx,
                "glBufferData",
                &[ARRAY_BUFFER, 24, 0x2000, 0x88e4],
            )?;
            call(
                &mut renderer,
                &mut ctx,
                "glVertexAttribPointer",
                &[0, 2, 0x1406, 0, 0, 0],
            )?;
            call(&mut renderer, &mut ctx, "glEnableVertexAttribArray", &[0])?;
            let one = 1f32.to_bits();
            call(
                &mut renderer,
                &mut ctx,
                "glUniform4f",
                &[tint, one, 0, 0, one],
            )?;
            call(&mut renderer, &mut ctx, "glDrawArrays", &[4, 0, 3])?;
            assert_eq!(call(&mut renderer, &mut ctx, "glGetError", &[])?, 0);

            // Retain a render-produced texture and depth buffer, with an FBO
            // selected at capture. The restored depth must reject z=0.5.
            call(&mut renderer, &mut ctx, "glGenTextures", &[1, 0x1100])?;
            let color = read_words(&mut ctx, 0x1100, 1)?[0];
            call(
                &mut renderer,
                &mut ctx,
                "glBindTexture",
                &[TEXTURE_2D, color],
            )?;
            call(
                &mut renderer,
                &mut ctx,
                "glTexImage2D",
                &[TEXTURE_2D, 0, RGBA, 4, 4, 0, RGBA, UNSIGNED_BYTE, 0],
            )?;
            call(&mut renderer, &mut ctx, "glGenRenderbuffers", &[1, 0x1104])?;
            let depth = read_words(&mut ctx, 0x1104, 1)?[0];
            call(
                &mut renderer,
                &mut ctx,
                "glBindRenderbuffer",
                &[RENDERBUFFER, depth],
            )?;
            call(
                &mut renderer,
                &mut ctx,
                "glRenderbufferStorage",
                &[RENDERBUFFER, 0x81a5, 4, 4],
            )?;
            call(&mut renderer, &mut ctx, "glGenFramebuffers", &[1, 0x1108])?;
            let framebuffer = read_words(&mut ctx, 0x1108, 1)?[0];
            call(
                &mut renderer,
                &mut ctx,
                "glBindFramebuffer",
                &[FRAMEBUFFER, framebuffer],
            )?;
            call(
                &mut renderer,
                &mut ctx,
                "glFramebufferTexture2D",
                &[FRAMEBUFFER, 0x8ce0, TEXTURE_2D, color, 0],
            )?;
            call(
                &mut renderer,
                &mut ctx,
                "glFramebufferRenderbuffer",
                &[FRAMEBUFFER, 0x8d00, RENDERBUFFER, depth],
            )?;
            assert_eq!(
                call(
                    &mut renderer,
                    &mut ctx,
                    "glCheckFramebufferStatus",
                    &[FRAMEBUFFER]
                )?,
                0x8cd5
            );
            call(&mut renderer, &mut ctx, "glViewport", &[0, 0, 4, 4])?;
            call(&mut renderer, &mut ctx, "glEnable", &[0x0b71])?;
            call(&mut renderer, &mut ctx, "glClearColor", &[0, 0, one, one])?;
            call(
                &mut renderer,
                &mut ctx,
                "glClearDepthf",
                &[0.25f32.to_bits()],
            )?;
            call(&mut renderer, &mut ctx, "glClear", &[0x4100])?;
            assert_eq!(call(&mut renderer, &mut ctx, "glGetError", &[])?, 0);

            let bytes = serde_json::to_vec(&renderer.capture_context().map_err(error)?)
                .map_err(|err| error(err.to_string()))?;
            let saved: ContextSnapshot =
                serde_json::from_slice(&bytes).map_err(|err| error(err.to_string()))?;
            // Keep the old native allocation alive. The new renderer has to
            // remap names without changing ARM memory or displacing the old context.
            let mut restored = saved.restore(1).map_err(error)?;
            assert!(restored.names.as_ref().unwrap().remapped);
            call(&mut restored, &mut ctx, "glGetIntegerv", &[0x8b8d, 0x1010])?;
            assert_eq!(read_words(&mut ctx, 0x1010, 1)?, [program]);
            call(&mut restored, &mut ctx, "glGetIntegerv", &[0x8894, 0x1010])?;
            assert_eq!(read_words(&mut ctx, 0x1010, 1)?, [vertices]);
            let read = [2, 2, 1, 1, RGBA, UNSIGNED_BYTE, 0x3000];
            call(&mut restored, &mut ctx, "glReadPixels", &read)?;
            assert_eq!(ctx.cpu.read_mem(0x3000, 4)?, [0, 0, 255, 255]);
            call(&mut restored, &mut ctx, "glDrawArrays", &[4, 0, 3])?;
            call(&mut restored, &mut ctx, "glReadPixels", &read)?;
            assert_eq!(ctx.cpu.read_mem(0x3000, 4)?, [0, 0, 255, 255]);
            call(
                &mut restored,
                &mut ctx,
                "glBindFramebuffer",
                &[FRAMEBUFFER, 0],
            )?;
            call(&mut restored, &mut ctx, "glReadPixels", &read)?;
            assert_eq!(ctx.cpu.read_mem(0x3000, 4)?, [255, 0, 0, 255]);
            call(&mut restored, &mut ctx, "glDisable", &[0x0b71])?;
            call(
                &mut restored,
                &mut ctx,
                "glUniform4f",
                &[tint, 0, one, 0, one],
            )?;
            call(&mut restored, &mut ctx, "glDrawArrays", &[4, 0, 3])?;
            call(&mut restored, &mut ctx, "glReadPixels", &read)?;
            assert_eq!(ctx.cpu.read_mem(0x3000, 4)?, [0, 255, 0, 255]);
            assert_eq!(call(&mut restored, &mut ctx, "glGetError", &[])?, 0);
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires native desktop OpenGL with shared contexts"]
    fn checkpoint_retains_deleted_images_and_distinguishes_reused_texture_names() -> Result<()> {
        use pocket_cpu::regs::ArmReg::{R0, R1, R2, R3};
        let ui = NativeRenderer::new(4, 4).map_err(error)?;
        let (mut cpu, mut kernel, _) = crate::bluetooth::tests::setup();
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "libglesv2.dll".into(),
            binding: ImportBinding::Name("glReadPixels".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let call = |renderer: &mut Renderer, ctx: &mut CallCtx<'_>, name, args: &[u32]| {
            for (reg, &value) in [R0, R1, R2, R3].into_iter().zip(args) {
                ctx.cpu.write_reg(reg, value)?;
            }
            write_words(ctx, 0x4000, args.get(4..).unwrap_or_default())?;
            renderer.gl(name, ctx)
        };
        with_shared_context_source(Some(ui.shared_context_source()), || {
            let mut source = Renderer::new(4, 4, 1)?;
            call(&mut source, &mut ctx, "glGenTextures", &[1, 0x1000])?;
            let texture = read_words(&mut ctx, 0x1000, 1)?[0];
            call(
                &mut source,
                &mut ctx,
                "glBindTexture",
                &[TEXTURE_2D, texture],
            )?;
            call(
                &mut source,
                &mut ctx,
                "glTexImage2D",
                &[TEXTURE_2D, 0, RGBA, 4, 4, 0, RGBA, UNSIGNED_BYTE, 0],
            )?;
            call(&mut source, &mut ctx, "glGenRenderbuffers", &[1, 0x1004])?;
            let depth = read_words(&mut ctx, 0x1004, 1)?[0];
            call(
                &mut source,
                &mut ctx,
                "glBindRenderbuffer",
                &[RENDERBUFFER, depth],
            )?;
            call(
                &mut source,
                &mut ctx,
                "glRenderbufferStorage",
                &[RENDERBUFFER, 0x81a5, 4, 4],
            )?;
            call(&mut source, &mut ctx, "glGenFramebuffers", &[3, 0x1010])?;
            let fbos = read_words(&mut ctx, 0x1010, 3)?;
            for &fbo in &fbos[..2] {
                call(
                    &mut source,
                    &mut ctx,
                    "glBindFramebuffer",
                    &[FRAMEBUFFER, fbo],
                )?;
                call(
                    &mut source,
                    &mut ctx,
                    "glFramebufferTexture2D",
                    &[FRAMEBUFFER, 0x8ce0, TEXTURE_2D, texture, 0],
                )?;
                call(
                    &mut source,
                    &mut ctx,
                    "glFramebufferRenderbuffer",
                    &[FRAMEBUFFER, 0x8d00, RENDERBUFFER, depth],
                )?;
            }
            let one = 1f32.to_bits();
            call(&mut source, &mut ctx, "glClearColor", &[0, 0, one, one])?;
            call(&mut source, &mut ctx, "glClearDepthf", &[0.25f32.to_bits()])?;
            call(&mut source, &mut ctx, "glClear", &[0x4100])?;
            call(
                &mut source,
                &mut ctx,
                "glBindFramebuffer",
                &[FRAMEBUFFER, 0],
            )?;
            call(&mut source, &mut ctx, "glDeleteTextures", &[1, 0x1000])?;
            call(&mut source, &mut ctx, "glDeleteRenderbuffers", &[1, 0x1004])?;
            assert_eq!(call(&mut source, &mut ctx, "glIsTexture", &[texture])?, 0);
            assert_eq!(
                call(&mut source, &mut ctx, "glIsRenderbuffer", &[depth])?,
                0
            );
            assert_eq!(source.retained.images.len(), 2);
            // Reuse the deleted guest name for an independent live image. The
            // old FBO attachments still refer to the previous generation.
            call(
                &mut source,
                &mut ctx,
                "glBindTexture",
                &[TEXTURE_2D, texture],
            )?;
            call(
                &mut source,
                &mut ctx,
                "glTexImage2D",
                &[TEXTURE_2D, 0, RGBA, 4, 4, 0, RGBA, UNSIGNED_BYTE, 0],
            )?;
            call(
                &mut source,
                &mut ctx,
                "glBindFramebuffer",
                &[FRAMEBUFFER, fbos[2]],
            )?;
            call(
                &mut source,
                &mut ctx,
                "glFramebufferTexture2D",
                &[FRAMEBUFFER, 0x8ce0, TEXTURE_2D, texture, 0],
            )?;
            call(&mut source, &mut ctx, "glClearColor", &[one, 0, 0, one])?;
            call(&mut source, &mut ctx, "glClear", &[0x4000])?;
            call(
                &mut source,
                &mut ctx,
                "glBindFramebuffer",
                &[FRAMEBUFFER, fbos[0]],
            )?;
            assert_eq!(call(&mut source, &mut ctx, "glGetError", &[])?, 0);
            let saved = source.capture_context().map_err(error)?;
            let mut restored = saved.restore(1).map_err(error)?;
            assert_eq!(call(&mut restored, &mut ctx, "glIsTexture", &[texture])?, 1);
            assert_eq!(
                call(&mut restored, &mut ctx, "glIsRenderbuffer", &[depth])?,
                0
            );
            let read = [0, 0, 1, 1, RGBA, UNSIGNED_BYTE, 0x3000];
            call(&mut restored, &mut ctx, "glReadPixels", &read)?;
            assert_eq!(ctx.cpu.read_mem(0x3000, 4)?, [0, 0, 255, 255]);
            let mut z = 0f32;
            invoke!(&mut restored,"glReadPixels",(0=>i32,0=>i32,1=>i32,1=>i32,0x1902=>u32,0x1406=>u32,&mut z as *mut f32 as *mut c_void=>*mut c_void),());
            assert!((z - 0.25).abs() < 0.0001, "depth={z}");
            call(
                &mut restored,
                &mut ctx,
                "glGetFramebufferAttachmentParameteriv",
                &[FRAMEBUFFER, 0x8ce0, 0x8cd1, 0x3020],
            )?;
            assert_eq!(read_words(&mut ctx, 0x3020, 1)?, [texture]);
            call(&mut restored, &mut ctx, "glClearColor", &[0, one, 0, one])?;
            call(&mut restored, &mut ctx, "glClear", &[0x4000])?;
            call(
                &mut restored,
                &mut ctx,
                "glBindFramebuffer",
                &[FRAMEBUFFER, fbos[1]],
            )?;
            call(&mut restored, &mut ctx, "glReadPixels", &read)?;
            assert_eq!(ctx.cpu.read_mem(0x3000, 4)?, [0, 255, 0, 255]);
            call(
                &mut restored,
                &mut ctx,
                "glBindFramebuffer",
                &[FRAMEBUFFER, fbos[2]],
            )?;
            call(&mut restored, &mut ctx, "glReadPixels", &read)?;
            assert_eq!(ctx.cpu.read_mem(0x3000, 4)?, [255, 0, 0, 255]);
            let saved = restored.capture_context().map_err(error)?;
            let mut twice = saved.restore(1).map_err(error)?;
            call(
                &mut twice,
                &mut ctx,
                "glBindFramebuffer",
                &[FRAMEBUFFER, fbos[1]],
            )?;
            call(&mut twice, &mut ctx, "glReadPixels", &read)?;
            assert_eq!(ctx.cpu.read_mem(0x3000, 4)?, [0, 255, 0, 255]);
            for &fbo in &fbos[..2] {
                call(
                    &mut twice,
                    &mut ctx,
                    "glBindFramebuffer",
                    &[FRAMEBUFFER, fbo],
                )?;
                call(
                    &mut twice,
                    &mut ctx,
                    "glFramebufferTexture2D",
                    &[FRAMEBUFFER, 0x8ce0, TEXTURE_2D, 0, 0],
                )?;
                call(
                    &mut twice,
                    &mut ctx,
                    "glFramebufferRenderbuffer",
                    &[FRAMEBUFFER, 0x8d00, RENDERBUFFER, 0],
                )?;
            }
            assert!(twice.retained.images.is_empty());
            assert_eq!(call(&mut twice, &mut ctx, "glGetError", &[])?, 0);
            Ok(())
        })
    }

    #[test]
    #[cfg(not(target_os = "android"))]
    #[ignore = "requires native desktop OpenGL"]
    fn owned_desktop_context_cold_restores_color_depth_and_stencil_without_a_journal() -> Result<()>
    {
        with_shared_context_source(None, || {
            let mut source = Renderer::new(8, 8, 1)?;
            assert!(
                !source.host.es,
                "owned Desktop contexts must match the UI OpenGL API"
            );
            invoke!(&mut source,"glClearColor",(1.0=>f32,0.0=>f32,1.0=>f32,1.0=>f32),());
            invoke!(&mut source,"glClearDepth",(0.375=>f64),());
            invoke!(&mut source,"glClearStencil",(93=>i32),());
            invoke!(&mut source,"glClear",(0x4000u32|0x0100|0x0400=>u32),());
            let saved = source.capture_context().map_err(error)?;

            let bytes = serde_json::to_vec(&saved).map_err(|e| error(e.to_string()))?;
            drop(saved);
            drop(source);
            let saved: ContextSnapshot =
                serde_json::from_slice(&bytes).map_err(|e| error(e.to_string()))?;
            let mut restored = saved.restore(1).map_err(error)?;
            let mut color = [0u8; 4];
            invoke!(&mut restored,"glReadPixels",(0=>i32,0=>i32,1=>i32,1=>i32,RGBA=>u32,UNSIGNED_BYTE=>u32,color.as_mut_ptr().cast()=>*mut c_void),());
            assert_eq!(color, [255, 0, 255, 255]);
            let mut packed = 0u32;
            invoke!(&mut restored,"glReadPixels",(0=>i32,0=>i32,1=>i32,1=>i32,0x84f9=>u32,0x84fa=>u32,(&mut packed as *mut u32).cast()=>*mut c_void),());
            assert_eq!(packed & 255, 93);
            assert!(((packed >> 8) as f64 / 16777215.0 - 0.375).abs() < 1e-6);
            assert_eq!(invoke!(&mut restored, "glGetError", (), u32), 0);
            Ok(())
        })
    }

    #[test]
    fn reused_client_buffers_skip_equal_bytes_and_limit_partial_uploads() {
        let previous = [1, 2, 3, 4, 5, 6];
        assert_eq!(changed_range(&previous, &previous), None);
        assert_eq!(changed_range(&previous, &[1, 2, 3]), None);
        assert_eq!(changed_range(&previous, &[1, 2, 8, 4, 5]), Some(2..3));
        assert_eq!(changed_range(&previous, &[1, 2, 8, 4, 9]), Some(2..5));
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn programmable_queries_and_texture_copies_preserve_guest_data() -> Result<()> {
        use pocket_cpu::regs::ArmReg::{R0, R1, R2, R3};
        let (mut cpu, mut kernel, _) = crate::bluetooth::tests::setup();
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "libglesv2.dll".into(),
            binding: ImportBinding::Name("glTexSubImage2D".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        let mut renderer = Renderer::new(8, 8, 1)?;
        let mut run = |ctx: &mut CallCtx<'_>, name, args: &[u32]| -> Result<u32> {
            for (reg, &value) in [R0, R1, R2, R3].into_iter().zip(args) {
                ctx.cpu.write_reg(reg, value)?;
            }
            write_words(ctx, 0x4000, args.get(4..).unwrap_or_default())?;
            renderer.gl(name, ctx)
        };

        run(
            &mut ctx,
            "glVertexAttribPointer",
            &[0, 2, 0x1406, 0, 12, 0x2000],
        )?;
        run(&mut ctx, "glGetVertexAttribPointerv", &[0, 0x8645, 0x1000])?;
        run(&mut ctx, "glGetVertexAttribiv", &[0, 0x8624, 0x1004])?;
        assert_eq!(read_words(&mut ctx, 0x1000, 2)?, [0x2000, 12]);

        let source = b"#version 100\nvoid main() { gl_Position = vec4(0.0); }";
        ctx.cpu.write_mem(0x2000, source)?;
        write_words(&mut ctx, 0x1000, &[0x2000, source.len() as u32])?;
        let shader = run(&mut ctx, "glCreateShader", &[0x8b31])?;
        run(&mut ctx, "glShaderSource", &[shader, 1, 0x1000, 0x1004])?;
        run(&mut ctx, "glGetShaderiv", &[shader, 0x8b88, 0x1010])?;
        run(
            &mut ctx,
            "glGetShaderSource",
            &[shader, 256, 0x1014, 0x3000],
        )?;
        assert_eq!(
            read_words(&mut ctx, 0x1010, 2)?,
            [source.len() as u32 + 1, source.len() as u32]
        );
        assert_eq!(ctx.cpu.read_mem(0x3000, source.len() as u32)?, source);
        run(&mut ctx, "glDeleteShader", &[shader])?;

        run(&mut ctx, "glGenTextures", &[1, 0x1000])?;
        let texture = read_words(&mut ctx, 0x1000, 1)?[0];
        run(&mut ctx, "glBindTexture", &[TEXTURE_2D, texture])?;
        run(
            &mut ctx,
            "glTexImage2D",
            &[TEXTURE_2D, 0, RGBA, 1, 2, 0, RGBA, UNSIGNED_BYTE, 0],
        )?;
        run(&mut ctx, "glPixelStorei", &[0x0cf5, 8])?;
        ctx.cpu.write_mem(
            0x2000,
            &[255, 0, 0, 255, 0x55, 0x55, 0x55, 0x55, 0, 255, 0, 255],
        )?;
        run(
            &mut ctx,
            "glTexSubImage2D",
            &[TEXTURE_2D, 0, 0, 0, 1, 2, RGBA, UNSIGNED_BYTE, 0x2000],
        )?;
        run(&mut ctx, "glGenFramebuffers", &[1, 0x1000])?;
        let framebuffer = read_words(&mut ctx, 0x1000, 1)?[0];
        run(&mut ctx, "glBindFramebuffer", &[FRAMEBUFFER, framebuffer])?;
        run(
            &mut ctx,
            "glFramebufferTexture2D",
            &[FRAMEBUFFER, 0x8ce0, TEXTURE_2D, texture, 0],
        )?;
        assert_eq!(
            run(&mut ctx, "glCheckFramebufferStatus", &[FRAMEBUFFER])?,
            0x8cd5
        );
        run(
            &mut ctx,
            "glReadPixels",
            &[0, 0, 1, 2, RGBA, UNSIGNED_BYTE, 0x3000],
        )?;
        assert_eq!(run(&mut ctx, "glGetError", &[])?, 0);
        assert_eq!(
            ctx.cpu.read_mem(0x3000, 8)?,
            [255, 0, 0, 255, 0, 255, 0, 255]
        );
        run(&mut ctx, "glGenTextures", &[1, 0x1000])?;
        let copied = read_words(&mut ctx, 0x1000, 1)?[0];
        run(&mut ctx, "glBindTexture", &[TEXTURE_2D, copied])?;
        run(
            &mut ctx,
            "glCopyTexImage2D",
            &[TEXTURE_2D, 0, RGBA, 0, 0, 1, 2, 0],
        )?;
        run(
            &mut ctx,
            "glCopyTexSubImage2D",
            &[TEXTURE_2D, 0, 0, 0, 0, 1, 1, 1],
        )?;
        run(
            &mut ctx,
            "glFramebufferTexture2D",
            &[FRAMEBUFFER, 0x8ce0, TEXTURE_2D, copied, 0],
        )?;
        run(
            &mut ctx,
            "glReadPixels",
            &[0, 0, 1, 2, RGBA, UNSIGNED_BYTE, 0x3000],
        )?;
        assert_eq!(run(&mut ctx, "glGetError", &[])?, 0);
        assert_eq!(
            ctx.cpu.read_mem(0x3000, 8)?,
            [0, 255, 0, 255, 0, 255, 0, 255]
        );

        Ok(())
    }

    #[test]
    #[ignore = "requires desktop OpenGL"]
    fn programmable_queries_and_copies_work_through_desktop_gl() -> Result<()> {
        let ui = NativeRenderer::new(8, 8).map_err(error)?;
        with_shared_context_source(Some(ui.shared_context_source()), || {
            programmable_queries_and_texture_copies_preserve_guest_data()
        })
    }

    #[test]
    #[ignore = "requires native OpenGL with framebuffer blits"]
    fn programmable_scaling_keeps_window_coordinates_and_reads_logical() -> Result<()> {
        use pocket_cpu::regs::ArmReg::{R0, R1, R2, R3};
        let (mut cpu, mut kernel, _) = crate::bluetooth::tests::setup();
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "libglesv2.dll".into(),
            binding: ImportBinding::Name("glViewport".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        let mut renderer = Renderer::new(640, 480, 7)?;
        assert_eq!(renderer.render_size(), (2560, 1920));
        let run =
            |renderer: &mut Renderer, ctx: &mut CallCtx<'_>, name, args: &[u32]| -> Result<u32> {
                for (reg, &value) in [R0, R1, R2, R3].into_iter().zip(args) {
                    ctx.cpu.write_reg(reg, value)?;
                }
                write_words(ctx, 0x4000, args.get(4..).unwrap_or_default())?;
                renderer.gl(name, ctx)
            };
        run(&mut renderer, &mut ctx, "glViewport", &[0, 0, 640, 480])?;
        run(&mut renderer, &mut ctx, "glGetIntegerv", &[0x0ba2, 0x1000])?;
        assert_eq!(read_words(&mut ctx, 0x1000, 4)?, [0, 0, 640, 480]);
        let mut viewport = [0i32; 4];
        invoke!(&mut renderer, "glGetIntegerv", (0x0ba2 => u32, viewport.as_mut_ptr() => *mut i32), ());
        assert_eq!(viewport, [0, 0, 2560, 1920]);

        run(&mut renderer, &mut ctx, "glEnable", &[0x0c11])?;
        run(&mut renderer, &mut ctx, "glScissor", &[300, 200, 2, 2])?;
        run(
            &mut renderer,
            &mut ctx,
            "glClearColor",
            &[1.0f32.to_bits(), 0, 0, 1.0f32.to_bits()],
        )?;
        run(&mut renderer, &mut ctx, "glClear", &[0x4000])?;
        run(
            &mut renderer,
            &mut ctx,
            "glReadPixels",
            &[300, 200, 1, 1, RGBA, UNSIGNED_BYTE, 0x2000],
        )?;
        assert_eq!(ctx.cpu.read_mem(0x2000, 4)?, [255, 0, 0, 255]);
        assert_eq!(run(&mut renderer, &mut ctx, "glIsEnabled", &[0x0c11])?, 1);
        run(&mut renderer, &mut ctx, "glGenFramebuffers", &[1, 0x1000])?;
        let fbo = read_words(&mut ctx, 0x1000, 1)?[0];
        run(
            &mut renderer,
            &mut ctx,
            "glBindFramebuffer",
            &[FRAMEBUFFER, fbo],
        )?;
        invoke!(&mut renderer, "glGetIntegerv", (0x0ba2 => u32, viewport.as_mut_ptr() => *mut i32), ());
        assert_eq!(viewport, [0, 0, 640, 480]);
        run(
            &mut renderer,
            &mut ctx,
            "glBindFramebuffer",
            &[FRAMEBUFFER, 0],
        )?;
        invoke!(&mut renderer, "glGetIntegerv", (0x0ba2 => u32, viewport.as_mut_ptr() => *mut i32), ());
        assert_eq!(viewport, [0, 0, 2560, 1920]);
        renderer.present(&mut ctx)?;
        assert_eq!(ctx.kernel.framebuffer.logical_size(), (640, 480));
        assert_eq!(run(&mut renderer, &mut ctx, "glGetError", &[])?, 0);
        Ok(())
    }

    #[test]
    #[ignore = "requires native OpenGL with shared-context fences"]
    fn programmable_swap_publishes_gpu_pixels_and_defers_readback() -> Result<()> {
        let ui = NativeRenderer::new(8, 8).map_err(error)?;
        let source = ui.shared_context_source();
        let (mut cpu, mut kernel, _) = crate::bluetooth::tests::setup();
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "libegl.dll".into(),
            binding: ImportBinding::Name("eglSwapBuffers".into()),
            friendly_name: None,
        };
        let mut call = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        source.request_window_depth(true);
        with_shared_context_source(Some(source.clone()), || {
            crate::gles::with_shared_frame_export(Arc::new(AtomicBool::new(true)), || {
                let mut renderer = Renderer::new(8, 8, 2)?;
                // A different native context can become current on the worker.
                // The GL entry point must rebind the renderer before drawing.
                let foreign = ProgrammableHost::new_programmable().map_err(error)?;
                use pocket_cpu::regs::ArmReg::{R0, R1, R2, R3};
                for (reg, value) in [(R0, 1.0f32.to_bits()), (R1, 0), (R2, 0), (R3, 0)] {
                    call.cpu.write_reg(reg, value)?;
                }
                renderer.gl("glClearColor", &mut call)?;
                drop(foreign);
                call.cpu.write_reg(R0, 0x4000)?;
                renderer.gl("glClear", &mut call)?;
                call.cpu.write_reg(R0, 0x0d05)?; // GL_PACK_ALIGNMENT
                call.cpu.write_reg(R1, 8)?;
                renderer.gl("glPixelStorei", &mut call)?;
                call.cpu.write_mem(0x2000, &[0x55; 12])?;
                for (reg, value) in [(R0, 0), (R1, 0), (R2, 1), (R3, 2)] {
                    call.cpu.write_reg(reg, value)?;
                }
                write_words(&mut call, 0x4000, &[RGBA, UNSIGNED_BYTE, 0x2000])?;
                renderer.gl("glReadPixels", &mut call)?;
                assert_eq!(
                    call.cpu.read_mem(0x2000, 12)?,
                    [255, 0, 0, 0, 0x55, 0x55, 0x55, 0x55, 255, 0, 0, 0],
                );
                renderer.present(&mut call)?;
                assert!(renderer.readback.is_empty());
                assert!(!call.kernel.framebuffer.cpu_resident());
                let frame = crate::gles::take_shared_window_frame(&call.kernel.framebuffer)
                    .expect("programmable swap must publish a shared frame");
                assert_eq!(frame.size(), (16, 16));
                assert!(frame.has_depth());
                assert!(frame.belongs_to_source(&source));

                // Changing the renderer's window must leave the snapshot intact.
                invoke!(&mut renderer, "glClearColor", (0.0 => f32, 1.0 => f32, 0.0 => f32, 1.0 => f32), ());
                invoke!(&mut renderer, "glClear", (0x4000 => u32), ());
                let pixels = &call.kernel.framebuffer.cpu().map_err(error)?.pixels;
                assert!(pixels.chunks_exact(2).all(|pixel| pixel == [0, 248]));
                Ok(())
            })
        })
    }
}
