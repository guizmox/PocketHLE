//! Offscreen passes borrow the display renderer and preserve device state.
use super::*;
use pocket_gles::{
    context::SurfaceBuffers,
    raster::{RenderTarget, Stencil, StencilTest},
};

impl Device {
    pub fn enable_stencil(&mut self) -> Result<(), Error> {
        if !self.depth_surface {
            return Err(Error::Unsupported);
        }
        if let Some(gpu) = self.context.attachment_renderer() {
            if let Err(e) = gpu.enable_packed_depth() {
                log::warn!("D3DM packed depth unavailable, using software: {e}");
                self.context.release_gpu();
                self.context.disable_gpu();
            }
        }
        self.context.target.stencil = Some(Stencil {
            pixels: vec![0; self.context.target.depth.len()],
            test: None,
        });
        Ok(())
    }
    pub fn attachment_tests(&self) -> (bool, Option<StencilTest>) {
        (
            self.context.state.depth_test,
            self.context.target.stencil.as_ref().and_then(|s| s.test),
        )
    }
    pub fn has_depth_surface(&self) -> bool {
        self.depth_surface
    }
    pub fn apply_stencil(&mut self, state: [u32; 8], mask: u8) -> Result<(), Error> {
        self.set_attachment_tests(self.context.state.depth_test, stencil_test(state, mask)?)
    }
    pub fn set_attachment_tests(
        &mut self,
        depth: bool,
        test: Option<StencilTest>,
    ) -> Result<(), Error> {
        if let Some(s) = self.context.target.stencil.as_mut() {
            s.test = test;
        } else if test.is_some() {
            return Err(Error::InvalidCall);
        }
        if let Some(gpu) = self.context.attachment_renderer() {
            if test.is_some() && !gpu.supports_attachments() {
                return Err(Error::Unsupported);
            }
            gpu.set_stencil_test(test).map_err(|_| Error::Renderer)?;
        }
        self.set_depth_test(depth && self.depth_surface)
    }
    pub fn clear_attachments(
        &mut self,
        color: Option<u32>,
        depth: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<(), Error> {
        self.clear_region(color, depth, stencil, None)
    }
    /// Input rectangles use top-left device coordinates. Offscreen GL passes
    /// already reflect Y to make texture row zero the top row.
    pub fn clear_region(
        &mut self,
        color: Option<u32>,
        depth: Option<f32>,
        stencil: Option<u8>,
        area: Option<[u32; 4]>,
    ) -> Result<(), Error> {
        let target = &self.context.target;
        let (width, height) = (target.width, target.height);
        let [x, y, w, h] = area.unwrap_or([0, 0, width, height]);
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|r| r > width)
            || y.checked_add(h).is_none_or(|b| b > height)
        {
            return Err(Error::InvalidCall);
        }
        let flipped = area.is_some()
            && self
                .context
                .attachment_renderer()
                .is_some_and(|gpu| gpu.in_attachment_pass());
        let gl_y = if flipped { y } else { height - y - h };
        let scissor = area.map(|_| (x as i32, gl_y as i32, w as i32, h as i32));
        if stencil.is_some() && self.context.target.stencil.is_none() {
            return Err(Error::InvalidCall);
        }
        if color.is_some() || depth.is_some() {
            let saved = std::mem::replace(&mut self.context.state.scissor, scissor);
            let result = self.clear(color, depth);
            self.context.state.scissor = saved;
            result?;
        }
        if let Some(v) = stencil {
            if let Some(gpu) = self.context.attachment_renderer() {
                if !gpu.supports_attachments() {
                    return Err(Error::Unsupported);
                }
                gpu.clear_stencil_region(v, scissor)
                    .map_err(|_| Error::Renderer)?;
            } else {
                let pixels = &mut self
                    .context
                    .target
                    .stencil
                    .as_mut()
                    .ok_or(Error::InvalidCall)?
                    .pixels;
                for row in y..y + h {
                    let start = (row * width + x) as usize;
                    pixels[start..start + w as usize].fill(v);
                }
            }
        }
        Ok(())
    }
    /// The fixed-function renderer uses bottom-left viewport coordinates.
    /// Offscreen GL projection already compensates for the inverted Y axis.
    pub fn with_viewport<T>(
        &mut self,
        rect: [u32; 4],
        range: [f32; 2],
        transformed: bool,
        draw: impl FnOnce(&mut Device) -> T,
    ) -> Result<T, Error> {
        let [x, y, w, h] = rect;
        let target = &self.context.target;
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|r| r > target.width)
            || y.checked_add(h).is_none_or(|b| b > target.height)
            || !range.iter().all(|v| (0.0..=1.0).contains(v))
            || range[0] > range[1]
        {
            return Err(Error::InvalidCall);
        }
        let bottom = target.height - y - h;
        let y = if self
            .context
            .attachment_renderer()
            .is_some_and(|gpu| gpu.in_attachment_pass())
        {
            y
        } else {
            bottom
        };
        let state = &mut self.context.state;
        let saved = (state.viewport, state.depth_range, state.scissor);
        let area = (x as i32, y as i32, w as i32, h as i32);
        if transformed {
            state.scissor = Some(area);
        } else {
            state.viewport = area;
            state.depth_range = (range[0], range[1]);
        }
        let result = draw(self);
        let state = &mut self.context.state;
        (state.viewport, state.depth_range, state.scissor) = saved;
        Ok(result)
    }
    pub fn set_depth_comparison(&mut self, cmp: u32) -> Result<(), Error> {
        if !(1..=8).contains(&cmp) {
            return Err(Error::InvalidCall);
        }
        self.context.set_depth_func(pocket_gles::GL_NEVER + cmp - 1);
        self.check()
    }
    pub fn use_software_targets(&mut self) -> Result<(), Error> {
        if let Some(gpu) = self.context.attachment_renderer() {
            gpu.discard_offscreen_cache().map_err(|_| Error::Renderer)?;
        }
        self.software_targets = true;
        Ok(())
    }
    pub fn accelerated_targets(&mut self) -> bool {
        !self.software_targets
            && self
                .context
                .attachment_renderer()
                .is_some_and(|g| g.supports_attachments())
    }
    pub fn release_attachment(&mut self, key: u32) {
        if let Some(g) = self.context.attachment_renderer() {
            g.release_attachment(key)
        }
    }
    pub fn capture_texture(&mut self, texture: &Texture) -> Result<(), Error> {
        if !self.owns_texture(texture) {
            return Err(Error::InvalidCall);
        }
        self.context
            .capture_render_texture(texture.name)
            .map_err(|_| Error::Renderer)
    }
    pub fn capture_attachments(&mut self) -> Result<(), String> {
        self.context.capture_render_textures()
    }
    pub fn capture_color(&mut self, key: u32, target: &mut RenderTarget) -> Result<(), String> {
        if let Some(g) = self.context.attachment_renderer() {
            g.capture_color(key, target)?
        }
        Ok(())
    }
    pub fn capture_depth(
        &mut self,
        key: u32,
        size: (u32, u32),
        pixels: &mut [f32],
        stencil: Option<&mut Stencil>,
    ) -> Result<(), String> {
        if let Some(g) = self.context.attachment_renderer() {
            g.capture_depth(key, size, pixels, stencil)?
        }
        Ok(())
    }
    pub fn with_target<T>(
        &mut self,
        keys: pocket_gles::gpu::AttachmentKeys,
        target: &mut RenderTarget,
        draw: impl FnOnce(&mut Device) -> T,
    ) -> Result<T, Error> {
        let mut parked = SurfaceBuffers::new(0, 0);
        let accelerated = self.accelerated_targets();
        let mut policy = false;
        let saved = (self.projection, self.cull);
        if accelerated {
            self.context
                .begin_attachment_pass(keys, target)
                .map_err(|e| {
                    log::warn!("D3DM target unavailable: {e}");
                    Error::Renderer
                })?;
            std::mem::swap(&mut self.context.target, target);
            // Texture row zero is the D3DM top row. Reflect clip-space Y
            // once during rendering, keeping winding and sampling consistent.
            for i in [1, 5, 9, 13] {
                self.projection[i] = -self.projection[i];
            }
            self.cull = match self.cull {
                Cull::None => Cull::None,
                Cull::Clockwise => Cull::CounterClockwise,
                Cull::CounterClockwise => Cull::Clockwise,
            };
        } else {
            std::mem::swap(&mut parked.target, target);
            self.context.swap_software_surface(&mut parked, &mut policy);
        }
        let old = self.context.state.viewport;
        let old_depth = self.depth_surface;
        self.depth_surface = !self.context.target.depth.is_empty();
        self.context.state.viewport = (
            0,
            0,
            self.context.target.width as i32,
            self.context.target.height as i32,
        );
        let result = draw(self);
        self.context.state.viewport = old;
        self.depth_surface = old_depth;
        if accelerated {
            (self.projection, self.cull) = saved;
            std::mem::swap(&mut self.context.target, target);
            self.context
                .attachment_renderer()
                .ok_or(Error::Renderer)?
                .end_pass();
        } else {
            self.context.swap_software_surface(&mut parked, &mut policy);
            std::mem::swap(&mut parked.target, target);
        }
        Ok(result)
    }
    /// Explicit guest mip chains must never be regenerated by a sampler.
    pub fn upload_levels(
        &mut self,
        width: u32,
        height: u32,
        mut levels: Vec<Vec<u8>>,
    ) -> Result<Texture, Error> {
        Texture::storage_bytes(width, height)?;
        if levels.is_empty() || levels.len() > width.max(height).ilog2() as usize + 1 {
            return Err(Error::InvalidCall);
        }
        for (i, pixels) in levels.iter().enumerate() {
            if pixels.len() != ((width >> i).max(1) * (height >> i).max(1) * 4) as usize {
                return Err(Error::InvalidCall);
            }
        }
        let texture = self.upload_rgba(width, height, std::mem::take(&mut levels[0]))?;
        let image = self
            .context
            .textures
            .get_mut(&texture.name)
            .ok_or(Error::Renderer)?;
        image.max_level = levels.len() as u32 - 1;
        for (i, pixels) in levels.into_iter().enumerate().skip(1) {
            image.set_level(i as u32, (width >> i).max(1), (height >> i).max(1), pixels);
        }
        Ok(texture)
    }
    pub fn update_level(
        &mut self,
        texture: &Texture,
        level: u32,
        pixels: &[u8],
    ) -> Result<(), Error> {
        if !self.owns_texture(texture) {
            return Err(Error::InvalidCall);
        }
        let image = self
            .context
            .textures
            .get_mut(&texture.name)
            .ok_or(Error::InvalidCall)?;
        let dst = if level == 0 {
            &mut image.rgba
        } else {
            &mut image.mipmaps.get_mut(&level).ok_or(Error::InvalidCall)?.2
        };
        if dst.len() != pixels.len() {
            return Err(Error::InvalidCall);
        }
        dst.copy_from_slice(pixels);
        image.revision = image.revision.wrapping_add(1);
        Ok(())
    }

    pub fn read_level(&self, t: &Texture, level: u32, dst: &mut [u8]) -> Result<(), Error> {
        if !self.owns_texture(t) {
            return Err(Error::InvalidCall);
        }
        let image = self
            .context
            .textures
            .get(&t.name)
            .ok_or(Error::InvalidCall)?;
        let bytes = image.rgba_level(level).ok_or(Error::InvalidCall)?;
        if dst.len() != bytes.len() {
            return Err(Error::InvalidCall);
        }
        dst.copy_from_slice(&bytes);
        Ok(())
    }

    pub fn copy_texture(&self, t: &Texture, dst: &mut Device) -> Result<Texture, Error> {
        if !self.owns_texture(t) {
            return Err(Error::InvalidCall);
        }
        let image = self
            .context
            .textures
            .get(&t.name)
            .ok_or(Error::InvalidCall)?;
        let mut levels = vec![image.rgba.clone()];
        levels.extend(image.mipmaps.values().map(|(_, _, pixels)| pixels.clone()));
        let copy = dst.upload_levels(image.width, image.height, levels)?;
        // Reset must distinguish a single explicit level from an image
        // whose mipmaps will be generated on first use.
        let restored = dst
            .context
            .textures
            .get_mut(&copy.name)
            .ok_or(Error::Renderer)?;
        restored.max_level = image.max_level;
        restored.generate_mipmap = image.generate_mipmap;
        dst.set_texture_lod(&copy, image.base_level)?;
        Ok(copy)
    }
}

impl Texture {
    pub fn context_name(&self) -> u32 {
        self.name
    }
}

impl Device {
    pub fn read_back_buffer(&mut self, pixels: &mut [u8]) -> Result<(), Error> {
        if pixels.len() != self.frame.len() || !self.context.try_present_rgb565(pixels) {
            return Err(Error::Renderer);
        }
        self.check()
    }
    pub fn write_back_buffer(&mut self, pixels: &[u8]) -> Result<(), Error> {
        if !self.context.write_rgb565(pixels) {
            return Err(Error::Renderer);
        }
        self.check()
    }
    /// Drop only GL copies whose CPU mirror is current. Names and bindings survive.
    pub fn discard_cached_textures(&mut self, names: &[u32]) {
        if let Some(renderer) = self.context.attachment_renderer() {
            renderer.delete_textures(names);
        }
    }
}

pub fn stencil_test(
    [enable, fail, depth_fail, pass, cmp, reference, read, write]: [u32; 8],
    mask: u8,
) -> Result<Option<StencilTest>, Error> {
    if enable > 1
        || ![fail, depth_fail, pass, cmp]
            .iter()
            .all(|n| (1..=8).contains(n))
    {
        return Err(Error::InvalidCall);
    }
    if enable == 0 {
        return Ok(None);
    }
    if mask == 0 {
        return Err(Error::InvalidCall);
    }
    Ok(Some(StencilTest {
        comparison: pocket_gles::raster::CompareFunc::from_enum(pocket_gles::GL_NEVER + cmp - 1)
            .ok_or(Error::InvalidCall)?,
        reference: reference as u8 & mask,
        read_mask: read as u8 & mask,
        write_mask: write as u8 & mask,
        fail,
        depth_fail,
        pass,
    }))
}

pub fn sample_offsets(n: usize) -> Result<&'static [[f32; 2]], Error> {
    match n {
        2 => Ok(&[[-0.25, -0.25], [0.25, 0.25]]),
        4 => Ok(&[
            [-0.125, -0.375],
            [0.375, -0.125],
            [-0.375, 0.125],
            [0.125, 0.375],
        ]),
        _ => Err(Error::InvalidCall),
    }
}

pub fn resolve_samples(planes: &[RenderTarget]) -> Result<Vec<u8>, Error> {
    sample_offsets(planes.len())?;
    let len = planes[0].color.len();
    if planes.iter().any(|p| p.color.len() != len) {
        return Err(Error::InvalidCall);
    }
    let n = planes.len() as u16;
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
    for i in 0..len {
        let sum = planes.iter().map(|p| u16::from(p.color[i])).sum::<u16>();
        out.push(((sum + n / 2) / n) as u8);
    }
    Ok(out)
}

impl Device {
    pub fn sample_pass<T>(
        &mut self,
        (w, h): (u32, u32),
        [dx, dy]: [f32; 2],
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let saved = self.projection;
        for column in self.projection.chunks_exact_mut(4) {
            column[0] -= 2. * dx * column[3] / w as f32;
            column[1] += 2. * dy * column[3] / h as f32;
        }
        let result = run(self);
        self.projection = saved;
        result
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Depth {
    pub size: (u32, u32),
    pub pixels: Vec<f32>,
    pub stencil: Option<Stencil>,
}
impl Depth {
    pub fn new(w: u32, h: u32, fmt: u32) -> Self {
        let n = (w * h) as usize;
        Self {
            size: (w, h),
            pixels: vec![1.; n],
            stencil: (crate::format::stencil_mask(fmt) != 0).then(|| Stencil {
                pixels: vec![0; n],
                test: None,
            }),
        }
    }
}

impl Device {
    pub fn with_depth_target<T>(
        &mut self,
        keys: pocket_gles::gpu::AttachmentKeys,
        target: &mut RenderTarget,
        depth: Option<&mut Depth>,
        run: impl FnOnce(&mut Device) -> T,
    ) -> Result<T, Error> {
        let Some(depth) = depth else {
            return self.with_target(keys, target, run);
        };
        if (target.width, target.height) != depth.size {
            return Err(Error::InvalidCall);
        }
        std::mem::swap(&mut target.depth, &mut depth.pixels);
        std::mem::swap(&mut target.stencil, &mut depth.stencil);
        let result = self.with_target(keys, target, run);
        std::mem::swap(&mut target.depth, &mut depth.pixels);
        std::mem::swap(&mut target.stencil, &mut depth.stencil);
        result
    }
}
