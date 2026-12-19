//! Only the presentation surface belongs to the window. Additional color
//! surfaces own their pixels and can share compatible depth attachments.
use super::*;
use pocket_gles::raster::{CompareFunc, RenderTarget, Stencil, StencilTest};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(super) struct Color {
    pub target: RenderTarget,
    pub format: u32,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Depth {
    size: (u32, u32),
    pixels: Vec<f32>,
    stencil: Option<Stencil>,
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Targets {
    pub colors: HashMap<u32, Color>,
    pub depths: HashMap<u32, Depth>,
    pub color: u32,
    pub depth: u32,
    pub back: u32,
    pub auto: u32,
}
fn supported_size(w: u32, h: u32) -> bool {
    (1..=2048).contains(&w) && (1..=2048).contains(&h)
}
fn color(w: u32, h: u32, format: u32) -> Color {
    let mut target = RenderTarget::with_format(w, h, format == 4);
    target.depth = Vec::new();
    Color { target, format }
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
        if self.back == id {
            self.back = 0
        }
        if self.auto == id {
            self.auto = 0
        }
    }
    fn budget(&self, w: u32, h: u32) -> Result<()> {
        let used = self
            .colors
            .values()
            .map(|x| x.target.color.len())
            .sum::<usize>()
            + self
                .depths
                .values()
                .map(|x| x.pixels.len() * 5)
                .sum::<usize>();
        if used + (w * h * 5) as usize > 64 << 20 {
            return Err(OOM);
        }
        Ok(())
    }
    pub fn render(
        &mut self,
        dev: &mut Device,
        states: &[u32],
        draw: impl FnOnce(&mut Device) -> Result<()>,
    ) -> Result<()> {
        let test = if states[22] != 0 {
            Some(StencilTest {
                comparison: CompareFunc::from_enum(pocket_gles::GL_NEVER + states[26] - 1)
                    .ok_or(INVALID)?,
                reference: states[27] as u8,
                read_mask: states[28] as u8,
                write_mask: states[29] as u8,
                fail: states[23],
                depth_fail: states[24],
                pass: states[25],
            })
        } else {
            None
        };
        let run = |dev: &mut Device| {
            dev.set_attachment_tests(states[48] != 0, test)
                .map_err(status)?;
            draw(dev)
        };
        self.with_attachments(dev, run)
    }
    pub fn with_attachments(
        &mut self,
        dev: &mut Device,
        run: impl FnOnce(&mut Device) -> Result<()>,
    ) -> Result<()> {
        if self.color == 0 {
            return run(dev);
        }
        let target = &mut self.colors.get_mut(&self.color).ok_or(INVALID)?.target;
        let Some(depth) = self.depths.get_mut(&self.depth) else {
            return dev.with_target(target, run);
        };
        std::mem::swap(&mut target.depth, &mut depth.pixels);
        std::mem::swap(&mut target.stencil, &mut depth.stencil);
        let result = dev.with_target(target, run);
        std::mem::swap(&mut target.depth, &mut depth.pixels);
        std::mem::swap(&mut target.stencil, &mut depth.stencil);
        result
    }
    pub fn valid(&self) -> bool {
        if self.color != 0 && !self.colors.contains_key(&self.color) {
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
            supported_size(t.width, t.height)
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
    pub(super) fn target_call(&mut self, c: &mut CallCtx, name: &str, a: [u32; 8]) -> Result<u32> {
        let d = self.display.as_ref().ok_or(INVALID)?;
        match name {
            "CreateRenderTarget" | "CreateDepthStencilSurface" => {
                let depth = name == "CreateDepthStencilSurface";
                let out = if depth { a[4] } else { a[5] };
                write(c, out, &[0])?;
                let (w, h, fmt) = (a[0], a[1], a[2]);
                require(supported_size(w, h))?;
                if a[3] != 0
                    || (if depth {
                        !matches!(fmt, 23 | 24)
                    } else {
                        a[4] != 0 || !matches!(fmt, 2..=4)
                    })
                {
                    return Err(UNAVAILABLE);
                }
                self.targets.budget(w, h)?;
                let id = self.publish(c, Kind::Surface, 0, out)?;
                if depth {
                    let n = (w * h) as usize;
                    self.targets.depths.insert(
                        id,
                        Depth {
                            size: (w, h),
                            pixels: vec![1.; n],
                            stencil: (fmt == 23).then(|| Stencil {
                                pixels: vec![0; n],
                                test: None,
                            }),
                        },
                    );
                } else {
                    self.targets.colors.insert(id, color(w, h, fmt));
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
                    return Err(0x8d3d_0866);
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
                if primary {
                    require(z == self.targets.auto || z == 0)?;
                } else {
                    if let Some(&(parent, level)) = self.surfaces.get(&rt) {
                        let r = self.resources.get(&parent).ok_or(INVALID)?;
                        require(r.usage & 1 != 0 && !r.locked && !d.textures.contains(&parent))?;
                        if !self.targets.colors.contains_key(&rt) {
                            let (w, h, _, _) = r.level(level)?;
                            self.targets.budget(w, h)?;
                            let mut image = color(w, h, r.format);
                            d.device
                                .read_level(
                                    r.texture.as_ref().ok_or(INVALID)?,
                                    level,
                                    &mut image.target.color,
                                )
                                .map_err(status)?;
                            self.targets.colors.insert(rt, image);
                        }
                    }
                    let target = &self.targets.colors.get(&rt).ok_or(INVALID)?.target;
                    require(
                        z == 0
                            || self
                                .targets
                                .depths
                                .get(&z)
                                .is_some_and(|depth| depth.size == (target.width, target.height)),
                    )?;
                }
                let old = (self.targets.color, self.targets.depth);
                if let Some(&(parent, level)) = self.surfaces.get(&old.0) {
                    let r = self.resources.get(&parent).ok_or(INVALID)?;
                    let pixels = &self.targets.colors.get(&old.0).ok_or(INVALID)?.target.color;
                    self.display
                        .as_mut()
                        .ok_or(INVALID)?
                        .device
                        .update_level(r.texture.as_ref().ok_or(INVALID)?, level, pixels)
                        .map_err(status)?;
                }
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
            (
                if z.stencil.is_some() { 23 } else { 24 },
                2,
                z.size.0,
                z.size.1,
            )
        } else {
            let rt = self.targets.colors.get(&id).ok_or(INVALID)?;
            (rt.format, 1, rt.target.width, rt.target.height)
        };
        let bpp = if matches!(fmt, 4 | 24) { 2 } else { 4 };
        write(
            c,
            a[0],
            &[fmt, ty, u32::from(ty != 2), 1, w * h * bpp, 0, w, h],
        )?;
        Ok(0)
    }
}
