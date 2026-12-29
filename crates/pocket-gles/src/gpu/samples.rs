//! Independent color and depth planes in one GL context. Programs, geometry
//! and guest textures remain owned by the renderer for all passes.
use super::*;

#[derive(Default)]
pub(super) struct Target {
    pub(super) fbo: u32,
    color: u32,
    pub(super) depth: u32,
}

impl Renderer {
    pub(crate) fn has_samples(&self) -> bool {
        !self.samples.is_empty()
    }

    /// Swap names only. Draw, clear and read explicitly bind the selected FBO.
    pub(crate) fn swap_sample(&mut self, index: usize) {
        let target = &mut self.samples[index];
        std::mem::swap(&mut self.fbo, &mut target.fbo);
        std::mem::swap(&mut self.color, &mut target.color);
        std::mem::swap(&mut self.depth, &mut target.depth);
        self.destination_valid_channels = 0;
        self.display_prepared = false;
        self.logical_packed.clear();
        self.pipeline = None;
        self.dirty = true;
    }

    /// Requires the owning GL context to be current.
    pub(super) fn delete_samples(&mut self) {
        for target in self.samples.drain(..) {
            unsafe {
                (self.gl.DeleteFramebuffers)(1, &target.fbo);
                (self.gl.DeleteRenderbuffers)(1, &target.depth);
                (self.gl.DeleteTextures)(1, &target.color);
            }
        }
    }

    pub(super) fn init_samples(
        &mut self,
        count: usize,
        mut load: impl FnMut(&mut Self, usize) -> Result<(), String>,
    ) -> Result<(), String> {
        if count == 0 && self.samples.is_empty() {
            return Ok(());
        }
        if count != 0 && (!matches!(count, 2 | 4) || self.render_scale != 1 || !self.rgb565) {
            return Err("unsupported native sample layout".into());
        }
        self.host.make_current()?;
        self.delete_samples();
        for index in 0..count {
            let mut target = Target::default();
            unsafe {
                (self.gl.GenFramebuffers)(1, &mut target.fbo);
                (self.gl.GenTextures)(1, &mut target.color);
                (self.gl.GenRenderbuffers)(1, &mut target.depth);
            }
            self.samples.push(target);
            self.swap_sample(index);
            let result = if self.fbo == 0 || self.color == 0 || self.depth == 0 {
                Err("could not allocate native sample attachments".into())
            } else {
                self.allocate_storage(self.width, self.height, false)
                    .and_then(|()| load(self, index))
            };
            self.swap_sample(index);
            if let Err(error) = result {
                self.delete_samples();
                return Err(error);
            }
        }
        Ok(())
    }

    pub(super) fn validate_samples(&self, planes: &[RenderTarget]) -> Result<(), String> {
        if planes.len() != self.samples.len() {
            return Err("invalid native sample count".into());
        }
        self.validate_planes(planes)
    }

    fn validate_planes(&self, planes: &[RenderTarget]) -> Result<(), String> {
        let pixels = self.width as usize * self.height as usize;
        if planes.iter().any(|p| {
            (p.width, p.height) != (self.width, self.height)
                || !p.rgb565
                || p.color.len() != pixels * 4
                || p.depth.len() != pixels
                || p.stencil.is_some()
        }) {
            return Err("incompatible native sample planes".into());
        }
        Ok(())
    }

    pub(crate) fn prepare_samples(&mut self, planes: &[RenderTarget]) -> Result<(), String> {
        let Some(first) = planes.first() else {
            return Ok(());
        };
        self.resize(first.width, first.height)?;
        self.validate_planes(planes)?;
        if planes.len() == self.samples.len() {
            return Ok(());
        }
        let mut packed = vec![0; first.color.len() / 2];
        self.init_samples(planes.len(), |renderer, i| {
            let plane = &planes[i];
            // Normal creation needs only a color upload and a depth clear.
            // A switch from software can also carry a populated depth image.
            let depth = plane.depth[0];
            if !(0.0..=1.0).contains(&depth) {
                return Err("invalid CPU sample depth".into());
            }
            if !plane.depth.iter().all(|&d| d == depth) {
                return renderer.upload_sample(plane);
            }

            plane.to_rgb565(&mut packed);
            renderer.write_rgb565(plane.width, plane.height, &packed)?;
            renderer.clear(
                plane.width,
                plane.height,
                &PipelineState::default(),
                [0.; 4],
                depth,
                GL_DEPTH_BUFFER_BIT,
            )
        })
    }

    pub(crate) fn read_samples(&mut self, planes: &mut [RenderTarget]) -> Result<(), String> {
        self.validate_samples(planes)?;
        for (index, plane) in planes.iter_mut().enumerate() {
            self.swap_sample(index);
            let result = self.read(plane);
            self.swap_sample(index);
            result?;
        }
        Ok(())
    }
}
