//! Capture native attachments only when a checkpoint is requested.

use super::attachments::PACKED;
use super::*;

const FRAMEBUFFER: u32 = 0x8d40;
const READ_FRAMEBUFFER: u32 = 0x8ca8;
const DRAW_FRAMEBUFFER: u32 = 0x8ca9;
const COLOR_ATTACHMENT: u32 = 0x8ce0;
const DEPTH_ATTACHMENT: u32 = 0x8d00;
const DEPTH_COMPONENT: u32 = 0x1902;
const GL_UNSIGNED_INT: u32 = 0x1405;
const DEPTH16: u32 = 0x81a5;
const DEPTH24: u32 = 0x81a6;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct NativeSurfaceSnapshot {
    pub(crate) primary: SurfaceImage,
    pub(crate) samples: Vec<SurfaceImage>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SurfaceImage {
    width: u32,
    height: u32,
    rgb565: bool,
    depth_format: u32,
    #[serde(with = "serde_bytes")]
    color: Vec<u8>,
    depth: Vec<u32>,
    #[serde(with = "serde_bytes")]
    es_depth: Vec<u8>,
}

impl Renderer {
    /// Capture the full-size native attachments in GL bottom-up order.
    /// Readback runs in the surface's own context and preserves the context
    /// previously current on this thread.
    pub fn capture_native_surface(&self) -> Result<NativeSurfaceSnapshot, String> {
        let primary = self.capture_image(self.fbo, self.depth)?;
        let samples = self
            .samples
            .iter()
            .map(|t| self.capture_image(t.fbo, t.depth))
            .collect::<Result<_, _>>()?;
        Ok(NativeSurfaceSnapshot { primary, samples })
    }

    fn capture_image(&self, fbo: u32, depth: u32) -> Result<SurfaceImage, String> {
        let mut previous = platform::SavedCurrent::capture()?;
        let captured = (|| {
            self.host.make_current()?;
            let mut frame = SurfaceImage {
                width: self.width,
                height: self.height,
                rgb565: self.rgb565,
                depth_format: self.depth_format,
                color: vec![0; self.width as usize * self.height as usize * 4],
                depth: vec![0; self.width as usize * self.height as usize],
                es_depth: Vec::new(),
            };
            unsafe {
                (self.gl.BindFramebuffer)(FRAMEBUFFER, fbo);
                (self.gl.PixelStorei)(0x0d05, 1);
                (self.gl.ReadPixels)(
                    0,
                    0,
                    self.width as i32,
                    self.height as i32,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    frame.color.as_mut_ptr().cast(),
                );
                if !self.host.es {
                    (self.gl.ReadPixels)(
                        0,
                        0,
                        self.width as i32,
                        self.height as i32,
                        if frame.depth_format == PACKED {
                            0x84f9
                        } else {
                            DEPTH_COMPONENT
                        },
                        if frame.depth_format == PACKED {
                            0x84fa
                        } else {
                            GL_UNSIGNED_INT
                        },
                        frame.depth.as_mut_ptr().cast(),
                    );
                }
            }
            if self.host.es {
                let plane = checkpoint_transfer::capture_renderbuffer(
                    &self.host,
                    depth,
                    self.width as i32,
                    self.height as i32,
                    self.depth_format,
                )?;
                frame.depth = plane
                    .bytes
                    .chunks_exact(4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                    .collect();
                frame.es_depth = plane.depth_samples;
            }
            unsafe { self.check()? };
            Ok(frame)
        })();
        let restored = previous.restore();
        restored?;
        captured
    }

    /// Backend changes are rare. Preserve populated CPU depth with the same
    /// transfer used for checkpoints. Native planes start at the bottom row.
    pub(super) fn upload_sample(&mut self, target: &RenderTarget) -> Result<(), String> {
        let width = self.width as usize;
        let mut frame = SurfaceImage {
            width: self.width,
            height: self.height,
            rgb565: true,
            depth_format: self.depth_format,
            color: Vec::with_capacity(target.color.len()),
            depth: Vec::with_capacity(target.depth.len()),
            es_depth: Vec::new(),
        };
        for row in target.color.chunks_exact(width * 4).rev() {
            frame.color.extend_from_slice(row);
        }
        for &d in target.depth.chunks_exact(width).rev().flatten() {
            if !(0.0..=1.0).contains(&d) {
                return Err("invalid CPU sample depth".into());
            }
            frame
                .depth
                .push((f64::from(d) * f64::from(u32::MAX)).round() as u32);
            if self.host.es {
                frame.es_depth.extend_from_slice(&d.to_le_bytes());
            }
        }
        self.restore_image(&frame)
    }

    pub(crate) fn read_sample_depths(&self, planes: &mut [RenderTarget]) -> Result<(), String> {
        self.validate_samples(planes)?;
        for (sample, target) in self.samples.iter().zip(planes) {
            let frame = self.capture_image(sample.fbo, sample.depth)?;
            for (i, dst) in target
                .depth
                .chunks_exact_mut(self.width as usize)
                .rev()
                .flatten()
                .enumerate()
            {
                *dst = if frame.es_depth.is_empty() {
                    frame.depth[i] as f32 / u32::MAX as f32
                } else {
                    f32::from_le_bytes(frame.es_depth[4 * i..4 * i + 4].try_into().unwrap())
                };
            }
        }
        Ok(())
    }

    /// Upload color and depth to a fresh renderer at its saved physical size.
    /// Return an error if the receiving context cannot provide that depth format.
    pub fn restore_native_surface(&mut self, frame: &NativeSurfaceSnapshot) -> Result<(), String> {
        frame.validate()?;
        self.restore_image(&frame.primary)?;
        let mut previous = platform::SavedCurrent::capture()?;
        let uploaded = self.init_samples(frame.samples.len(), |renderer, i| {
            renderer.restore_image(&frame.samples[i])
        });
        previous.restore()?;
        uploaded
    }

    fn restore_image(&mut self, frame: &SurfaceImage) -> Result<(), String> {
        self.destination_valid_channels = 0;
        let source_uses_es = !frame.es_depth.is_empty();
        if self.host.es != source_uses_es
            || self.width != frame.width
            || self.height != frame.height
            || self.rgb565 != frame.rgb565
            || self.depth_format != frame.depth_format
        {
            return Err("native snapshot attachment format or size mismatch".into());
        }
        let blit = self.host.load(c"glBlitFramebuffer");
        let blit = if blit.is_null() {
            self.host.load(c"glBlitFramebufferEXT")
        } else {
            blit
        };
        if blit.is_null() {
            return Err("native snapshot depth transfer is unavailable".into());
        }
        let blit: unsafe extern "system" fn(i32, i32, i32, i32, i32, i32, i32, i32, u32, u32) =
            unsafe { std::mem::transmute(blit) };

        let mut previous = platform::SavedCurrent::capture()?;
        let uploaded = (|| {
            self.host.make_current()?;
            unsafe { self.check()? };
            let color565 = frame.rgb565.then(|| {
                frame
                    .color
                    .chunks_exact(4)
                    .map(|rgba| {
                        u16::from(rgba[0] >> 3) << 11
                            | u16::from(rgba[1] >> 2) << 5
                            | u16::from(rgba[2] >> 3)
                    })
                    .collect::<Vec<_>>()
            });
            let (format, ty, color) = match &color565 {
                Some(packed) => (GL_RGB, GL_UNSIGNED_SHORT_5_6_5, packed.as_ptr().cast()),
                None => (GL_RGBA, GL_UNSIGNED_BYTE, frame.color.as_ptr().cast()),
            };
            let mut depth_texture = 0;
            let mut source = 0;
            let width = frame.width as i32;
            let height = frame.height as i32;
            let result = unsafe {
                (self.gl.ActiveTexture)(GL_TEXTURE0);
                (self.gl.BindTexture)(GL_TEXTURE_2D, self.color);
                (self.gl.PixelStorei)(0x0cf5, 1);
                (self.gl.TexImage2D)(
                    GL_TEXTURE_2D,
                    0,
                    if frame.rgb565 { 0x8d62 } else { GL_RGBA as i32 },
                    width,
                    height,
                    0,
                    format,
                    ty,
                    color,
                );

                if self.host.es {
                    let mut plane =
                        checkpoint_transfer::Plane::new(width, height, frame.depth_format)?;
                    plane.bytes = frame.depth.iter().flat_map(|v| v.to_le_bytes()).collect();
                    plane.depth_samples = frame.es_depth.clone();
                    checkpoint_transfer::restore_renderbuffer(&self.host, self.depth, &plane)
                } else {
                    (self.gl.GenTextures)(1, &mut depth_texture);
                    (self.gl.BindTexture)(GL_TEXTURE_2D, depth_texture);
                    (self.gl.TexImage2D)(
                        GL_TEXTURE_2D,
                        0,
                        frame.depth_format as i32,
                        width,
                        height,
                        0,
                        if frame.depth_format == PACKED {
                            0x84f9
                        } else {
                            DEPTH_COMPONENT
                        },
                        if frame.depth_format == PACKED {
                            0x84fa
                        } else {
                            GL_UNSIGNED_INT
                        },
                        frame.depth.as_ptr().cast(),
                    );
                    self.params(
                        Filter::Nearest,
                        Filter::Nearest,
                        Wrap::ClampToEdge,
                        Wrap::ClampToEdge,
                    );
                    (self.gl.GenFramebuffers)(1, &mut source);
                    (self.gl.BindFramebuffer)(FRAMEBUFFER, source);
                    (self.gl.FramebufferTexture2D)(
                        FRAMEBUFFER,
                        COLOR_ATTACHMENT,
                        GL_TEXTURE_2D,
                        self.color,
                        0,
                    );
                    (self.gl.FramebufferTexture2D)(
                        FRAMEBUFFER,
                        if frame.depth_format == PACKED {
                            0x821a
                        } else {
                            DEPTH_ATTACHMENT
                        },
                        GL_TEXTURE_2D,
                        depth_texture,
                        0,
                    );
                    let complete = (self.gl.CheckFramebufferStatus)(FRAMEBUFFER) == 0x8cd5;
                    if complete && source != 0 && depth_texture != 0 {
                        (self.gl.BindFramebuffer)(DRAW_FRAMEBUFFER, self.fbo);
                        (self.gl.BindFramebuffer)(READ_FRAMEBUFFER, source);
                        self.scissor(None);
                        blit(
                            0,
                            0,
                            width,
                            height,
                            0,
                            0,
                            width,
                            height,
                            if frame.depth_format == PACKED {
                                GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT
                            } else {
                                GL_DEPTH_BUFFER_BIT
                            },
                            GL_NEAREST,
                        );
                        self.check()
                    } else {
                        Err("native snapshot depth framebuffer incomplete".into())
                    }
                }
            };
            unsafe {
                (self.gl.BindFramebuffer)(FRAMEBUFFER, self.fbo);
                (self.gl.DeleteFramebuffers)(1, &source);
                (self.gl.DeleteTextures)(1, &depth_texture);
            }
            self.pipeline = None;
            self.dirty = true;
            self.display_prepared = false;
            self.logical_packed.clear();
            result
        })();
        let restored = previous.restore();
        restored?;
        uploaded
    }
}

impl NativeSurfaceSnapshot {
    /// Recreate the receiving context without disturbing the caller's current
    /// native binding, including when allocation fails.
    pub(crate) fn build_renderer(
        &self,
        logical_width: u32,
        logical_height: u32,
        render_policy: u8,
        driver: GlesDriver,
    ) -> Result<Renderer, String> {
        self.validate()?;
        if driver.is_goforce() && self.primary.depth_format != DEPTH16 {
            return Err("invalid GoForce depth format".into());
        }
        if !self.samples.is_empty()
            && (driver != GlesDriver::Intel2700G
                || logical_width != self.primary.width
                || logical_height != self.primary.height)
        {
            return Err("unsupported saved native sample layout".into());
        }
        if logical_width == 0
            || logical_height == 0
            || logical_width > self.primary.width
            || logical_height > self.primary.height
        {
            return Err("invalid native snapshot logical size".into());
        }
        let mut previous = platform::SavedCurrent::capture()?;
        let result = (|| {
            let mut gpu = Renderer::for_driver(logical_width, logical_height, driver)?;
            if gpu.depth_format != self.primary.depth_format {
                gpu.depth_format = self.primary.depth_format;
                gpu.width = 0;
                gpu.height = 0;
                gpu.resize(logical_width, logical_height)?;
            }
            gpu.set_surface_rgb565(self.primary.rgb565)?;
            gpu.set_render_scale(render_policy)?;
            gpu.restore_native_surface(self)?;
            Ok(gpu)
        })();
        let restored = previous.restore();
        restored?;
        result
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    fn validate(&self) -> Result<(), String> {
        self.primary.validate()?;
        if !matches!(self.samples.len(), 0 | 2 | 4) {
            return Err("invalid native snapshot sample count".into());
        }
        for sample in &self.samples {
            sample.validate()?;
            if !self.primary.rgb565
                || !sample.rgb565
                || sample.depth_format == PACKED
                || sample.width != self.primary.width
                || sample.height != self.primary.height
                || sample.depth_format != self.primary.depth_format
                || sample.es_depth.is_empty() != self.primary.es_depth.is_empty()
            {
                return Err("invalid native snapshot sample attachments".into());
            }
        }
        Ok(())
    }
}

impl SurfaceImage {
    fn validate(&self) -> Result<(), String> {
        let pixels = (self.width as usize)
            .checked_mul(self.height as usize)
            .ok_or("native snapshot surface size overflow")?;
        if self.width == 0
            || self.height == 0
            || self.depth.len() != pixels
            || pixels.checked_mul(4) != Some(self.color.len())
            || !matches!(self.depth_format, DEPTH16 | DEPTH24 | PACKED)
            || (!self.es_depth.is_empty() && self.es_depth.len() != pixels * 4)
            || self.es_depth.chunks_exact(4).any(|p| {
                let value = f32::from_le_bytes(p.try_into().unwrap());
                !value.is_finite() || !(0.0..=1.0).contains(&value)
            })
        {
            return Err("invalid native snapshot surface".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_planes_validate_count_and_geometry() {
        let image = || SurfaceImage {
            width: 1,
            height: 2,
            rgb565: true,
            depth_format: DEPTH24,
            color: vec![0; 8],
            depth: vec![0; 2],
            es_depth: Vec::new(),
        };
        let mut frame = NativeSurfaceSnapshot {
            primary: image(),
            samples: vec![image()],
        };
        assert!(frame.validate().is_err());
        frame.samples.push(image());
        frame.validate().unwrap();
        frame.samples[0].width = 2;
        frame.samples[0].height = 1;
        assert!(frame.validate().is_err());
    }

    #[test]
    #[ignore = "requires native desktop OpenGL"]
    pub(super) fn native_sample_planes_preserve_color_and_depth() {
        let mut gpu = Renderer::for_driver(4, 4, GlesDriver::Intel2700G).unwrap();
        gpu.set_surface_rgb565(true).unwrap();
        let plane = || RenderTarget::with_format(4, 4, true);
        let mut source = [plane(), plane()];
        source[0].clear_color([255, 0, 0, 255], Some((0, 0, 4, 2)));
        source[0].clear_depth(0.25, Some((0, 0, 4, 2)));
        source[1].clear_color([0, 255, 0, 255], Some((0, 2, 4, 2)));
        source[1].clear_depth(0.75, None);
        gpu.prepare_samples(&source).unwrap();
        let frame = gpu.capture_native_surface().unwrap();
        assert_eq!(frame.sample_count(), 2);
        drop(gpu);
        let mut gpu = frame
            .build_renderer(4, 4, 1, GlesDriver::Intel2700G)
            .unwrap();
        let mut restored = [plane(), plane()];
        gpu.read_samples(&mut restored).unwrap();
        gpu.read_sample_depths(&mut restored).unwrap();
        for (src, dst) in source.iter().zip(restored) {
            assert_eq!(src.color, dst.color);
            assert!(src
                .depth
                .iter()
                .zip(dst.depth)
                .all(|(&x, y)| (x - y).abs() <= 1. / 65535.));
        }
        gpu.resize(2, 2).unwrap();
        assert!(gpu.samples.is_empty());
    }

    #[test]
    #[ignore = "requires native desktop OpenGL"]
    pub(super) fn native_surface_snapshot_preserves_rgb565_and_depth() {
        let mut producer = Renderer::new(4, 4).unwrap();
        producer.set_surface_rgb565(true).unwrap();
        let mut state = PipelineState {
            viewport: (0, 0, 4, 4),
            ..Default::default()
        };
        producer
            .clear(
                4,
                4,
                &state,
                [1., 0., 0., 1.],
                0.25,
                GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT,
            )
            .unwrap();
        state.scissor = Some((0, 2, 4, 2));
        producer
            .clear(
                4,
                4,
                &state,
                [0., 1., 0., 1.],
                0.75,
                GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT,
            )
            .unwrap();
        let original = producer.capture_native_surface().unwrap();
        assert_ne!(original.primary.depth[0], original.primary.depth[15]);
        drop(producer);

        let mut restored = Renderer::new(4, 4).unwrap();
        restored.set_surface_rgb565(true).unwrap();
        restored.restore_native_surface(&original).unwrap();
        let new = restored.capture_native_surface().unwrap();
        assert_eq!(new.primary.color, original.primary.color);
        assert_eq!(new.primary.depth, original.primary.depth);
        assert_eq!(new.primary.es_depth, original.primary.es_depth);
    }
}

#[cfg(all(test, unix))]
mod es_tests {
    use super::*;
    #[test]
    #[ignore = "requires native host OpenGL ES 3"]
    fn native_es_sample_planes_preserve_color_and_depth() {
        let host = Host::new_programmable().unwrap();
        with_shared_context_source(
            Some(host.shared_source()),
            super::tests::native_sample_planes_preserve_color_and_depth,
        );
    }

    #[test]
    #[ignore = "requires native host OpenGL ES 3"]
    fn native_es_surface_snapshot_preserves_rgb565_and_depth() {
        let host = Host::new_programmable().unwrap();
        with_shared_context_source(
            Some(host.shared_source()),
            super::tests::native_surface_snapshot_preserves_rgb565_and_depth,
        );
    }
}

#[cfg(test)]
impl NativeSurfaceSnapshot {
    pub(super) fn stencil_matches(&self, value: u8) -> bool {
        self.primary.depth_format == PACKED && self.primary.depth.iter().all(|&p| p as u8 == value)
    }
}
