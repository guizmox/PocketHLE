//! Surface identities are rooted by bindings and never contain host GL names.
use super::{fault, Device, Display, Error, Fault, Machine, Member, Value};
use pocket_d3dm::{format, Depth, Texture};
use pocket_gles::{gpu::AttachmentKeys, raster::RenderTarget};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Serialize, Deserialize)]
struct Color {
    target: RenderTarget,
    owner: Option<(usize, u32)>,
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Surfaces {
    colors: BTreeMap<usize, Color>,
    depths: BTreeMap<usize, (u32, Depth)>,
    back: Option<usize>,
    auto: Option<usize>,
    active: Option<(usize, Option<usize>)>,
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    test: Option<pocket_gles::raster::StencilTest>,
    #[serde(skip)]
    binding: Option<(u32, u32)>,
}
fn key(id: usize) -> Result<u32, Error> {
    u32::try_from(id)
        .ok()
        .and_then(|i| i.checked_add(16))
        .ok_or(Error::InvalidCall)
}
impl Surfaces {
    pub fn trace(&self, id: usize, device: usize, roots: &mut Vec<Value>) {
        if id == device {
            roots.extend(self.back.into_iter().chain(self.auto).map(Value::Reference));
            if let Some((c, z)) = self.active {
                roots.push(Value::Reference(c));
                roots.extend(z.map(Value::Reference))
            }
        } else if self.colors.contains_key(&id)
            || self.depths.contains_key(&id)
            || self.back == Some(id)
            || self.auto == Some(id)
        {
            roots.push(Value::Reference(device));
            if let Some((owner, _)) = self.colors.get(&id).and_then(|c| c.owner) {
                roots.push(Value::Reference(owner))
            }
        }
    }
    pub fn sweep(&mut self, dev: &mut Device, live: &[bool]) {
        let mut retain = |id: usize| {
            if !live[id] {
                if let Ok(k) = key(id) {
                    dev.release_attachment(k)
                }
            }
            live[id]
        };
        self.colors.retain(|&id, _| retain(id));
        self.depths.retain(|&id, _| retain(id));
    }
    pub fn active(&self) -> bool {
        self.active.is_some()
    }
    pub fn allocated(&self) -> bool {
        !self.colors.is_empty() || !self.depths.is_empty()
    }
    pub fn busy(&self) -> bool {
        self.dirty
    }
    pub fn owner(&self) -> Option<usize> {
        self.active
            .and_then(|(id, _)| self.colors.get(&id)?.owner.map(|(owner, _)| owner))
    }
    fn budget(&self, extra: usize) -> Result<(), Fault> {
        let used = self
            .colors
            .values()
            .map(|c| c.target.color.len())
            .sum::<usize>()
            + self
                .depths
                .values()
                .map(|(_, z)| z.pixels.len() * 4 + z.stencil.as_ref().map_or(0, |s| s.pixels.len()))
                .sum::<usize>();
        if self.colors.len() + self.depths.len() + usize::from(extra != 0) > 256
            || used + extra > 64 << 20
        {
            Err(Fault::Budget)
        } else {
            Ok(())
        }
    }
    pub fn mask(&self, default: u8) -> u8 {
        match self.active {
            None => default,
            Some((_, z)) => z
                .and_then(|id| self.depths.get(&id))
                .map_or(0, |(fmt, _)| format::stencil_mask(*fmt)),
        }
    }
    pub fn set_test(&mut self, state: [u32; 8]) -> Result<(), Error> {
        self.test = pocket_d3dm::stencil_test(state, self.mask(0))?;
        Ok(())
    }
    pub fn run(
        &mut self,
        dev: &mut Device,
        draw: impl FnOnce(&mut Device) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (id, z) = self.active.ok_or(Error::InvalidCall)?;
        let c = self.colors.get_mut(&id).ok_or(Error::InvalidCall)?;
        let keys = AttachmentKeys {
            color: key(id)?,
            depth: z.map(key).transpose()?.unwrap_or(0),
            texture: self.binding,
        };
        let depth = z.and_then(|k| self.depths.get_mut(&k).map(|p| &mut p.1));
        let (enabled, _) = dev.attachment_tests();
        let test = self.test;
        self.dirty = true;
        dev.with_depth_target(keys, &mut c.target, depth, |dev| {
            dev.set_attachment_tests(enabled, test)?;
            draw(dev)
        })?
    }
    pub fn flush(
        &mut self,
        dev: &mut Device,
        textures: &HashMap<usize, Texture>,
    ) -> Result<(), Error> {
        if !self.dirty {
            return Ok(());
        }
        let (id, z) = self.active.ok_or(Error::InvalidCall)?;
        let c = self.colors.get_mut(&id).ok_or(Error::InvalidCall)?;
        if let Some((owner, n)) = c.owner {
            let t = textures.get(&owner).ok_or(Error::InvalidCall)?;
            if dev.accelerated_targets() {
                dev.capture_texture(t)?;
                dev.read_level(t, n, &mut c.target.color)?
            } else {
                dev.update_level(t, n, &c.target.color)?
            }
        } else {
            dev.capture_color(key(id)?, &mut c.target)
                .map_err(|_| Error::Renderer)?;
        }
        if let Some(k) = z {
            let (_, z) = self.depths.get_mut(&k).ok_or(Error::InvalidCall)?;
            dev.capture_depth(key(k)?, z.size, &mut z.pixels, z.stencil.as_mut())
                .map_err(|_| Error::Renderer)?;
        }
        self.dirty = false;
        Ok(())
    }
    fn bind(
        &mut self,
        id: usize,
        z: Option<usize>,
        textures: &HashMap<usize, Texture>,
        bound: &[Option<usize>],
    ) -> Result<(), Error> {
        if Some(id) == self.back {
            if z.is_some() && z != self.auto {
                return Err(Error::InvalidCall);
            }
            self.active = None;
            self.binding = None;
            return Ok(());
        }
        let c = self.colors.get(&id).ok_or(Error::InvalidCall)?;
        if z.is_some_and(|k| {
            self.depths
                .get(&k)
                .is_none_or(|(_, d)| d.size != (c.target.width, c.target.height))
        }) {
            return Err(Error::InvalidCall);
        }
        self.binding = if let Some((owner, n)) = c.owner {
            if bound.contains(&Some(owner)) {
                return Err(Error::InvalidCall);
            }
            Some((
                textures
                    .get(&owner)
                    .ok_or(Error::InvalidCall)?
                    .context_name(),
                n,
            ))
        } else {
            None
        };
        self.active = Some((id, z));
        Ok(())
    }
}
impl Display {
    pub(super) fn surface_call(
        &mut self,
        m: &mut Machine,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Null, Reference as Ref};
        const BAD: Fault = Fault::InvalidD3dmCall;
        let s = &mut self.passes.surfaces;
        let id = match (member, args) {
            (Member::CreateColor, [Ref(d), Int(w), Int(h), Int(fmt), Int(0), Int(0)])
            | (Member::CreateDepth, [Ref(d), Int(w), Int(h), Int(fmt), Int(0)])
                if *d == self.id =>
            {
                let (w, h, fmt) = (*w as u32, *h as u32, *fmt as u32);
                if !(1..=2048).contains(&w) || !(1..=2048).contains(&h) {
                    return Err(BAD);
                }
                s.budget((w * h * 5) as usize)?;
                let id = m.service_identity()?;
                if member == Member::CreateColor && matches!(fmt, 2..=4) {
                    s.colors.insert(
                        id,
                        Color {
                            target: RenderTarget::color_only(w, h, fmt == 4),
                            owner: None,
                        },
                    );
                } else if member == Member::CreateDepth && format::depth_bytes(fmt).is_some() {
                    s.depths.insert(id, (fmt, Depth::new(w, h, fmt)));
                } else {
                    return Err(BAD);
                }
                id
            }
            (Member::GetSurfaceLevel, [Ref(owner), Int(level)]) => {
                let n = *level as u32;
                let (size, fmt) = self.uploads.target_level(*owner, n).ok_or(BAD)?;
                if let Some((&id, _)) = s.colors.iter().find(|(_, c)| c.owner == Some((*owner, n)))
                {
                    return Ok(Some(Ref(id)));
                }
                s.budget((size.0 * size.1 * 4) as usize)?;
                let id = m.service_identity()?;
                s.colors.insert(
                    id,
                    Color {
                        target: RenderTarget::color_only(size.0, size.1, fmt == 4),
                        owner: Some((*owner, n)),
                    },
                );
                id
            }
            (Member::GetTarget | Member::GetDepth, [Ref(d)])
            | (Member::GetBackBuffer, [Ref(d), Int(0), Int(0)])
                if *d == self.id =>
            {
                if let Some((c, z)) = s.active.filter(|_| member != Member::GetBackBuffer) {
                    return Ok(Some(if member == Member::GetTarget {
                        Ref(c)
                    } else {
                        z.map_or(Null, Ref)
                    }));
                }
                let slot = if member != Member::GetDepth {
                    &mut s.back
                } else if self.device.has_depth_surface() {
                    &mut s.auto
                } else {
                    return Ok(Some(Null));
                };
                if let Some(id) = *slot {
                    id
                } else {
                    let id = m.service_identity()?;
                    *slot = Some(id);
                    id
                }
            }
            (Member::SetTarget, [Ref(d), Ref(id), z]) if *d == self.id => {
                let z = match z {
                    Null => None,
                    Ref(k) => Some(*k),
                    _ => return Err(BAD),
                };
                s.flush(&mut self.device, &self.textures).map_err(fault)?;
                let previous = (s.active, s.binding);
                s.bind(*id, z, &self.textures, &self.bound).map_err(fault)?;
                let set = if s.active() {
                    s.set_test(self.stencil)
                } else {
                    self.device.apply_stencil(self.stencil, self.stencil_mask)
                };
                if let Err(e) = set {
                    (s.active, s.binding) = previous;
                    return Err(fault(e));
                }
                return Ok(None);
            }
            _ => return Err(BAD),
        };
        Ok(Some(Ref(id)))
    }
}
impl Surfaces {
    pub fn validate(
        &mut self,
        textures: &HashMap<usize, Texture>,
        bound: &[Option<usize>],
        uploads: &super::upload::Uploads,
        live: impl Fn(usize) -> bool,
    ) -> Result<(), Error> {
        self.budget(0).map_err(|_| Error::WorkLimit)?;
        let mut ids = std::collections::BTreeSet::new();
        for id in self
            .colors
            .keys()
            .chain(self.depths.keys())
            .copied()
            .chain(self.auto)
            .chain(self.back)
        {
            key(id)?;
            if !live(id) || !ids.insert(id) {
                return Err(Error::InvalidCall);
            }
        }
        for c in self.colors.values() {
            let t = &c.target;
            let size = (t.width, t.height);
            if format::bytes(2, size, 1)? as usize != t.color.len()
                || !t.depth.is_empty()
                || t.stencil.is_some()
            {
                return Err(Error::InvalidCall);
            }
            if let Some((id, n)) = c.owner {
                let (s, fmt) = uploads.target_level(id, n).ok_or(Error::InvalidCall)?;
                if s != size || t.rgb565 != (fmt == 4) || !textures.contains_key(&id) {
                    return Err(Error::InvalidCall);
                }
            }
        }
        for (fmt, z) in self.depths.values() {
            if format::depth_bytes(*fmt).is_none()
                || format::bytes(2, z.size, 1)? as usize != z.pixels.len() * 4
                || z.stencil.is_some() != (format::stencil_mask(*fmt) != 0)
                || z.stencil
                    .as_ref()
                    .is_some_and(|s| s.pixels.len() != z.pixels.len())
            {
                return Err(Error::InvalidCall);
            }
        }
        if let Some((id, z)) = self.active {
            self.bind(id, z, textures, bound)?
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::{Int, Null, Reference as Ref};
    #[test]
    fn managed_surfaces() {
        exercise(false)
    }
    #[test]
    #[ignore = "host GL"]
    fn managed_gpu_surfaces() {
        exercise(true)
    }
    fn exercise(gpu: bool) {
        let mut m = Machine::new(100000);
        let id = m.service_identity().unwrap();
        let control = m.service_identity().unwrap();
        let mut d =
            Display::new(&mut m, id, control, Device::new((8, 8), gpu, 1).unwrap()).unwrap();
        assert_eq!(d.device.gpu_active(), gpu);
        let back = d
            .surface_call(&mut m, Member::GetTarget, &[Ref(id)])
            .unwrap()
            .unwrap();
        let t = m.service_identity().unwrap();
        d.upload_call(
            &mut m,
            Member::RawTexture,
            &[
                Ref(t),
                Ref(id),
                Int(4),
                Int(4),
                Int(2),
                Int(1),
                Int(2),
                Int(0),
            ],
        )
        .unwrap();
        let target = d
            .surface_call(&mut m, Member::GetSurfaceLevel, &[Ref(t), Int(1)])
            .unwrap()
            .unwrap();
        let z = d
            .surface_call(
                &mut m,
                Member::CreateDepth,
                &[Ref(id), Int(2), Int(2), Int(26), Int(0)],
            )
            .unwrap()
            .unwrap();
        d.surface_call(&mut m, Member::SetTarget, &[Ref(id), target, z])
            .unwrap();
        assert!(d.set_texture(0, Some(t)).is_err());
        d.passes
            .run(&mut d.device, |dev| {
                dev.clear_attachments(Some(0xffff0000), Some(1.), Some(7))
            })
            .unwrap();
        d.surface_call(&mut m, Member::SetTarget, &[Ref(id), back, Null])
            .unwrap();
        let mut rgba = [0; 16];
        d.device.read_level(&d.textures[&t], 1, &mut rgba).unwrap();
        assert_eq!(rgba, [255, 0, 0, 255].repeat(4).as_slice());
        for n in [2, 4] {
            d.passes = super::super::passes::Passes::new((8, 8), n, false, 0).unwrap();
            d.passes
                .run(&mut d.device, |dev| dev.clear_target(0xff00ff00))
                .unwrap();
            assert!(d.passes.busy());
            d.present().unwrap();
            assert!(!d.passes.busy());
            assert_eq!(&d.device.frame().unwrap().2[..2], &0x07e0_u16.to_le_bytes());
            for i in 0..n {
                d.device.release_attachment(4 + i)
            }
        }
    }
}
