//! Fixed-function Direct3D Mobile. No guest handles or managed objects cross this boundary.
mod attachments;
pub use attachments::Depth;
pub use attachments::{resolve_samples, sample_offsets, stencil_test};
pub mod format;
mod snapshot;
pub use snapshot::GraphicsSnapshot;
mod fog;
pub use fog::{Fog, FogMode};
mod lighting;
mod mesh;
mod primitive;
pub use lighting::{rgba, Light, Material, Source as LightSource, MAX_LIGHTS};
pub use mesh::{AttributeRange, Mesh};
pub use primitive::{IndexedDraw, Primitive};
pub mod math;
mod stage;
pub use stage::{Argument, Channel, Operation, TextureStage, MAX_STAGES};
mod texture;
mod vertex;
use math::Matrix;
use pocket_gles::{context::Context, GL_COLOR_BUFFER_BIT, GL_MODELVIEW, GL_PROJECTION, IDENTITY};
pub use texture::{dds_dimensions, decode_dds, Sampler, Texture};
pub use vertex::{format_size, Layout, Vertex, VertexBuffer, HOMOGENEOUS, MAX_VERTICES};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidCall,
    OutOfMemory,
    WorkLimit,
    Unsupported,
    Renderer,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Device {
    #[serde(skip)]
    software_targets: bool,
    depth_surface: bool,
    #[serde(skip)]
    texture_owner: std::sync::Arc<()>,
    #[serde(skip)]
    pub max_mip: [u32; MAX_STAGES],
    bound: [u32; MAX_STAGES],
    pub stages: [TextureStage; MAX_STAGES],
    #[serde(skip, default = "snapshot::empty")]
    context: Context,
    size: (u32, u32),
    #[serde(skip)]
    frame: Vec<u8>,
    generation: u64,
    in_scene: bool,
    overlay: bool,
    pub world: Matrix,
    pub view: Matrix,
    pub projection: Matrix,
    pub lighting: bool,
    pub fog: Fog,
    pub specular_enabled: bool,
    pub local_viewer: bool,
    pub ambient: u32,
    pub material: Material,
    pub lights: [Light; MAX_LIGHTS],
    pub cull: Cull,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
pub enum Cull {
    None,
    Clockwise,
    CounterClockwise,
}

/// Enumerate an adapter before a guest device exists. The caller caches
/// the renderer identity, so enumeration never retains a native context.
pub fn probe_renderer(gpu: bool, scale: u8) -> pocket_gles::RendererInfo {
    Context::new_rgb565_with_policy(1, 1, gpu, scale)
        .renderer_info()
        .clone()
}

pub fn probe_renderer_name(gpu: bool, scale: u8) -> String {
    probe_renderer(gpu, scale).name
}

impl Device {
    pub fn renderer_name(&self) -> &str {
        &self.renderer_info().name
    }

    pub fn renderer_info(&self) -> &pocket_gles::RendererInfo {
        self.context.renderer_info()
    }

    pub fn new(size: (u32, u32), gpu: bool, scale: u8) -> Result<Self, Error> {
        let (w, h) = size;
        if !(1..=2048).contains(&w) || !(1..=2048).contains(&h) {
            return Err(Error::InvalidCall);
        }
        let bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(2))
            .ok_or(Error::InvalidCall)?;
        let mut frame = Vec::new();
        frame
            .try_reserve_exact(bytes)
            .map_err(|_| Error::OutOfMemory)?;
        frame.resize(bytes, 0);
        let context = Context::new_rgb565_with_policy(w, h, gpu, scale);

        Ok(Self {
            software_targets: false,
            depth_surface: false,
            texture_owner: Default::default(),
            max_mip: [0; MAX_STAGES],
            bound: [0; MAX_STAGES],
            stages: std::array::from_fn(TextureStage::new),
            context,
            size,
            frame,
            generation: 0,
            in_scene: false,
            overlay: false,
            world: IDENTITY,
            view: IDENTITY,
            projection: IDENTITY,
            lighting: true,
            fog: Fog::default(),
            specular_enabled: false,
            local_viewer: true,
            ambient: 0,
            material: Material::default(),
            lights: [Light::default(); MAX_LIGHTS],
            cull: Cull::CounterClockwise,
        })
    }
    pub fn gpu_active(&self) -> bool {
        self.context.gpu_active()
    }
    pub fn enable_depth_surface(&mut self) {
        self.depth_surface = true;
        self.context.set_depth_func(pocket_gles::GL_LEQUAL);
        self.context
            .set_capability(pocket_gles::GL_DEPTH_TEST, true);
    }
    pub fn set_dither(&mut self, enabled: bool) -> Result<(), Error> {
        self.context.set_capability(pocket_gles::GL_DITHER, enabled);
        self.check()
    }
    pub fn set_depth_write(&mut self, enabled: bool) {
        self.context.state.depth_write = enabled;
    }
    pub fn set_alpha_test(
        &mut self,
        enabled: bool,
        reference: u8,
        comparison: u32,
    ) -> Result<(), Error> {
        if !(1..=8).contains(&comparison) {
            return Err(Error::InvalidCall);
        }
        self.context.set_alpha_func(
            pocket_gles::GL_NEVER + comparison - 1,
            f32::from(reference) / 255.,
        );
        self.context
            .set_capability(pocket_gles::GL_ALPHA_TEST, enabled);
        self.check()
    }
    pub fn set_blend(&mut self, enabled: bool, src: u32, dst: u32) -> Result<(), Error> {
        fn factor(value: u32) -> Result<u32, Error> {
            match value {
                1 => Ok(pocket_gles::GL_ZERO),
                2 => Ok(pocket_gles::GL_ONE),
                3 => Ok(pocket_gles::GL_SRC_COLOR),
                4 => Ok(pocket_gles::GL_ONE_MINUS_SRC_COLOR),
                5 => Ok(pocket_gles::GL_SRC_ALPHA),
                6 => Ok(pocket_gles::GL_ONE_MINUS_SRC_ALPHA),
                7 => Ok(pocket_gles::GL_DST_ALPHA),
                8 => Ok(pocket_gles::GL_ONE_MINUS_DST_ALPHA),
                9 => Ok(pocket_gles::GL_DST_COLOR),
                10 => Ok(pocket_gles::GL_ONE_MINUS_DST_COLOR),
                _ => Err(Error::Unsupported),
            }
        }
        self.context.set_blend_func(factor(src)?, factor(dst)?);
        self.context.set_capability(pocket_gles::GL_BLEND, enabled);
        self.check()
    }
    pub fn set_depth_test(&mut self, enabled: bool) -> Result<(), Error> {
        if enabled && !self.depth_surface {
            return Err(Error::InvalidCall);
        }
        self.context
            .set_capability(pocket_gles::GL_DEPTH_TEST, enabled);
        self.check()
    }
    pub fn clear_target(&mut self, argb: u32) -> Result<(), Error> {
        self.clear(Some(argb), None)
    }
    pub fn clear(&mut self, color: Option<u32>, depth: Option<f32>) -> Result<(), Error> {
        if self.overlay {
            return Err(Error::Unsupported);
        }
        let mut mask = 0;
        if let Some(z) = depth {
            if !self.depth_surface || !(0.0..=1.0).contains(&z) {
                return Err(Error::InvalidCall);
            }
            self.context.clear_depth = z;
            mask |= pocket_gles::GL_DEPTH_BUFFER_BIT;
        }
        if let Some(argb) = color {
            let [a, r, g, b] = argb.to_be_bytes();
            self.context.clear_color = [r, g, b, a].map(|v| f32::from(v) / 255.);
            mask |= GL_COLOR_BUFFER_BIT;
        }
        if mask == 0 {
            return Err(Error::InvalidCall);
        }
        // The D3DM clear operation is independent of the draw write mask.
        let depth_write = self.context.state.depth_write;
        self.context.state.depth_write = true;
        if !self.context.gpu_unavailable() {
            self.context.clear(mask);
        }
        // System-memory textures survive software recovery. A display clear
        // cannot reconstruct GPU-only render textures or stencil contents.
        if self.context.gpu_unavailable()
            && self.context.state.scissor.is_none()
            && color.is_some()
            && (!self.depth_surface || depth.is_some())
            && self.context.target.stencil.is_none()
            && !self
                .context
                .attachment_renderer()
                .is_some_and(|gpu| gpu.has_offscreen_data())
        {
            self.context.take_error();
            self.context.disable_gpu();
            self.context.clear(mask);
            log::warn!("D3DM switched to software on full clear after GPU failure");
        }
        self.context.state.depth_write = depth_write;
        self.check()
    }
    fn check(&mut self) -> Result<(), Error> {
        if self.context.take_error() != 0 || self.context.gpu_unavailable() {
            Err(Error::Renderer)
        } else {
            Ok(())
        }
    }
    pub fn in_scene(&self) -> bool {
        self.in_scene
    }
    pub fn begin_scene(&mut self) -> Result<(), Error> {
        if self.in_scene || self.overlay {
            return Err(Error::InvalidCall);
        }
        self.in_scene = true;
        Ok(())
    }
    pub fn end_scene(&mut self) -> Result<(), Error> {
        if !self.in_scene {
            return Err(Error::InvalidCall);
        }
        self.in_scene = false;
        Ok(())
    }
    fn prepare_draw(&mut self, buffer: &vertex::VertexView<'_>) -> Result<(), Error> {
        if self.overlay {
            return Err(Error::Unsupported);
        }
        let projection = math::gl_projection(self.projection)?;
        let count = self.active_stages()?;
        self.apply_lighting(count != 0)?;
        self.fog.apply(&mut self.context.state)?;
        buffer.configure(&mut self.context, &self.stages[..count])?;
        self.apply_stages(count);
        let ctx = &mut self.context;
        ctx.set_capability(pocket_gles::GL_CULL_FACE, !matches!(self.cull, Cull::None));
        ctx.set_cull_face(match self.cull {
            Cull::CounterClockwise => pocket_gles::GL_FRONT,
            _ => pocket_gles::GL_BACK,
        });
        ctx.set_matrix_mode(GL_MODELVIEW);
        ctx.load_matrix(self.view);
        ctx.mult_matrix(self.world);
        ctx.set_matrix_mode(GL_PROJECTION);
        ctx.load_matrix(projection);
        Ok(())
    }
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
    pub fn overlay_active(&self) -> bool {
        self.overlay
    }

    /// Resolve geometry once. The caller composites text into this private back
    /// buffer until Present. Drawing geometry after an overlay is unsupported.
    pub fn begin_overlay(&mut self, pixels: &mut [u8]) -> Result<(), Error> {
        if !self.in_scene || pixels.len() != self.frame.len() {
            return Err(Error::InvalidCall);
        }
        if !self.overlay {
            if !self.context.try_present_rgb565(pixels) {
                return Err(Error::Renderer);
            }
            self.check()?;
            self.overlay = true;
        }
        Ok(())
    }

    pub fn present_overlay(&mut self, pixels: &mut Vec<u8>) -> Result<(), Error> {
        if self.in_scene || !self.overlay || pixels.len() != self.frame.len() {
            return Err(Error::InvalidCall);
        }
        std::mem::swap(&mut self.frame, pixels);
        self.overlay = false;
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    pub fn present(&mut self) -> Result<(), Error> {
        if self.in_scene || self.overlay {
            return Err(Error::InvalidCall);
        }
        if !self.context.try_present_rgb565(&mut self.frame) {
            return Err(Error::Renderer);
        }
        self.check()?;
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }
    pub fn frame(&self) -> Option<(u64, (u32, u32), &[u8])> {
        (self.generation != 0).then_some((self.generation, self.size, &self.frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn software_device_rejects_video_reservations() {
        let mut d = Device::new((8, 8), false, 1).unwrap();
        assert!(d.reserve_indices(3).is_err());
        assert!(d
            .reserve_vertices(Layout::PositionColored.flags(), 3)
            .is_err());
    }

    #[test]
    #[ignore = "requires host GL"]
    fn native_buffers_match_system_and_preserve_failed_replacements() {
        let mut d = Device::new((16, 16), true, 1).unwrap();
        d.lighting = false;
        d.cull = Cull::None;
        let vertices = |argb| {
            VertexBuffer::upload(
                Layout::PositionColored,
                [[-1., -1., 0.5], [1., -1., 0.5], [0., 1., 0.5]]
                    .into_iter()
                    .map(|position| Ok(Vertex::Colored { position, argb })),
            )
            .unwrap()
        };
        let mut vb = Some(
            d.reserve_vertices(Layout::PositionColored.flags(), 3)
                .unwrap(),
        );
        let mut ib = d.reserve_indices(4).unwrap();
        d.commit_indices(&mut ib, vec![99, 0, 1, 2]).unwrap();
        assert!(d.commit_indices(&mut ib, vec![0, 0]).is_err());
        assert_eq!(ib.indices(), [99, 0, 1, 2]);
        let render = |d: &mut Device,
                      v: &VertexBuffer,
                      indices: Option<&pocket_gles::context::IndexBuffer>,
                      base: i32| {
            d.clear_target(0xff000000).unwrap();
            d.begin_scene().unwrap();
            let draw = IndexedDraw {
                primitive: Primitive::TriangleList,
                vertices: if base == 0 { 0..3 } else { 1..4 },
                base_vertex: base,
                start_index: 1,
                primitive_count: 1,
            };
            if let Some(indices) = indices {
                d.draw_index_buffer(v, indices, draw).unwrap()
            } else {
                d.draw_indexed(v, &[99, 0, 1, 2], draw).unwrap()
            }
            d.end_scene().unwrap();
            d.present().unwrap();
            d.frame().unwrap().2.to_vec()
        };
        let mut previous = Vec::new();
        for argb in [0xffff0000, 0xff00ff00] {
            let system = vertices(argb);
            let expected = render(&mut d, &system, None, 0);
            assert_ne!(expected, previous);
            d.commit_vertices(&mut vb, vertices(argb)).unwrap();
            let native = vb.as_ref().unwrap();
            assert_eq!(render(&mut d, native, None, 0), expected);
            for v in [&system, native] {
                assert_eq!(render(&mut d, v, Some(&ib), 0), expected);
                d.commit_indices(&mut ib, vec![99, 1, 2, 3]).unwrap();
                assert_eq!(render(&mut d, v, Some(&ib), -1), expected);
                d.commit_indices(&mut ib, vec![99, 0, 1, 2]).unwrap();
            }
            previous = expected;
        }
    }

    #[test]
    #[ignore = "requires host GL"]
    fn lost_gpu_allows_geometry_updates_only_after_full_recovery() {
        let mut d = Device::new((16, 16), true, 1).unwrap();
        let layout = Layout::PositionColored;
        let vertices = |count| {
            VertexBuffer::upload(
                layout,
                (0..count).map(|_| {
                    Ok(Vertex::Colored {
                        position: [0.; 3],
                        argb: 0xffffffff,
                    })
                }),
            )
            .unwrap()
        };
        let mut vb = Some(d.reserve_vertices(layout.flags(), 3).unwrap());
        let mut ib = d.reserve_indices(3).unwrap();
        d.commit_indices(&mut ib, vec![0, 1, 2]).unwrap();
        d.commit_vertices(&mut vb, vertices(3)).unwrap();
        d.context.release_gpu();
        assert!(d.commit_indices(&mut ib, vec![2, 1, 0]).is_err());
        assert!(d.commit_vertices(&mut vb, vertices(3)).is_err());
        d.clear_target(0xff000000).unwrap();
        assert!(!d.gpu_active());
        d.commit_indices(&mut ib, vec![2, 1, 0]).unwrap();
        d.commit_vertices(&mut vb, vertices(3)).unwrap();
        assert!(d.commit_indices(&mut ib, vec![0, 1]).is_err());
        assert!(d.commit_vertices(&mut vb, vertices(2)).is_err());
        assert_eq!(ib.indices(), [2, 1, 0]);
        assert_eq!(vb.unwrap().count(), 3);
    }

    #[test]
    fn indexed_colors_and_text_publish_together() {
        let mut d = Device::new((16, 16), false, 1).unwrap();
        d.lighting = false;
        d.cull = Cull::None;
        let vertices = [[-1., -1., 0.5], [1., -1., 0.5], [0., 1., 0.5]].map(|position| {
            Vertex::NormalColored {
                position,
                normal: [0., 0., 1.],
                argb: 0xffff0000,
            }
        });
        let buffer =
            VertexBuffer::upload(Layout::PositionNormalColored, vertices.into_iter().map(Ok))
                .unwrap();
        assert!(buffer
            .vertices(Layout::PositionNormalColored)
            .unwrap()
            .eq(vertices));
        let draw = |vertices| IndexedDraw {
            primitive: Primitive::TriangleList,
            base_vertex: 0,
            vertices,
            start_index: 0,
            primitive_count: 1,
        };
        let mut image = vec![0; 16 * 16 * 2];
        assert!(d.begin_overlay(&mut image).is_err());
        d.clear_target(0xff000000).unwrap();
        d.begin_scene().unwrap();
        assert_eq!(
            d.draw_indexed(&buffer, &[0, 1, 2], draw(1..3)),
            Err(Error::InvalidCall)
        );
        assert_eq!(
            d.draw_indexed(&buffer, &[0, 1, 3], draw(0..3)),
            Err(Error::InvalidCall)
        );
        d.draw_indexed(&buffer, &[0, 1, 2], draw(0..3)).unwrap();
        d.begin_overlay(&mut image).unwrap();
        let center = (8 * 16 + 8) * 2;
        assert_eq!(image[center..center + 2], 0xf800u16.to_le_bytes());
        image[..2].copy_from_slice(&0xffffu16.to_le_bytes());
        d.begin_overlay(&mut image).unwrap();
        assert!(d.clear_target(0).is_err());
        assert!(d.draw_indexed(&buffer, &[0, 1, 2], draw(0..3)).is_err());
        assert!(d.frame().is_none());
        d.end_scene().unwrap();
        assert!(d.present().is_err());
        d.present_overlay(&mut image).unwrap();
        assert_eq!(&d.frame().unwrap().2[..2], &[255, 255]);
        assert!(!d.overlay_active());
    }

    #[test]
    fn winding_and_depth_clipping_follow_d3d_conventions() {
        let mut d = Device::new((32, 32), false, 1).unwrap();
        d.lighting = false;
        for (cull, z, visible) in [
            (Cull::Clockwise, 0.5, true),
            (Cull::CounterClockwise, 0.5, false),
            (Cull::None, -0.5, false),
            (Cull::None, 1.5, false),
        ] {
            let vertices = [[-1., -1., z], [1., -1., z], [0., 1., z]];
            let b = VertexBuffer::upload(
                Layout::PositionColored,
                vertices.into_iter().map(|position| {
                    Ok(Vertex::Colored {
                        position,
                        argb: 0xffffffff,
                    })
                }),
            )
            .unwrap();
            d.clear_target(0xff000000).unwrap();
            d.cull = cull;
            d.begin_scene().unwrap();
            d.draw(Primitive::TriangleList, &b, 0, 1).unwrap();
            d.end_scene().unwrap();
            d.present().unwrap();
            assert_eq!(d.frame().unwrap().2.iter().any(|&v| v != 0), visible);
        }
    }

    #[test]
    fn scene_order_ranges_and_publication() {
        let mut d = Device::new((32, 32), false, 1).unwrap();
        let b = VertexBuffer::upload(
            Layout::PositionColored,
            [[-1., -1., 0.5], [1., -1., 0.5], [0., 1., 0.5]]
                .into_iter()
                .map(|position| {
                    Ok(Vertex::Colored {
                        position,
                        argb: 0xffff0000,
                    })
                }),
        )
        .unwrap();
        d.cull = Cull::None;
        d.lighting = false;
        assert!(d.end_scene().is_err());
        assert!(d.draw(Primitive::TriangleList, &b, 0, 1).is_err());
        d.clear_target(0xff0000ff).unwrap();
        d.begin_scene().unwrap();
        assert!(d.present().is_err());
        assert!(d.begin_scene().is_err());
        assert!(d.draw(Primitive::TriangleList, &b, 1, 1).is_err());
        assert!(d.draw(Primitive::TriangleList, &b, 0, u32::MAX).is_err());
        d.draw(Primitive::TriangleList, &b, 0, 1).unwrap();
        d.end_scene().unwrap();
        assert!(d.frame().is_none());
        d.present().unwrap();
        let (generation, _, pixels) = d.frame().unwrap();
        assert_eq!(generation, 1);
        assert_eq!(&pixels[..2], &31u16.to_le_bytes());
        let centre = 2 * (16 * 32 + 16);
        assert_eq!(&pixels[centre..centre + 2], &0xf800u16.to_le_bytes());
    }
}
