//! OES_draw_texture generates a screen rectangle, bypassing vertex state.
use super::*;

impl Context {
    pub fn set_crop_rect(&mut self, rect: [i32; 4]) {
        let id = self.texture_units[self.active_texture as usize].bound_texture;
        self.textures.entry(id).or_default().crop_rect = rect;
    }

    pub fn draw_texture(&mut self, [x, y, z, w, h]: [f32; 5]) {
        if w <= 0. || h <= 0. || ![x, y, z, x + w, y + h].iter().all(|v| v.is_finite()) {
            self.set_error(GL_INVALID_VALUE);
            return;
        }
        let (width, height) = (self.target.width, self.target.height);
        if self.gpu_failed || width == 0 || height == 0 {
            return;
        }
        let (storage, n) = self.texture_stages();
        let stages = &storage[..n];
        let mut quad = [Vertex::default(); 4];
        for (v, (s, t)) in quad
            .iter_mut()
            .zip([(0., 0.), (1., 0.), (0., 1.), (1., 1.)])
        {
            v.pos = [
                2. * ((x + w * s) / width as f32) - 1.,
                2. * ((y + h * t) / height as f32) - 1.,
                2. * z.clamp(0., 1.) - 1.,
                1.,
            ];
            v.color = self.current_color;
            v.back_color = self.current_color;
        }
        for stage in stages {
            let id = self.texture_units[stage.unit].bound_texture;
            let Some(tex) = self.textures.get_mut(&id) else {
                continue;
            };
            if self.gpu.is_none() {
                tex.ensure_rgba();
                if tex.gpu_copy.is_some() {
                    self.set_error(GL_INVALID_OPERATION);
                    return;
                }
            }
            let (tw, th) = tex.sampling_size();
            if tw == 0 || th == 0 {
                continue;
            }
            let [u, v, du, dv] = tex.crop_rect.map(|x| x as f32);
            for (i, p) in quad.iter_mut().enumerate() {
                p.texcoord[stage.unit] = [
                    (u + du * (i % 2) as f32) / tw as f32,
                    (v + dv * (i / 2) as f32) / th as f32,
                    0.,
                    1.,
                ];
            }
        }
        // Keep scissor, depth range, current color and per-fragment operations.
        let saved = self.state.clone();
        self.state.viewport = (0, 0, width as i32, height as i32);
        self.state.cull = None;
        self.state.polygon_offset = false;
        self.state.two_sided_lighting = false;
        self.prepare_fragment_state();
        #[cfg(feature = "experimental-gpu-timing")]
        {
            let prev = std::mem::replace(&mut self.es11.pretransform, true);
            timing::submit(self, GL_TRIANGLE_STRIP, 4, false, stages, |_, i| {
                Some(quad[i].pos)
            });
            self.es11.pretransform = prev;
        }
        self.sample_passes(|ctx, offset| {
            let mut quad = quad;
            if offset != [0.; 2] {
                for vertex in &mut quad {
                    crate::multisample::shift_position(&mut vertex.pos, (width, height), offset);
                }
            }
            if let Some(gpu) = ctx.gpu.as_mut() {
                let names = std::array::from_fn(|i| ctx.texture_units[i].bound_texture);
                if let Err(e) = gpu.draw(
                    &ctx.target,
                    &ctx.state,
                    GL_TRIANGLE_STRIP,
                    &quad,
                    stages,
                    &ctx.textures,
                    names,
                ) {
                    ctx.gpu_failure("texture rectangle", e);
                }
            } else {
                ctx.submit_software(GL_TRIANGLE_STRIP, &quad, stages, None, 4);
            }
        });
        self.state = saved;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(native: bool) {
        let mut c = Context::new(4, 4);
        c.driver = GlesDriver::GoForce5500;
        if native {
            c.enable_gpu().unwrap();
        }
        c.set_viewport(0, 0, 1, 1);
        c.translate(25., 10., 0.);
        c.set_scissor(1, 1, 2, 2);
        c.set_capability(GL_SCISSOR_TEST, true);
        c.set_capability(GL_TEXTURE_2D, true);
        c.bind_texture(GL_TEXTURE_2D, 1);
        c.tex_image_2d(
            GL_TEXTURE_2D,
            0,
            2,
            1,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            &[255, 0, 0, 255, 0, 255, 0, 255],
        );
        c.tex_parameter(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        c.tex_parameter(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        c.set_crop_rect([2, 0, -2, 1]);
        let before = c.state.clone();
        c.draw_texture([0., 0., 0., 0., 1.]);
        assert_eq!(c.take_error(), GL_INVALID_VALUE);
        c.draw_texture([1., 0., 0., 2., 4.]);
        assert_eq!(c.state, before);
        assert_eq!(c.take_error(), GL_NO_ERROR);
        c.sync_gpu();
        assert_eq!(&c.target.color[20..28], &[0, 255, 0, 255, 255, 0, 0, 255]);
        assert_eq!(&c.target.color[4..12], &[0; 8]);
    }
    #[test]
    fn software_draw_texture_crop_scissor_and_state() {
        check(false)
    }
    #[test]
    #[ignore = "requires host GLES"]
    fn native_draw_texture_crop_scissor_and_state() {
        check(true)
    }
}
