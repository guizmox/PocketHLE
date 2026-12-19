//! Discard presentation owns the sample planes until the next Present.
//! Text overlays consume the same resolved frame as ordinary presentation.
use super::{Device, Error};
use pocket_gles::{
    gpu::AttachmentKeys,
    raster::{RenderTarget, Stencil},
};

#[derive(Default)]
pub(super) struct Passes {
    pub surfaces: super::surfaces::Surfaces,
    planes: Vec<RenderTarget>,
    dirty: bool,
}
impl Passes {
    pub fn new(size: (u32, u32), n: u32, depth: bool, mask: u8) -> Result<Self, Error> {
        if n == 0 {
            return Ok(Self::default());
        }
        pocket_d3dm::sample_offsets(n as usize)?;
        let (w, h) = size;
        let bytes = 4 + 4 * u64::from(depth) + u64::from(mask != 0);
        if w == 0 || h == 0 || w > 2048 || h > 2048 || u64::from(w * h * n) * bytes > 64 << 20 {
            return Err(Error::WorkLimit);
        }
        let planes = (0..n)
            .map(|_| {
                let mut plane = if depth {
                    RenderTarget::with_format(w, h, true)
                } else {
                    RenderTarget::color_only(w, h, true)
                };
                if mask != 0 {
                    plane.stencil = Some(Stencil {
                        pixels: vec![0; (w * h) as usize],
                        test: None,
                    })
                }
                plane
            })
            .collect();
        Ok(Self {
            planes,
            dirty: false,
            surfaces: Default::default(),
        })
    }
    pub fn busy(&self) -> bool {
        self.dirty || self.surfaces.busy()
    }
    pub fn count(&self) -> u32 {
        self.planes.len() as u32
    }
    pub fn run(
        &mut self,
        dev: &mut Device,
        draw: impl Fn(&mut Device) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.surfaces.active() {
            return self.surfaces.run(dev, draw);
        }
        if self.planes.is_empty() {
            return draw(dev);
        }
        if dev.overlay_active() {
            return Err(Error::InvalidCall);
        }
        let offsets = pocket_d3dm::sample_offsets(self.planes.len())?;
        let size = dev.size();
        let (depth, test) = dev.attachment_tests();
        self.dirty = true;
        for (i, (plane, &offset)) in self.planes.iter_mut().zip(offsets).enumerate() {
            let keys = AttachmentKeys {
                color: 4 + i as u32,
                depth: if plane.depth.is_empty() {
                    0
                } else {
                    8 + i as u32
                },
                texture: None,
            };
            dev.sample_pass(size, offset, |dev| {
                dev.with_target(keys, plane, |dev| {
                    dev.set_attachment_tests(depth, test)?;
                    draw(dev)
                })
            })??;
        }
        Ok(())
    }
    pub fn resolve(&mut self, dev: &mut Device) -> Result<(), Error> {
        if !self.dirty {
            return Ok(());
        }
        for (i, p) in self.planes.iter_mut().enumerate() {
            dev.capture_color(4 + i as u32, p)
                .map_err(|_| Error::Renderer)?;
        }
        let rgba = pocket_d3dm::resolve_samples(&self.planes)?;
        dev.write_back_buffer(&pocket_d3dm::format::encode(4, &rgba)?)?;
        self.dirty = false;
        Ok(())
    }
}
