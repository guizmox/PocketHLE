//! Portable sample planes. Each subpixel uses the existing GLES render pass
//! (including its depth and stencil tests). Resolve only on a consumer read.
//! No host-only sample storage is lost across renderer migration or snapshots.
use super::*;

#[derive(Default, Serialize, Deserialize)]
pub(in crate::d3dm) struct Samples {
    colors: HashMap<u32, Vec<RenderTarget>>,
    depths: HashMap<u32, Vec<Depth>>,
}
pub(in crate::d3dm) fn supported(n: u32) -> bool {
    matches!(n, 0 | 2 | 4)
}
// COM objects are DWORD aligned. The low bits select the plane, with
// separate reserved keys for the implicit display color and depth.
fn key(id: u32, i: usize, base: u32) -> u32 {
    if id == 0 {
        base + i as u32
    } else {
        id + i as u32
    }
}
fn positions(n: usize) -> Result<&'static [[f32; 2]]> {
    match n {
        2 => Ok(&[[-0.25, -0.25], [0.25, 0.25]]),
        4 => Ok(&[
            [-0.125, -0.375],
            [0.375, -0.125],
            [-0.375, 0.125],
            [0.125, 0.375],
        ]),
        _ => Err(INVALID),
    }
}
impl Samples {
    pub fn count(&self, id: u32) -> u32 {
        self.colors.get(&id).map_or_else(
            || self.depths.get(&id).map_or(0, |v| v.len() as u32),
            |v| v.len() as u32,
        )
    }
    pub fn remove(&mut self, dev: &mut Device, id: u32) {
        for i in 0..self.count(id).max(1) {
            dev.release_attachment(id + i);
        }
        self.colors.remove(&id);
        self.depths.remove(&id);
    }
    pub(in crate::d3dm) fn bytes(&self) -> u64 {
        self.colors
            .values()
            .flatten()
            .map(|t| t.color.len() as u64)
            .sum::<u64>()
            + self
                .depths
                .values()
                .flatten()
                .map(|z| {
                    4 * z.pixels.len() as u64
                        + z.stencil.as_ref().map_or(0, |s| s.pixels.len() as u64)
                })
                .sum::<u64>()
    }
    pub fn valid(&self, t: &Targets, d: Option<&Display>) -> bool {
        let Some(d) = d else {
            return self.colors.is_empty() && self.depths.is_empty();
        };
        let valid_id = |id: u32| id == 0 || id >= 16 && id.is_multiple_of(4);
        let primary = self.count(0);
        if self.colors.get(&0).map_or(0, Vec::len) != primary as usize
            || self.depths.get(&0).map_or(0, Vec::len)
                != if d.auto_format == 0 {
                    0
                } else {
                    primary as usize
                }
        {
            return false;
        }
        if t.depth != 0 && self.count(t.color) != self.count(t.depth) {
            return false;
        }
        self.colors.iter().all(|(&id, planes)| {
            let (size, fmt) = if id == 0 {
                (d.device.size(), 4)
            } else if let Some(c) = t.colors.get(&id) {
                ((c.target.width, c.target.height), c.format)
            } else {
                return false;
            };
            valid_id(id)
                && positions(planes.len()).is_ok()
                && planes.iter().all(|p| {
                    (p.width, p.height) == size
                        && supported_size(p.width, p.height)
                        && p.rgb565 == (fmt == 4)
                        && p.color.len() == (p.width * p.height * 4) as usize
                        && p.depth.is_empty()
                        && p.stencil.is_none()
                })
        }) && self.depths.iter().all(|(&id, planes)| {
            let (size, stencil) = if id == 0 {
                (d.device.size(), d.auto_format == 23)
            } else if let Some(z) = t.depths.get(&id) {
                (z.size, z.stencil.is_some())
            } else {
                return false;
            };
            valid_id(id)
                && positions(planes.len()).is_ok()
                && planes.iter().all(|z| {
                    z.size == size
                        && supported_size(size.0, size.1)
                        && z.pixels.len() == (size.0 * size.1) as usize
                        && z.stencil.is_some() == stencil
                        && z.stencil
                            .as_ref()
                            .is_none_or(|s| s.pixels.len() == z.pixels.len())
                })
        })
    }
    pub fn run(
        &mut self,
        dev: &mut Device,
        id: u32,
        z: u32,
        viewport: Option<(u32, u32)>,
        run: impl Fn(&mut Device) -> Result<()>,
    ) -> Result<()> {
        let colors = self.colors.get_mut(&id).ok_or(INVALID)?;
        let offsets = positions(colors.len())?;
        let mut depths = if z != 0 || id == 0 {
            self.depths.get_mut(&z)
        } else {
            None
        };
        for (i, (plane, &[dx, dy])) in colors.iter_mut().zip(offsets).enumerate() {
            let depth = depths.as_mut().and_then(|v| v.get_mut(i));
            let keys = pocket_gles::gpu::AttachmentKeys {
                color: key(id, i, 4),
                depth: if depth.is_some() { key(z, i, 8) } else { 0 },
                texture: None,
            };
            let (width, height) = viewport.unwrap_or((plane.width, plane.height));
            let saved = dev.projection;
            for column in dev.projection.chunks_exact_mut(4) {
                column[0] -= 2. * dx * column[3] / width as f32;
                column[1] += 2. * dy * column[3] / height as f32;
            }
            let result = pass(dev, keys, plane, depth, &run);
            dev.projection = saved;
            result?;
        }
        Ok(())
    }
    fn capture_color(
        dev: &mut Device,
        id: u32,
        planes: &mut [RenderTarget],
    ) -> std::result::Result<(), String> {
        for (i, p) in planes.iter_mut().enumerate() {
            dev.capture_color(key(id, i, 4), p)?;
        }
        Ok(())
    }
    pub(super) fn capture(&mut self, dev: &mut Device) -> std::result::Result<(), String> {
        for (&id, planes) in &mut self.colors {
            Self::capture_color(dev, id, planes)?;
        }
        for (&id, planes) in &mut self.depths {
            for (i, p) in planes.iter_mut().enumerate() {
                dev.capture_depth(key(id, i, 8), p.size, &mut p.pixels, p.stencil.as_mut())?;
            }
        }
        Ok(())
    }
    pub fn resolve(&mut self, dev: &mut Device, id: u32) -> Result<Vec<u8>> {
        let planes = self.colors.get_mut(&id).ok_or(INVALID)?;
        Self::capture_color(dev, id, planes).map_err(|_| INVALID)?;
        let n = planes.len() as u16;
        let mut out = Vec::new();
        out.try_reserve_exact(planes[0].color.len())
            .map_err(|_| OOM)?;
        for i in 0..planes[0].color.len() {
            let sum = planes.iter().map(|p| u16::from(p.color[i])).sum::<u16>();
            out.push(((sum + n / 2) / n) as u8);
        }
        Ok(out)
    }
}
impl Targets {
    pub fn for_display(d: &Display, n: u32) -> Result<Self> {
        let mut targets = Self::default();
        let size = d.device.size();
        targets.add_samples(0, size, 4, n)?;
        if d.auto_format != 0 {
            targets.add_samples(0, size, d.auto_format, n)?;
        }
        Ok(targets)
    }
    pub fn add_samples(&mut self, id: u32, (w, h): (u32, u32), fmt: u32, n: u32) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        require(
            supported(n) && supported_size(w, h) && (id == 0 || id >= 16 && id.is_multiple_of(4)),
        )?;
        self.budget((w * h * n * if fmt == 23 { 5 } else { 4 }) as usize)?;
        if matches!(fmt, 23 | 24) {
            self.samples
                .depths
                .insert(id, (0..n).map(|_| Depth::new(w, h, fmt)).collect());
        } else {
            self.samples.colors.insert(
                id,
                (0..n)
                    .map(|_| RenderTarget::color_only(w, h, fmt == 4))
                    .collect(),
            );
        }
        Ok(())
    }
}
