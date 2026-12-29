//! Render passes share one context and texture cache. A scratch framebuffer
//! borrows its attachments. Only checkpoints need to read them back.
use super::*;
use crate::raster::{Stencil, StencilTest};
pub(super) const PACKED: u32 = 0x88f0;
const FBO: u32 = 0x8d40;
const RBO: u32 = 0x8d41;
const COLOR: u32 = 0x8ce0;
const DEPTH: u32 = 0x8d00;
const STENCIL: u32 = 0x8d20;

#[derive(Clone, Copy)]
pub struct AttachmentKeys {
    pub color: u32,
    pub depth: u32,
    /// Context-local texture name and mip level, never a host GL name.
    pub texture: Option<(u32, u32)>,
}
#[derive(Default)]
pub(super) struct Attachments {
    fbo: u32,
    bound: Option<(u32, i32, u32, bool)>,
    colors: HashMap<u32, u32>,
    depths: HashMap<u32, DepthStorage>,
    pub(super) resident: HashSet<u32>,
    primary: Option<Primary>,
    stencil: Option<StencilApi>,
    stencil_enabled: bool,
}
struct DepthStorage {
    id: u32,
    size: (u32, u32),
    packed: bool,
}
struct Primary {
    fbo: u32,
    width: u32,
    height: u32,
    scale: u32,
    rgb565: bool,
    depth_format: u32,
    dirty: bool,
}
#[derive(Clone, Copy)]
struct StencilApi {
    mask: unsafe extern "system" fn(u32),
    clear: unsafe extern "system" fn(i32),
    func: unsafe extern "system" fn(u32, i32, u32),
    op: unsafe extern "system" fn(u32, u32, u32),
}
impl StencilApi {
    fn load(host: &Host) -> Option<Self> {
        let mask = host.load(c"glStencilMask");
        let clear = host.load(c"glClearStencil");
        let func = host.load(c"glStencilFunc");
        let op = host.load(c"glStencilOp");
        if mask.is_null() || clear.is_null() || func.is_null() || op.is_null() {
            return None;
        }
        // All four functions are core GL and ES entry points.
        unsafe {
            Some(Self {
                mask: std::mem::transmute::<*mut c_void, unsafe extern "system" fn(u32)>(mask),
                clear: std::mem::transmute::<*mut c_void, unsafe extern "system" fn(i32)>(clear),
                func: std::mem::transmute::<*mut c_void, unsafe extern "system" fn(u32, i32, u32)>(
                    func,
                ),
                op: std::mem::transmute::<*mut c_void, unsafe extern "system" fn(u32, u32, u32)>(
                    op,
                ),
            })
        }
    }
}
fn op(n: u32) -> u32 {
    match n {
        2 => 0,
        3 => 0x1e01,
        4 => 0x1e02,
        5 => 0x1e03,
        6 => 0x150a,
        7 => 0x8507,
        8 => 0x8508,
        _ => 0x1e00,
    }
}
impl Renderer {
    pub fn supports_attachments(&mut self) -> bool {
        if self.attachments.stencil.is_some() {
            return true;
        }
        if self.host.make_current().is_err() {
            return false;
        }
        if self.host.es {
            let version = unsafe { (self.gl.GetString)(0x1f02) };
            if version.is_null()
                || !unsafe { std::ffi::CStr::from_ptr(version.cast()) }
                    .to_bytes()
                    .starts_with(b"OpenGL ES 3.")
            {
                return false;
            }
        } else if self.host.load(c"glGetTexImage").is_null()
            || self.host.load(c"glBlitFramebuffer").is_null()
        {
            return false;
        }
        self.attachments.stencil = StencilApi::load(&self.host);
        self.attachments.stencil.is_some()
    }
    pub fn enable_packed_depth(&mut self) -> Result<(), String> {
        if !self.supports_attachments() {
            return Err("packed depth unavailable".into());
        }
        let (w, h) = (
            self.width / self.render_scale,
            self.height / self.render_scale,
        );
        self.depth_format = PACKED;
        self.width = 0;
        self.resize(w, h)?;
        self.clear_stencil(0)
    }
    pub fn set_stencil_test(&mut self, test: Option<StencilTest>) -> Result<(), String> {
        if test.is_none() && !self.attachments.stencil_enabled {
            return Ok(());
        }
        self.host.make_current()?;
        unsafe {
            self.toggle(GL_STENCIL_TEST, test.is_some());
            self.attachments.stencil_enabled = test.is_some();
            if let Some(t) = test {
                let api = self
                    .attachments
                    .stencil
                    .ok_or("stencil functions unavailable")?;
                (api.mask)(u32::from(t.write_mask));
                (api.func)(
                    compare(t.comparison),
                    i32::from(t.reference),
                    u32::from(t.read_mask),
                );
                (api.op)(op(t.fail), op(t.depth_fail), op(t.pass));
            }
        }
        Ok(())
    }
    pub fn clear_stencil(&mut self, value: u8) -> Result<(), String> {
        self.clear_stencil_region(value, None)
    }
    pub fn clear_stencil_region(
        &mut self,
        value: u8,
        scissor: Option<(i32, i32, i32, i32)>,
    ) -> Result<(), String> {
        self.host.make_current()?;
        let api = self
            .attachments
            .stencil
            .ok_or("stencil functions unavailable")?;
        unsafe {
            (self.gl.BindFramebuffer)(FBO, self.fbo);
            self.scissor(scissor);
            (api.mask)(255);
            (api.clear)(value.into());
            (self.gl.Clear)(GL_STENCIL_BUFFER_BIT);
            self.pipeline = None;
            self.check()
        }
    }
    fn allocate_color(
        &mut self,
        t: &RenderTarget,
        texture: Option<&Texture>,
    ) -> Result<u32, String> {
        let mut id = 0;
        unsafe {
            (self.gl.GenTextures)(1, &mut id);
            if id == 0 {
                return Err("color texture allocation failed".into());
            }
            (self.gl.BindTexture)(GL_TEXTURE_2D, id);
            self.params(
                Filter::Nearest,
                Filter::Nearest,
                Wrap::ClampToEdge,
                Wrap::ClampToEdge,
            );
            (self.gl.PixelStorei)(0x0cf5, 1);
            let levels = texture.map_or(1, |v| v.max_level.saturating_add(1));
            if self.native_max_level {
                (self.gl.TexParameteri)(
                    GL_TEXTURE_2D,
                    GL_TEXTURE_MAX_LEVEL_SGIS,
                    (levels - 1) as i32,
                );
            }
            let result = (|| {
                for level in 0..levels {
                    let (w, h, bytes) = if let Some(v) = texture {
                        (
                            (v.width >> level).max(1),
                            (v.height >> level).max(1),
                            v.rgba_level(level).ok_or("missing target level")?,
                        )
                    } else {
                        (
                            t.width,
                            t.height,
                            std::borrow::Cow::Borrowed(t.color.as_slice()),
                        )
                    };
                    if bytes.len() != w as usize * h as usize * 4 {
                        return Err("invalid color attachment".into());
                    }
                    let packed;
                    let (format, kind, ptr) = if t.rgb565 {
                        packed = bytes
                            .chunks_exact(4)
                            .map(|p| {
                                u16::from(p[0] >> 3) << 11
                                    | u16::from(p[1] >> 2) << 5
                                    | u16::from(p[2] >> 3)
                            })
                            .collect::<Vec<_>>();
                        (GL_RGB, GL_UNSIGNED_SHORT_5_6_5, packed.as_ptr().cast())
                    } else {
                        (GL_RGBA, GL_UNSIGNED_BYTE, bytes.as_ptr().cast())
                    };
                    (self.gl.TexImage2D)(
                        GL_TEXTURE_2D,
                        level as i32,
                        if t.rgb565 { 0x8d62 } else { GL_RGBA as i32 },
                        w as i32,
                        h as i32,
                        0,
                        format,
                        kind,
                        ptr,
                    );
                }
                self.check()
            })();
            if let Err(e) = result {
                (self.gl.DeleteTextures)(1, &id);
                return Err(e);
            }
        }
        Ok(id)
    }
    fn color_attachment(
        &mut self,
        keys: AttachmentKeys,
        t: &RenderTarget,
        texture: Option<&Texture>,
    ) -> Result<(u32, i32), String> {
        if let Some((name, level)) = keys.texture {
            let tex = texture.ok_or("missing render texture")?;
            if tex.max_level
                > tex
                    .width
                    .max(tex.height)
                    .checked_ilog2()
                    .ok_or("empty texture")?
                || level > tex.max_level
                || ((tex.width >> level).max(1), (tex.height >> level).max(1))
                    != (t.width, t.height)
            {
                return Err("invalid render texture dimensions".into());
            }
            if !self.attachments.resident.contains(&name) {
                let id = self.allocate_color(t, Some(tex))?;
                self.evict_texture(name);
                self.textures.insert(name, (id, tex.revision));
                self.attachments.resident.insert(name);
            }
            Ok((
                self.textures.get(&name).ok_or("lost render texture")?.0,
                level as i32,
            ))
        } else {
            if let Some(&id) = self.attachments.colors.get(&keys.color) {
                return Ok((id, 0));
            }
            let id = self.allocate_color(t, None)?;
            self.attachments.colors.insert(keys.color, id);
            Ok((id, 0))
        }
    }
    fn depth_attachment(&mut self, key: u32, t: &RenderTarget) -> Result<u32, String> {
        if key == 0 {
            return Ok(0);
        }
        if let Some(z) = self.attachments.depths.get(&key) {
            if z.size != (t.width, t.height) || z.packed != t.stencil.is_some() {
                return Err("depth attachment changed".into());
            }
            return Ok(z.id);
        }
        let (w, h) = (t.width as i32, t.height as i32);
        let format = if t.stencil.is_some() { PACKED } else { 0x81a5 };
        let mut plane = checkpoint_transfer::Plane::new(w, h, format)?;
        if t.depth.len() != plane.bytes.len() / 4
            || t.stencil
                .as_ref()
                .is_some_and(|s| s.pixels.len() != t.depth.len())
        {
            return Err("invalid depth attachment".into());
        }
        for (i, p) in plane.bytes.chunks_exact_mut(4).enumerate() {
            let z = t.depth[i].clamp(0., 1.);
            let bits = if let Some(s) = &t.stencil {
                ((z * 16777215.).round() as u32) << 8 | u32::from(s.pixels[i])
            } else {
                (z * 65535.).round() as u32 * 65537
            };
            p.copy_from_slice(&bits.to_le_bytes());
        }
        let mut id = 0;
        unsafe {
            if self.host.es {
                (self.gl.GenRenderbuffers)(1, &mut id);
                (self.gl.BindRenderbuffer)(RBO, id);
                (self.gl.RenderbufferStorage)(RBO, format, w, h);
                if let Err(e) = self
                    .check()
                    .and_then(|_| checkpoint_transfer::restore_renderbuffer(&self.host, id, &plane))
                {
                    (self.gl.DeleteRenderbuffers)(1, &id);
                    return Err(e);
                }
            } else {
                (self.gl.GenTextures)(1, &mut id);
                (self.gl.BindTexture)(GL_TEXTURE_2D, id);
                self.params(
                    Filter::Nearest,
                    Filter::Nearest,
                    Wrap::ClampToEdge,
                    Wrap::ClampToEdge,
                );
                (self.gl.TexImage2D)(
                    GL_TEXTURE_2D,
                    0,
                    format as i32,
                    w,
                    h,
                    0,
                    plane.format,
                    plane.kind,
                    plane.bytes.as_ptr().cast(),
                );
                if let Err(e) = self.check() {
                    (self.gl.DeleteTextures)(1, &id);
                    return Err(e);
                }
            }
        }
        self.attachments.depths.insert(
            key,
            DepthStorage {
                id,
                size: (t.width, t.height),
                packed: t.stencil.is_some(),
            },
        );
        Ok(id)
    }
    fn bind_scratch(
        &mut self,
        color: u32,
        level: i32,
        depth: u32,
        packed: bool,
    ) -> Result<(), String> {
        unsafe {
            if self.attachments.fbo == 0 {
                (self.gl.GenFramebuffers)(1, &mut self.attachments.fbo);
            }
            if self.attachments.fbo == 0 {
                return Err("framebuffer allocation failed".into());
            }
            (self.gl.BindFramebuffer)(FBO, self.attachments.fbo);
            let binding = (color, level, depth, packed);
            if self.attachments.bound == Some(binding) {
                return Ok(());
            }
            self.attachments.bound = None;
            (self.gl.FramebufferTexture2D)(FBO, COLOR, GL_TEXTURE_2D, color, level);
            for (point, id) in [(DEPTH, depth), (STENCIL, if packed { depth } else { 0 })] {
                if self.host.es {
                    (self.gl.FramebufferRenderbuffer)(FBO, point, RBO, id)
                } else {
                    (self.gl.FramebufferTexture2D)(FBO, point, GL_TEXTURE_2D, id, 0)
                }
            }
            if (self.gl.CheckFramebufferStatus)(FBO) != 0x8cd5 {
                (self.gl.BindFramebuffer)(FBO, self.fbo);
                return Err("unsupported framebuffer combination".into());
            }
            self.check()?;
            self.attachments.bound = Some(binding);
            Ok(())
        }
    }
    pub(crate) fn begin_pass(
        &mut self,
        keys: AttachmentKeys,
        t: &RenderTarget,
        texture: Option<&Texture>,
    ) -> Result<(), String> {
        if self.attachments.primary.is_some() || !self.supports_attachments() {
            return Err("GPU render pass unavailable".into());
        }
        self.host.make_current()?;
        unsafe {
            (self.gl.ActiveTexture)(GL_TEXTURE0);
        }
        let (color, level) = self.color_attachment(keys, t, texture)?;
        let depth = self.depth_attachment(keys.depth, t)?;
        self.bind_scratch(color, level, depth, t.stencil.is_some())?;
        self.attachments.primary = Some(Primary {
            fbo: self.fbo,
            width: self.width,
            height: self.height,
            scale: self.render_scale,
            rgb565: self.rgb565,
            depth_format: self.depth_format,
            dirty: self.dirty,
        });
        self.fbo = self.attachments.fbo;
        self.width = t.width;
        self.height = t.height;
        self.render_scale = 1;
        self.rgb565 = t.rgb565;
        self.depth_format = if t.stencil.is_some() { PACKED } else { 0x81a5 };
        self.pipeline = None;
        self.destination_valid_channels = 0;
        Ok(())
    }
    pub fn in_attachment_pass(&self) -> bool {
        self.attachments.primary.is_some()
    }
    pub fn end_pass(&mut self) {
        if let Some(p) = self.attachments.primary.take() {
            self.fbo = p.fbo;
            self.width = p.width;
            self.height = p.height;
            self.render_scale = p.scale;
            self.rgb565 = p.rgb565;
            self.depth_format = p.depth_format;
            self.dirty = p.dirty;
            self.pipeline = None;
            self.destination_valid_channels = 0;
        }
    }
    fn read_color(
        &mut self,
        id: u32,
        level: u32,
        w: u32,
        h: u32,
        pixels: &mut [u8],
    ) -> Result<(), String> {
        if pixels.len() != w as usize * h as usize * 4 {
            return Err("invalid snapshot color length".into());
        }
        self.host.make_current()?;
        self.bind_scratch(id, level as i32, 0, false)?;
        unsafe {
            (self.gl.ReadPixels)(
                0,
                0,
                w as i32,
                h as i32,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                pixels.as_mut_ptr().cast(),
            );
            (self.gl.BindFramebuffer)(FBO, self.fbo);
            self.check()
        }
    }
    pub fn capture_color(&mut self, key: u32, t: &mut RenderTarget) -> Result<(), String> {
        if let Some(&id) = self.attachments.colors.get(&key) {
            self.read_color(id, 0, t.width, t.height, &mut t.color)?
        }
        Ok(())
    }
    pub(crate) fn capture_textures(
        &mut self,
        textures: &mut HashMap<u32, Texture>,
    ) -> Result<(), String> {
        for name in self
            .attachments
            .resident
            .iter()
            .copied()
            .collect::<Vec<_>>()
        {
            self.capture_texture(name, textures)?;
        }
        Ok(())
    }
    pub(crate) fn capture_texture(
        &mut self,
        name: u32,
        textures: &mut HashMap<u32, Texture>,
    ) -> Result<(), String> {
        // A CPU write invalidates the entire GL texture, including its other levels.
        if self.attachments.resident.contains(&name) {
            let id = self.textures.get(&name).ok_or("lost GPU texture")?.0;
            let t = textures.get_mut(&name).ok_or("lost guest texture")?;
            self.read_color(id, 0, t.width, t.height, &mut t.rgba)?;
            for (&level, (w, h, pixels)) in &mut t.mipmaps {
                self.read_color(id, level, *w, *h, pixels)?
            }
        }
        Ok(())
    }
    pub fn capture_depth(
        &self,
        key: u32,
        size: (u32, u32),
        pixels: &mut [f32],
        mut stencil: Option<&mut Stencil>,
    ) -> Result<(), String> {
        let Some(storage) = self.attachments.depths.get(&key) else {
            return Ok(());
        };
        // glGetTexImage writes the entire allocation regardless of the requested size.
        if size != storage.size
            || storage.packed != stencil.is_some()
            || pixels.len() != size.0 as usize * size.1 as usize
            || stencil
                .as_ref()
                .is_some_and(|s| s.pixels.len() != pixels.len())
        {
            return Err("depth checkpoint layout mismatch".into());
        }
        let id = storage.id;
        let format = if stencil.is_some() { PACKED } else { 0x81a5 };
        let (w, h) = (size.0 as i32, size.1 as i32);
        let plane = if self.host.es {
            checkpoint_transfer::capture_renderbuffer(&self.host, id, w, h, format)?
        } else {
            self.host.make_current()?;
            let ptr = self.host.load(c"glGetTexImage");
            if ptr.is_null() {
                return Err("depth readback unavailable".into());
            }
            let mut plane = checkpoint_transfer::Plane::new(w, h, format)?;
            unsafe {
                let get: unsafe extern "system" fn(u32, i32, u32, u32, *mut c_void) =
                    std::mem::transmute(ptr);
                (self.gl.BindTexture)(GL_TEXTURE_2D, id);
                get(
                    GL_TEXTURE_2D,
                    0,
                    plane.format,
                    plane.kind,
                    plane.bytes.as_mut_ptr().cast(),
                );
                self.check()?;
            }
            plane
        };
        for (i, (dst, p)) in pixels
            .iter_mut()
            .zip(plane.bytes.chunks_exact(4))
            .enumerate()
        {
            let v = u32::from_le_bytes(p.try_into().unwrap());
            *dst = if let Some(s) = stencil.as_mut() {
                s.pixels[i] = v as u8;
                (v >> 8) as f32 / 16777215.
            } else {
                v as f32 / u32::MAX as f32
            };
        }
        Ok(())
    }
    // A non-current FBO can otherwise keep deleted images alive until the
    // next switch, even when their numeric names have already been reused.
    pub(super) fn retire_scratch(&mut self) {
        if self.attachments.fbo != 0 {
            unsafe {
                (self.gl.DeleteFramebuffers)(1, &self.attachments.fbo);
            }
            self.attachments.fbo = 0;
            self.attachments.bound = None;
        }
    }
    pub fn release_attachment(&mut self, key: u32) {
        if !self.attachments.colors.contains_key(&key)
            && !self.attachments.depths.contains_key(&key)
        {
            return;
        }
        if self.host.make_current().is_err() {
            return;
        }
        unsafe {
            self.retire_scratch();
            if let Some(id) = self.attachments.colors.remove(&key) {
                (self.gl.DeleteTextures)(1, &id);
            }
            if let Some(DepthStorage { id, .. }) = self.attachments.depths.remove(&key) {
                if self.host.es {
                    (self.gl.DeleteRenderbuffers)(1, &id)
                } else {
                    (self.gl.DeleteTextures)(1, &id)
                }
            }
        }
    }
    /// A clear of one target cannot reconstruct pixels held only in other
    /// GPU images. Preserve these resources until explicit recovery or reset.
    pub fn has_offscreen_data(&self) -> bool {
        let a = &self.attachments;
        a.primary.is_some()
            || !a.resident.is_empty()
            || !a.colors.is_empty()
            || !a.depths.is_empty()
    }

    pub fn discard_offscreen_cache(&mut self) -> Result<(), String> {
        self.host.make_current()?;
        let names = self
            .attachments
            .resident
            .iter()
            .copied()
            .collect::<Vec<_>>();
        self.delete_textures(&names);
        self.set_stencil_test(None)?;
        self.release_attachments();
        Ok(())
    }
    pub(super) fn release_attachments(&mut self) {
        let a = std::mem::take(&mut self.attachments);
        unsafe {
            (self.gl.DeleteFramebuffers)(1, &a.fbo);
            for id in a.colors.values() {
                (self.gl.DeleteTextures)(1, id)
            }
            for DepthStorage { id, .. } in a.depths.values() {
                if self.host.es {
                    (self.gl.DeleteRenderbuffers)(1, id)
                } else {
                    (self.gl.DeleteTextures)(1, id)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packed(es: bool) {
        let mut r = Renderer::new(8, 8).unwrap();
        assert_eq!(r.host.es, es);
        r.set_surface_rgb565(true).unwrap();
        r.enable_packed_depth().unwrap();
        r.clear_stencil(173).unwrap();
        let frame = r.capture_native_surface().unwrap();
        let mut restored = frame.build_renderer(8, 8, 1, GlesDriver::Generic).unwrap();
        let frame2 = restored.capture_native_surface().unwrap();
        assert!(frame2.stencil_matches(173));
        let mut t = RenderTarget::new(4, 4);
        t.stencil = Some(Stencil {
            pixels: vec![31; 16],
            test: None,
        });
        t.depth.fill(0.25);
        let keys = AttachmentKeys {
            color: 1,
            depth: 2,
            texture: None,
        };
        restored.begin_pass(keys, &t, None).unwrap();
        assert!(restored.has_offscreen_data());
        restored.end_pass();
        t.depth.fill(0.);
        t.stencil.as_mut().unwrap().pixels.fill(0);
        restored
            .capture_depth(2, (4, 4), &mut t.depth, t.stencil.as_mut())
            .unwrap();
        assert!(t.depth.iter().all(|v| (*v - 0.25).abs() < 0.00001));
        assert_eq!(t.stencil.unwrap().pixels, [31; 16]);
        restored.release_attachment(1);
        restored.release_attachment(2);
        assert!(!restored.has_offscreen_data());
        assert!(restored.attachments.colors.is_empty() && restored.attachments.depths.is_empty());
    }
    #[test]
    #[ignore = "requires desktop GL"]
    fn packed_gl() {
        packed(false)
    }
    #[cfg(unix)]
    #[test]
    #[ignore = "requires ES 3"]
    fn packed_es() {
        let host = Host::new_programmable().unwrap();
        with_shared_context_source(Some(host.shared_source()), || packed(true))
    }
}
