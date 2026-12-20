//! Only the presentation surface belongs to the window. Additional color
//! surfaces own their pixels and can share compatible depth attachments.
use super::*;
pub(super) mod samples;
use pocket_gles::raster::RenderTarget;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(super) struct Color {
    pub target: RenderTarget,
    pub format: u32,
    #[serde(skip)]
    pub texture: Option<(u32, u32)>,
}
use pocket_d3dm::Depth;
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Targets {
    #[serde(skip)]
    pub samples: samples::Samples,
    #[serde(skip)]
    pub viewport: Option<[u32; 6]>,
    pub colors: HashMap<u32, Color>,
    pub depths: HashMap<u32, Depth>,
    #[serde(skip)]
    pub formats: HashMap<u32, u32>,
    pub color: u32,
    pub depth: u32,
    pub back: u32,
    pub auto: u32,
}
fn pass(
    dev: &mut Device,
    keys: pocket_gles::gpu::AttachmentKeys,
    target: &mut RenderTarget,
    depth: Option<&mut Depth>,
    run: impl FnOnce(&mut Device) -> Result<()>,
) -> Result<()> {
    dev.with_depth_target(keys, target, depth, run)
        .map_err(status)?
}
fn supported_size(w: u32, h: u32) -> bool {
    (1..=2048).contains(&w) && (1..=2048).contains(&h)
}
fn color(w: u32, h: u32, format: u32) -> Color {
    let target = RenderTarget::color_only(w, h, format == 4);
    Color {
        target,
        format,
        texture: None,
    }
}
impl Targets {
    pub fn contains(&self, id: u32) -> bool {
        id != 0
            && (self.back == id
                || self.auto == id
                || self.colors.contains_key(&id)
                || self.depths.contains_key(&id))
    }
    pub fn active(&self, id: u32) -> bool {
        id != 0 && (id == self.color || id == self.depth)
    }
    pub fn remove(&mut self, id: u32) {
        self.colors.remove(&id);
        self.depths.remove(&id);
        self.formats.remove(&id);
        if self.back == id {
            self.back = 0
        }
        if self.auto == id {
            self.auto = 0
        }
    }
    fn budget(&self, additional: usize) -> Result<()> {
        let color_bytes = self
            .colors
            .values()
            .map(|c| c.target.color.len())
            .sum::<usize>();
        let depth_bytes = self
            .depths
            .values()
            .map(|d| {
                std::mem::size_of_val(d.pixels.as_slice())
                    + d.stencil.as_ref().map_or(0, |s| s.pixels.len())
            })
            .sum::<usize>();
        if (color_bytes + depth_bytes + additional) as u64 + self.samples.bytes() > 64 << 20 {
            return Err(OOM);
        }
        Ok(())
    }
    fn matches_depth(&self, id: u32, size: (u32, u32)) -> bool {
        id == 0 || self.depths.get(&id).is_some_and(|d| d.size == size)
    }
    pub fn viewport(&self, dev: &Device) -> [u32; 6] {
        self.viewport.unwrap_or_else(|| {
            let (w, h) = self
                .colors
                .get(&self.color)
                .map_or(dev.size(), |c| (c.target.width, c.target.height));
            [0, 0, w, h, 0, 1f32.to_bits()]
        })
    }
    pub fn valid_viewport(&self, dev: &Device, [x, y, w, h, near, far]: [u32; 6]) -> bool {
        let size = self
            .colors
            .get(&self.color)
            .map_or(dev.size(), |c| (c.target.width, c.target.height));
        let (near, far) = (f32::from_bits(near), f32::from_bits(far));
        w != 0
            && h != 0
            && x.checked_add(w).is_some_and(|r| r <= size.0)
            && y.checked_add(h).is_some_and(|b| b <= size.1)
            && near >= 0.
            && near <= far
            && far <= 1.
    }
    fn depth_format(&self, id: u32, z: &Depth) -> u32 {
        self.formats
            .get(&id)
            .copied()
            .unwrap_or(if z.stencil.is_some() { 23 } else { 24 })
    }
    pub fn stencil_mask(&self) -> u8 {
        let fmt = self
            .depths
            .get(&self.depth)
            .map(|z| self.depth_format(self.depth, z))
            .unwrap_or_else(|| self.formats.get(&0).copied().unwrap_or(23));
        pocket_d3dm::format::stencil_mask(fmt)
    }
    pub fn render(
        &mut self,
        dev: &mut Device,
        states: &[u32],
        transformed: bool,
        draw: impl Fn(&mut Device) -> Result<()>,
    ) -> Result<()> {
        let test = pocket_d3dm::stencil_test(
            states[22..30].try_into().map_err(|_| INVALID)?,
            self.stencil_mask(),
        )
        .map_err(status)?;
        let viewport = self.viewport;
        let run = |dev: &mut Device| {
            dev.set_attachment_tests(states[48] != 0, test)
                .map_err(status)?;
            if let Some([x, y, w, h, near, far]) = viewport {
                dev.with_viewport(
                    [x, y, w, h],
                    [f32::from_bits(near), f32::from_bits(far)],
                    transformed,
                    &draw,
                )
                .map_err(status)?
            } else {
                draw(dev)
            }
        };
        if !transformed && self.samples.count(self.color) != 0 {
            let [_, _, w, h, _, _] = self.viewport(dev);
            return self
                .samples
                .run(dev, self.color, self.depth, Some((w, h)), run);
        }
        self.with_attachments(dev, run)
    }
    pub fn with_attachments(
        &mut self,
        dev: &mut Device,
        run: impl Fn(&mut Device) -> Result<()>,
    ) -> Result<()> {
        if self.samples.count(self.color) != 0 {
            return self.samples.run(dev, self.color, self.depth, None, run);
        }
        if self.color == 0 {
            return run(dev);
        }
        let color = self.colors.get_mut(&self.color).ok_or(INVALID)?;
        let keys = pocket_gles::gpu::AttachmentKeys {
            color: self.color,
            depth: self.depth,
            texture: color.texture,
        };
        pass(
            dev,
            keys,
            &mut color.target,
            self.depths.get_mut(&self.depth),
            run,
        )
    }
    pub fn valid(&self) -> bool {
        if self.formats.iter().any(|(&id, &fmt)| {
            pocket_d3dm::format::depth_bytes(fmt).is_none()
                || id != 0
                    && self.depths.get(&id).is_none_or(|z| {
                        z.stencil.is_some() != (pocket_d3dm::format::stencil_mask(fmt) != 0)
                    })
        }) {
            return false;
        }
        if self.budget(0).is_err() || (self.color != 0 && !self.colors.contains_key(&self.color)) {
            return false;
        }
        if self.depth != 0
            && !self.depths.get(&self.depth).is_some_and(|d| {
                self.colors
                    .get(&self.color)
                    .is_some_and(|c| d.size == (c.target.width, c.target.height))
            })
        {
            return false;
        }
        self.colors.values().all(|c| {
            let t = &c.target;
            matches!(c.format, 2..=4)
                && t.rgb565 == (c.format == 4)
                && supported_size(t.width, t.height)
                && t.color.len() == (t.width * t.height * 4) as usize
                && t.depth.is_empty()
                && t.stencil.is_none()
        }) && self.depths.values().all(|d| {
            supported_size(d.size.0, d.size.1)
                && d.pixels.len() == (d.size.0 * d.size.1) as usize
                && d.stencil
                    .as_ref()
                    .is_none_or(|s| s.pixels.len() == d.pixels.len())
        })
    }
}
impl Session {
    pub(super) fn capture_targets(&mut self) -> std::result::Result<(), String> {
        let Some(d) = self.display.as_mut() else {
            return Ok(());
        };
        let dev = &mut d.device;
        dev.capture_attachments()?;
        self.targets.samples.capture(dev)?;
        for (&key, color) in &mut self.targets.colors {
            if self.targets.samples.count(key) != 0 {
                continue;
            }
            if let Some(&(parent, level)) = self.surfaces.get(&key) {
                let t = self
                    .resources
                    .get(&parent)
                    .and_then(|r| r.texture.as_ref())
                    .ok_or("missing target texture")?;
                if dev.accelerated_targets() {
                    dev.read_level(t, level, &mut color.target.color)
                        .map_err(|_| "invalid render texture")?;
                } else if key == self.targets.color {
                    // A checkpoint can occur before the usual unbind flush.
                    dev.update_level(t, level, &color.target.color)
                        .map_err(|_| "invalid target level")?;
                }
            } else {
                dev.capture_color(key, &mut color.target)?
            }
        }
        for (&key, z) in &mut self.targets.depths {
            if self.targets.samples.count(key) != 0 {
                continue;
            }
            dev.capture_depth(key, z.size, &mut z.pixels, z.stencil.as_mut())?;
        }
        Ok(())
    }
    pub(super) fn create_color(
        &mut self,
        c: &mut CallCtx,
        w: u32,
        h: u32,
        fmt: u32,
    ) -> Result<u32> {
        require(supported_size(w, h))?;
        self.targets.budget((w * h * 4) as usize)?;
        let id = self.allocate(c, Kind::Surface, 0)?;
        self.targets.colors.insert(id, color(w, h, fmt));
        Ok(id)
    }
    pub(super) fn target_call(&mut self, c: &mut CallCtx, name: &str, a: [u32; 8]) -> Result<u32> {
        let d = self.display.as_ref().ok_or(INVALID)?;
        match name {
            "CreateRenderTarget" | "CreateDepthStencilSurface" => {
                let depth = name == "CreateDepthStencilSurface";
                let out = if depth { a[4] } else { a[5] };
                write(c, out, &[0])?;
                let (w, h, fmt) = (a[0], a[1], a[2]);
                require(supported_size(w, h))?;
                if !samples::supported(a[3])
                    || (if depth {
                        !matches!(fmt, 21..=26)
                    } else {
                        a[4] != 0 || !matches!(fmt, 2..=4)
                    })
                {
                    return Err(UNAVAILABLE);
                }
                let id = if depth {
                    self.targets.budget(
                        (w * h) as usize
                            * if pocket_d3dm::format::stencil_mask(fmt) != 0 {
                                5
                            } else {
                                4
                            },
                    )?;
                    let id = self.allocate(c, Kind::Surface, 0)?;
                    self.targets.depths.insert(id, Depth::new(w, h, fmt));
                    self.targets.formats.insert(id, fmt);
                    id
                } else {
                    self.create_color(c, w, h, fmt)?
                };
                if let Err(hr) = self
                    .targets
                    .add_samples(id, (w, h), fmt, a[3])
                    .and_then(|_| write(c, out, &[id]))
                {
                    self.remove(c, id);
                    return Err(hr);
                }
            }
            "GetRenderTarget" | "GetDepthStencilSurface" | "GetBackBuffer" => {
                let depth = name == "GetDepthStencilSurface";
                let out = if name == "GetBackBuffer" {
                    require(a[0] == 0 && a[1] == 0)?;
                    a[2]
                } else {
                    a[0]
                };
                let t = &self.targets;
                let bound = if depth {
                    t.depth
                } else if name == "GetRenderTarget" {
                    t.color
                } else {
                    0
                };
                if bound != 0 {
                    return self.return_ref(c, out, bound);
                }
                if depth && (t.color != 0 || d.auto_format == 0) {
                    write(c, out, &[0])?;
                    return Err(Hresult(0x8d3d_0866));
                }
                let cached = if depth { t.auto } else { t.back };
                if cached != 0 {
                    return self.return_ref(c, out, cached);
                }
                let id = self.publish(c, Kind::Surface, 0, out)?;
                if depth {
                    self.targets.auto = id
                } else {
                    self.targets.back = id
                }
            }
            "SetRenderTarget" => {
                let (rt, z) = (a[0], a[1]);
                require(rt != 0)?;
                let primary = rt == self.targets.back;
                if !primary && z != 0 {
                    require(self.targets.samples.count(rt) == self.targets.samples.count(z))?;
                }
                if primary {
                    require(z == self.targets.auto || z == 0)?;
                } else if let Some(&(parent, level)) = self.surfaces.get(&rt) {
                    let r = self.resources.get(&parent).ok_or(INVALID)?;
                    require(r.usage & 1 != 0 && !r.locked && !d.textures.contains(&parent))?;
                    let (w, h, _, _) = r.level(level)?;
                    // Validate before allocating or caching a view of the texture.
                    require(self.targets.matches_depth(z, (w, h)))?;
                    if !self.targets.colors.contains_key(&rt) {
                        self.targets.budget((w * h * 4) as usize)?;
                        let texture = r.texture.as_ref().ok_or(INVALID)?;
                        let mut image = color(w, h, r.format);
                        d.device
                            .read_level(texture, level, &mut image.target.color)
                            .map_err(status)?;
                        image.texture = Some((texture.context_name(), level));
                        self.targets.colors.insert(rt, image);
                    }
                } else {
                    let t = &self.targets.colors.get(&rt).ok_or(INVALID)?.target;
                    require(self.targets.matches_depth(z, (t.width, t.height)))?;
                }
                let old = (self.targets.color, self.targets.depth);
                let dev = &mut self.display.as_mut().ok_or(INVALID)?.device;
                if !primary && dev.accelerated_targets() {
                    // Validate the actual attachment combination before changing the binding.
                    // If the driver rejects it, migrate the whole offscreen set together.
                    self.targets.color = rt;
                    self.targets.depth = z;
                    let ready = self.targets.with_attachments(dev, |_| Ok(()));
                    (self.targets.color, self.targets.depth) = old;
                    if ready.is_err() {
                        self.capture_targets().map_err(|_| INVALID)?;
                        self.display
                            .as_mut()
                            .ok_or(INVALID)?
                            .device
                            .use_software_targets()
                            .map_err(status)?;
                    }
                }
                let device = &mut self.display.as_mut().ok_or(INVALID)?.device;
                if let Some(&(parent, level)) = self
                    .surfaces
                    .get(&old.0)
                    .filter(|_| !device.accelerated_targets())
                {
                    let r = self.resources.get(&parent).ok_or(INVALID)?;
                    let pixels = &self.targets.colors.get(&old.0).ok_or(INVALID)?.target.color;
                    device
                        .update_level(r.texture.as_ref().ok_or(INVALID)?, level, pixels)
                        .map_err(status)?;
                }
                self.targets.viewport = None;
                self.targets.color = if primary { 0 } else { rt };
                self.targets.depth = if primary { 0 } else { z };
                for id in [old.0, old.1] {
                    if id != 0 {
                        self.collect(c, id)
                    }
                }
            }
            _ => return Err(UNAVAILABLE),
        }
        Ok(0)
    }
    pub(super) fn target_surface(
        &mut self,
        c: &mut CallCtx,
        id: u32,
        name: &str,
        a: [u32; 8],
    ) -> Result<u32> {
        let d = self.display.as_ref().ok_or(INVALID)?;
        if name == "GetDevice" {
            let device = d.id;
            return self.return_ref(c, a[0], device);
        }
        if name != "GetDesc" {
            return Err(UNAVAILABLE);
        }
        let (w, h) = d.device.size();
        let (fmt, ty, w, h) = if id == self.targets.back {
            (4, 5, w, h)
        } else if id == self.targets.auto {
            (d.auto_format, 2, w, h)
        } else if let Some(z) = self.targets.depths.get(&id) {
            (self.targets.depth_format(id, z), 2, z.size.0, z.size.1)
        } else {
            let rt = self.targets.colors.get(&id).ok_or(INVALID)?;
            (rt.format, 1, rt.target.width, rt.target.height)
        };
        let samples =
            self.targets
                .samples
                .count(if id == self.targets.back || id == self.targets.auto {
                    0
                } else {
                    id
                });
        let bpp = if let Some(n) = pocket_d3dm::format::depth_bytes(fmt) {
            n
        } else {
            pocket_d3dm::format::unit(fmt).map_err(status)?
        };
        write(
            c,
            a[0],
            &[fmt, ty, u32::from(ty != 2), 1, w * h * bpp, samples, w, h],
        )?;
        Ok(0)
    }
}
