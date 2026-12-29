//! Multisample color and depth belong to an EGL surface. Only the resolved
//! RGB565 image is visible to display, texture copies and guest readback.
use super::*;
use crate::multisample;

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct SamplePlanes {
    pub(super) planes: Vec<RenderTarget>,
    pub(super) dirty: bool,
}

impl SamplePlanes {
    pub(super) fn valid_size(width: u32, height: u32, count: usize) -> bool {
        width > 0
            && height > 0
            && multisample::grid_offsets(count).is_some()
            && u64::from(width) * u64::from(height) <= 4 * 1024 * 1024 / (count as u64 + 1)
    }

    pub(super) fn scale(&self, requested: u8) -> u8 {
        if self.planes.is_empty() {
            requested
        } else {
            1
        }
    }

    pub(super) fn download(&mut self, gpu: &mut crate::gpu::Renderer) -> Result<(), String> {
        if gpu.has_samples() {
            if self.dirty {
                gpu.read_samples(&mut self.planes)?;
            }
            gpu.read_sample_depths(&mut self.planes)?;
        }
        Ok(())
    }
}

impl SurfaceBuffers {
    pub fn new_multisample(width: u32, height: u32, count: u32) -> Option<Self> {
        if !SamplePlanes::valid_size(width, height, count as usize) {
            return None;
        }
        let mut surface = Self::new_rgb565(width, height);
        surface.samples.planes = vec![surface.target.clone(); count as usize];
        Some(surface)
    }

    pub fn sample_count(&self) -> u32 {
        self.samples.planes.len() as u32
    }
}

impl Context {
    pub fn sample_count(&self) -> u32 {
        self.samples.planes.len() as u32
    }

    fn swap_sample(&mut self, index: usize) {
        std::mem::swap(&mut self.target, &mut self.samples.planes[index]);
        if let Some(gpu) = &mut self.gpu {
            gpu.swap_sample(index);
        }
    }

    /// The guest arrays and timing are processed once. Each pass then uses
    /// its own destination for depth testing, masks and blending.
    pub(super) fn sample_passes(&mut self, mut draw: impl FnMut(&mut Self, [f32; 2])) {
        let Some(grid) = multisample::grid_offsets(self.samples.planes.len()) else {
            draw(self, [0.; 2]);
            return;
        };
        if let Some(gpu) = &mut self.gpu {
            if let Err(e) = gpu.prepare_samples(&self.samples.planes) {
                self.gpu_failure("sample attachments", e);
                return;
            }
        }
        let enabled = self.es11.extra_enables.contains(&0x809d);
        for (index, &offset) in grid.iter().enumerate() {
            self.swap_sample(index);
            draw(self, if enabled { offset } else { [0.; 2] });
            self.swap_sample(index);
            if self.gpu_failed {
                break;
            }
        }
        self.samples.dirty = true;
    }

    pub(super) fn sample_viewport(&self) -> (u32, u32) {
        let (_, _, w, h) = self.state.viewport;
        (w.max(0) as u32, h.max(0) as u32)
    }

    pub fn resolve_samples(&mut self) {
        if !self.samples.dirty || self.gpu_failed {
            return;
        }
        if let Some(gpu) = &mut self.gpu {
            if gpu.has_samples() {
                if let Err(e) = gpu.read_samples(&mut self.samples.planes) {
                    self.gpu_failure("sample readback", e);
                    return;
                }
            }
        }
        if !multisample::resolve(&self.samples.planes, &mut self.target.color) {
            self.gpu_failure("resolve", "inconsistent sample dimensions".into());
            return;
        }
        for pixel in self.target.color.chunks_exact_mut(4) {
            pixel.copy_from_slice(&raster::rgb565_pixel([pixel[0], pixel[1], pixel[2], 255]));
        }
        if let Some(gpu) = &mut self.gpu {
            self.scratch.resize(self.target.color.len() / 2, 0);
            self.target.to_rgb565(&mut self.scratch);
            if let Err(e) = gpu.write_rgb565(self.target.width, self.target.height, &self.scratch) {
                self.gpu_failure("resolved color upload", e);
                return;
            }
        }
        self.samples.dirty = false;
    }
}
