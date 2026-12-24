//! Whole-resource stream locks. Publish only after a complete, validated upload.
use super::{fault, Display, Fault, Machine, Member, Texture, Value};
use pocket_d3dm::format;
use pocket_d3dm::VertexBuffer;
use std::collections::BTreeMap;

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Uploads {
    resources: BTreeMap<usize, Resource>,
    owners: BTreeMap<usize, usize>,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Resource {
    size: usize,
    target: Target,
    lock: Option<Lock>,
}
#[derive(serde::Serialize, serde::Deserialize)]
enum Target {
    Vertex {
        video: bool,
        format: u32,
        data: Option<VertexBuffer>,
    },
    Texture {
        width: u32,
        height: u32,
    },
    Mips(Description),
}
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct Description {
    target: bool,
    size: (u32, u32),
    levels: u32,
    fmt: u32,
    pool: u32,
}
impl Target {
    fn description(&self) -> Option<Description> {
        match *self {
            Self::Texture { width, height } => Some(Description {
                target: false,
                size: (width, height),
                levels: 1,
                fmt: 4,
                pool: 0,
            }),
            Self::Mips(d) => Some(d),
            Self::Vertex { .. } => None,
        }
    }
}
impl Description {
    fn bytes(self) -> Result<usize, pocket_d3dm::Error> {
        if self.levels == 0 || !format::texture_usage(self.fmt, u32::from(self.target), self.pool) {
            return Err(pocket_d3dm::Error::InvalidCall);
        }
        Ok(format::bytes(self.fmt, self.size, self.levels)? as usize)
    }
    fn create(self, device: &mut pocket_d3dm::Device) -> Result<Texture, Fault> {
        let chain = (0..self.levels)
            .map(|n| {
                let l = format::level(2, self.size, n).map_err(fault)?;
                let mut pixels = Vec::new();
                pixels
                    .try_reserve_exact(l.len as usize)
                    .map_err(|_| Fault::Budget)?;
                pixels.resize(l.len as usize, 0);
                Ok(pixels)
            })
            .collect::<Result<_, Fault>>()?;
        device
            .upload_levels(self.size.0, self.size.1, chain)
            .map_err(fault)
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Lock {
    level: u32,
    len: usize,
    stream: usize,
    bytes: Vec<u8>,
}

// Keep only indexed source levels. A palette switch needs no guest re-upload.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Palette {
    entries: BTreeMap<i32, Vec<u32>>,
    current: i32,
    indices: BTreeMap<(usize, u32), Vec<u8>>,
}
impl Palette {
    pub fn sweep(&mut self, live: &[bool]) {
        self.indices.retain(|&(id, _), _| live[id]);
    }
    fn colors(&self) -> Option<&[u32]> {
        self.entries.get(&self.current).map(Vec::as_slice)
    }
    fn level(uploads: &Uploads, id: usize, n: u32) -> Option<(u32, format::Level)> {
        let d = uploads.resources.get(&id)?.target.description()?;
        if !format::indexed(d.fmt) || n >= d.levels {
            return None;
        }
        Some((d.fmt, format::level(d.fmt, d.size, n).ok()?))
    }
    pub fn validate(
        &self,
        uploads: &Uploads,
        textures: &std::collections::HashMap<usize, Texture>,
    ) -> Result<(), pocket_d3dm::Error> {
        if !(0..256).contains(&self.current)
            || self
                .entries
                .iter()
                .any(|(i, v)| !(0..256).contains(i) || v.len() != 256)
            || self.indices.iter().any(|(&(id, n), v)| {
                !textures.contains_key(&id)
                    || Self::level(uploads, id, n).is_none_or(|(_, l)| l.len as usize != v.len())
            })
        {
            return Err(pocket_d3dm::Error::InvalidCall);
        }
        Ok(())
    }
}
impl Uploads {
    pub(super) fn trace(&self, id: usize, device: usize, roots: &mut Vec<Value>) {
        if let Some(owner) = self.owners.get(&id) {
            roots.push(Value::Reference(*owner));
        }
        if let Some(r) = self.resources.get(&id) {
            roots.push(Value::Reference(device));
            if let Some(lock) = &r.lock {
                roots.push(Value::Reference(lock.stream));
            }
        }
    }
    pub(super) fn sweep(&mut self, live: &[bool]) {
        self.resources.retain(|&id, _| live[id]);
        self.owners.retain(|&id, _| live[id]);
    }
    fn insert(&mut self, id: usize, size: usize, target: Target) -> Result<(), Fault> {
        if self.resources.len() >= 256
            || size > 16 * 1024 * 1024 - self.resources.values().map(|r| r.size).sum::<usize>()
        {
            return Err(Fault::Budget);
        }
        if self.resources.contains_key(&id) {
            return Err(Fault::InvalidD3dmCall);
        }
        self.resources.insert(
            id,
            Resource {
                size,
                target,
                lock: None,
            },
        );
        Ok(())
    }
    pub(super) fn vertex(&self, id: usize) -> Option<&VertexBuffer> {
        match self.resources.get(&id)? {
            Resource {
                target: Target::Vertex { data, .. },
                lock: None,
                ..
            } => data.as_ref(),
            _ => None,
        }
    }
    pub(super) fn contains(&self, id: usize) -> bool {
        self.resources.contains_key(&id)
    }
    pub(super) fn locked(&self, id: usize) -> bool {
        self.resources.get(&id).is_some_and(|r| r.lock.is_some())
    }
    pub(super) fn write(
        &mut self,
        machine: &mut Machine,
        stream: usize,
        array: Value,
        offset: i32,
        count: i32,
    ) -> Result<bool, Fault> {
        let Some(owner) = self.owners.get(&stream) else {
            return Ok(false);
        };
        let r = self.resources.get_mut(owner).ok_or(Fault::StreamIo)?;
        let lock = r.lock.as_mut().ok_or(Fault::StreamIo)?;
        super::append_stream(machine, array, offset, count, &mut lock.bytes, lock.len)?;
        Ok(true)
    }
    fn lock(
        &mut self,
        machine: &mut Machine,
        id: usize,
        level: u32,
        len: usize,
    ) -> Result<Value, Fault> {
        let r = self
            .resources
            .get_mut(&id)
            .filter(|r| r.lock.is_none())
            .ok_or(Fault::InvalidD3dmCall)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| Fault::Budget)?;
        let stream = machine.service_identity()?;
        self.owners.insert(stream, id);
        r.lock = Some(Lock {
            stream,
            bytes,
            level,
            len,
        });
        Ok(Value::Reference(stream))
    }
}

impl Display {
    pub(super) fn upload_call(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        match member {
            Member::GetCurrentPalette
            | Member::GetPalette
            | Member::SetPalette
            | Member::SetCurrentPalette => self.palette_call(machine, member, args),
            Member::RawBuffer | Member::RawTexture => self.allocate_resource(member, args),
            Member::TextureLOD
            | Member::LevelCount
            | Member::PreLoad
            | Member::SetTextureLOD
            | Member::RawSize => self.resource_property(member, args),
            Member::VertexStreamLock | Member::TextureLock => {
                self.lock_resource(machine, member, args)
            }
            Member::TextureUnlock | Member::Unlock => self.unlock_resource(machine, member, args),
            _ => Err(Fault::UnsupportedD3dmState),
        }
    }
    fn palette_call(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        const INVALID: Fault = Fault::InvalidD3dmCall;
        let uploads = &mut self.uploads;
        match (member, args) {
            (Member::GetCurrentPalette, [Ref(device)]) if *device == self.id => {
                return Ok(Some(Int(self.palette.current)))
            }
            (Member::GetPalette, [Ref(device), Int(i @ 0..=255)]) if *device == self.id => {
                let entries = self.palette.entries.get(i).ok_or(INVALID)?;
                let array = machine.service_array(256, Int(0))?;
                for (out, &v) in machine
                    .array_mut(array)
                    .ok_or(INVALID)?
                    .iter_mut()
                    .zip(entries)
                {
                    *out = Int(v as i32)
                }
                return Ok(Some(array));
            }
            (Member::SetPalette, [Ref(device), Int(i @ 0..=255), _])
            | (Member::SetCurrentPalette, [Ref(device), Int(i @ 0..=255)])
                if *device == self.id =>
            {
                let p = &mut self.palette;
                let replacement = if let [_, _, array] = args {
                    let entries = machine
                        .array(*array)
                        .filter(|a| a.len() == 256)
                        .ok_or(INVALID)?;
                    Some(
                        entries
                            .iter()
                            .map(|v| match v {
                                Int(c) => Ok(*c as u32),
                                _ => Err(INVALID),
                            })
                            .collect::<Result<Vec<_>, _>>()?,
                    )
                } else {
                    None
                };
                if replacement.is_none() || *i == p.current {
                    let colors = replacement
                        .as_deref()
                        .or_else(|| p.entries.get(i).map(Vec::as_slice))
                        .ok_or(INVALID)?;
                    let mut pixels = Vec::new();
                    for (&(id, n), bytes) in &p.indices {
                        let (fmt, l) = Palette::level(uploads, id, n).ok_or(INVALID)?;
                        machine.charge((l.width * l.height) as usize)?;
                        let rgba =
                            format::decode(fmt, (l.width, l.height), bytes.clone(), Some(colors))
                                .map_err(fault)?;
                        pixels.push((self.textures.get(&id).ok_or(INVALID)?, n, rgba));
                    }
                    for (t, n, rgba) in pixels {
                        self.device.update_level(t, n, &rgba).map_err(fault)?
                    }
                    p.current = *i;
                }
                if let Some(colors) = replacement {
                    p.entries.insert(*i, colors);
                }
            }
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        Ok(None)
    }
    fn allocate_resource(
        &mut self,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        const INVALID: Fault = Fault::InvalidD3dmCall;
        let uploads = &mut self.uploads;
        match (member, args) {
            (
                Member::RawBuffer,
                [Ref(id), Ref(device), Int(n), Int(0), Int(format), Int(pool @ (0 | 1))],
            ) if *device == self.id => {
                if *format < 0 {
                    return Err(Fault::UnsupportedD3dmState);
                }
                let stride = VertexBuffer::packed_stride(*format as u32).map_err(fault)? as i32;
                if *n <= 0 || n % stride != 0 || (*n / stride) as usize > pocket_d3dm::MAX_VERTICES
                {
                    return Err(INVALID);
                }
                uploads.insert(
                    *id,
                    *n as usize,
                    Target::Vertex {
                        video: *pool == 0,
                        format: *format as u32,
                        data: if *pool == 0 {
                            Some(
                                self.device
                                    .reserve_vertices(*format as u32, (*n / stride) as usize)
                                    .map_err(fault)?,
                            )
                        } else {
                            None
                        },
                    },
                )?;
            }
            (
                Member::RawTexture,
                [Ref(id), Ref(device), Int(w), Int(h), Int(n), Int(usage), Int(fmt), Int(pool)],
            ) if *device == self.id
                && format::texture_usage(*fmt as u32, *usage as u32, *pool as u32) =>
            {
                let size = (*w as u32, *h as u32);
                let target = usage & 1 != 0;
                let desc = Description {
                    target,
                    size,
                    levels: format::levels(size, *n as u32).map_err(fault)?,
                    fmt: *fmt as u32,
                    pool: *pool as u32,
                };
                uploads.insert(*id, desc.bytes().map_err(fault)?, Target::Mips(desc))?;
                if target {
                    let allocation =
                        Self::reserve_texture(&mut self.textures, Some(*id), size.0, size.1)
                            .and_then(|_| desc.create(&mut self.device));
                    match allocation {
                        Ok(t) => {
                            self.textures.insert(*id, t);
                        }
                        Err(e) => {
                            uploads.resources.remove(id);
                            return Err(e);
                        }
                    }
                }
            }
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        Ok(None)
    }
    fn resource_property(
        &mut self,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        const INVALID: Fault = Fault::InvalidD3dmCall;
        let uploads = &mut self.uploads;
        match (member, args) {
            (Member::TextureLOD | Member::LevelCount | Member::PreLoad, [Ref(id)])
            | (Member::SetTextureLOD, [Ref(id), Int(_)]) => {
                let desc = uploads
                    .resources
                    .get(id)
                    .and_then(|r| r.target.description());
                if member == Member::LevelCount {
                    let n = if let Some(d) = desc {
                        d.levels
                    } else {
                        self.device
                            .texture_levels(self.textures.get(id).ok_or(INVALID)?)
                            .map_err(fault)?
                    };
                    return Ok(Some(Int(n as i32)));
                }
                if desc.is_some_and(|d| d.pool != 2) {
                    return Ok((member == Member::TextureLOD).then_some(Int(0)));
                }
                if uploads.locked(*id) {
                    return Err(INVALID);
                }
                if !self.textures.contains_key(id) {
                    let d = desc.ok_or(INVALID)?;
                    // Unmaterialized resources have the default LOD. A query must
                    // not allocate a mip chain or consume the texture budget.
                    if member == Member::TextureLOD {
                        return Ok(Some(Int(0)));
                    }
                    Self::reserve_texture(&mut self.textures, Some(*id), d.size.0, d.size.1)?;
                    self.textures.insert(*id, d.create(&mut self.device)?);
                }
                let texture = self.textures.get(id).ok_or(INVALID)?;
                if member == Member::PreLoad {
                    self.device.preload_texture(texture).map_err(fault)?;
                } else if let [_, Int(n)] = args {
                    self.device
                        .set_texture_lod(texture, *n as u32)
                        .map_err(fault)?;
                } else if member == Member::TextureLOD {
                    return Ok(Some(Int(
                        self.device.texture_lod(texture).map_err(fault)? as i32
                    )));
                }
            }
            (Member::RawSize, [Ref(id)]) => {
                let r = uploads
                    .resources
                    .get(id)
                    .filter(|r| matches!(r.target, Target::Vertex { .. }))
                    .ok_or(INVALID)?;
                return Ok(Some(Int(r.size as i32)));
            }
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        Ok(None)
    }
    fn lock_resource(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        const INVALID: Fault = Fault::InvalidD3dmCall;
        let uploads = &mut self.uploads;
        match (member, args) {
            (Member::VertexStreamLock, [Ref(id), Int(0), Int(n), Int(0)]) => {
                let r = uploads.resources.get(id).ok_or(INVALID)?;
                if !matches!(r.target, Target::Vertex { .. }) || (*n != 0 && *n as usize != r.size)
                {
                    return Err(Fault::UnsupportedD3dmState);
                }
                return uploads.lock(machine, *id, 0, r.size).map(Some);
            }
            (Member::TextureLock, [Ref(id), Int(n), Int(0), pitch]) => {
                let d = uploads
                    .resources
                    .get(id)
                    .and_then(|r| r.target.description())
                    .ok_or(INVALID)?;
                let level = *n as u32;
                if self.bound.contains(&Some(*id))
                    || uploads.locked(*id)
                    || d.target
                    || level >= d.levels
                {
                    return Err(INVALID);
                }
                let info = format::level(d.fmt, d.size, level).map_err(fault)?;
                machine.write_address(*pitch, Int(info.pitch as i32))?;
                return uploads
                    .lock(machine, *id, level, info.len as usize)
                    .map(Some);
            }
            _ => return Err(Fault::UnsupportedD3dmState),
        }
    }
    fn unlock_resource(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        const INVALID: Fault = Fault::InvalidD3dmCall;
        let uploads = &mut self.uploads;
        match (member, args) {
            (Member::TextureUnlock, [Ref(id), Int(_)]) | (Member::Unlock, [Ref(id)]) => {
                let r = uploads.resources.get_mut(id).ok_or(INVALID)?;
                let desc = r.target.description();
                if desc.is_some() != (member == Member::TextureUnlock) {
                    return Err(INVALID);
                }
                let level = match args {
                    [_, Int(n)] => *n as u32,
                    _ => 0,
                };
                // A short write can be completed. A full stream is exhausted
                // even if validation fails, just as for mesh streams.
                let lock = r
                    .lock
                    .take_if(|l| l.level == level && l.bytes.len() == l.len)
                    .ok_or(INVALID)?;
                uploads.owners.remove(&lock.stream);
                machine.charge(lock.len / 2)?;
                match &mut r.target {
                    Target::Vertex { format, data, .. } => {
                        self.device
                            .commit_vertices(
                                data,
                                VertexBuffer::from_packed(*format, lock.bytes).map_err(fault)?,
                            )
                            .map_err(fault)?;
                    }
                    _ => {
                        let d = desc.ok_or(INVALID)?;
                        let info = format::level(d.fmt, d.size, level).map_err(fault)?;
                        machine.charge((info.width * info.height) as usize)?;
                        let indexed = format::indexed(d.fmt).then(|| lock.bytes.clone());
                        let pixels = format::decode(
                            d.fmt,
                            (info.width, info.height),
                            lock.bytes,
                            self.palette.colors(),
                        )
                        .map_err(fault)?;
                        if let Some(texture) = self.textures.get(id) {
                            self.device
                                .update_level(texture, level, &pixels)
                                .map_err(fault)?;
                        } else {
                            Self::reserve_texture(
                                &mut self.textures,
                                Some(*id),
                                d.size.0,
                                d.size.1,
                            )?;
                            let texture = if d.levels == 1 {
                                self.device
                                    .upload_levels(d.size.0, d.size.1, vec![pixels])
                                    .map_err(fault)?
                            } else {
                                let t = d.create(&mut self.device)?;
                                if let Err(e) = self.device.update_level(&t, level, &pixels) {
                                    Self::retire_texture(&mut self.device, t);
                                    return Err(fault(e));
                                }
                                t
                            };
                            self.textures.insert(*id, texture);
                        }
                        if let Some(bytes) = indexed {
                            self.palette.indices.insert((*id, level), bytes);
                        }
                    }
                }
            }
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        Ok(None)
    }
}

impl Uploads {
    pub(super) fn target_level(&self, id: usize, n: u32) -> Option<((u32, u32), u32)> {
        let d = self.resources.get(&id)?.target.description()?;
        if !d.target || n >= d.levels {
            return None;
        }
        let l = format::level(d.fmt, d.size, n).ok()?;
        Some(((l.width, l.height), d.fmt))
    }
    pub(super) fn layout(&self, id: usize) -> Option<((u32, u32), u32)> {
        let d = self.resources.get(&id)?.target.description()?;
        matches!(self.resources[&id].target, Target::Mips(_)).then_some((d.size, d.levels))
    }
    pub(super) fn has_video(&self) -> bool {
        self.resources.values().any(|r| match r.target {
            Target::Vertex { video, .. } => video,
            _ => r.target.description().is_some_and(|d| d.pool == 0),
        })
    }
    pub(super) fn busy(&self) -> bool {
        self.resources.values().any(|r| r.lock.is_some())
    }
    pub(super) fn restore(
        &mut self,
        dev: &mut pocket_d3dm::Device,
        live: impl Fn(usize) -> bool,
    ) -> Result<(), pocket_d3dm::Error> {
        use pocket_d3dm::Error;
        if self.resources.len() > 256 || self.busy() || !self.owners.is_empty() {
            return Err(Error::InvalidCall);
        }
        let mut budget = 16usize << 20;
        for (&id, r) in &mut self.resources {
            if !live(id) || r.size == 0 {
                return Err(Error::InvalidCall);
            }
            budget = budget.checked_sub(r.size).ok_or(Error::WorkLimit)?;
            match &mut r.target {
                Target::Vertex {
                    format,
                    data,
                    video,
                } => {
                    if *format & pocket_d3dm::HOMOGENEOUS != 0 {
                        return Err(Error::InvalidCall);
                    }
                    let stride = VertexBuffer::packed_stride(*format)? as usize;
                    if !r.size.is_multiple_of(stride) || r.size / stride > pocket_d3dm::MAX_VERTICES
                    {
                        return Err(Error::InvalidCall);
                    }
                    dev.restore_vertices(data, *format, r.size / stride, *video)?;
                }
                Target::Mips(d) => {
                    if d.bytes()? != r.size {
                        return Err(Error::InvalidCall);
                    }
                }
                Target::Texture { width, height } => {
                    Texture::storage_bytes(*width, *height)?;
                    if r.size != (*width * *height * 2) as usize {
                        return Err(Error::InvalidCall);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::{Int, Reference as Ref};
    #[test]
    fn rgb565_lock_checks_pitch_capacity_and_publication() {
        let (mut m, mut d, device) = setup();
        let control = d.control;
        let id = m.service_identity().unwrap();
        d.upload_call(
            &mut m,
            Member::RawTexture,
            &[
                Ref(id),
                Ref(device),
                Int(2),
                Int(1),
                Int(1),
                Int(16),
                Int(4),
                Int(0),
            ],
        )
        .unwrap();
        d.upload_call(&mut m, Member::PreLoad, &[Ref(id)]).unwrap();
        assert!(!d.textures.contains_key(&id));
        let pitch = Value::FieldAddress(control, 1);
        let lock = [Ref(id), Int(0), Int(0), pitch];
        let Some(Ref(stream)) = d.upload_call(&mut m, Member::TextureLock, &lock).unwrap() else {
            panic!()
        };
        assert_eq!(m.read_address(pitch), Some(Int(4)));
        assert!(d.upload_call(&mut m, Member::TextureLock, &lock).is_err());
        let bytes = m.byte_array(&[0, 248, 224, 7, 0]).unwrap();
        assert_eq!(
            d.uploads.write(&mut m, stream, bytes, 0, 5),
            Err(Fault::StreamIo)
        );
        assert!(d.uploads.write(&mut m, stream, bytes, 0, 2).unwrap());
        let unlock = [Ref(id), Int(0)];
        assert!(d
            .upload_call(&mut m, Member::TextureUnlock, &unlock)
            .is_err());
        assert!(!d.textures.contains_key(&id));
        assert!(d.uploads.write(&mut m, stream, bytes, 2, 2).unwrap());
        d.upload_call(&mut m, Member::TextureUnlock, &unlock)
            .unwrap();
        assert!(d.textures.contains_key(&id));
        d.set_texture(0, Some(id)).unwrap();
        d.set_texture(3, Some(id)).unwrap();
        d.set_texture(0, None).unwrap();
        assert_eq!(
            d.upload_call(&mut m, Member::TextureLock, &lock),
            Err(Fault::InvalidD3dmCall)
        );
        d.set_texture(3, None).unwrap();
        assert!(!d.uploads.write(&mut m, stream, bytes, 0, 1).unwrap());
        assert!(d
            .upload_call(&mut m, Member::TextureUnlock, &unlock)
            .is_err());
    }
    #[test]
    fn block_mip_stream_keeps_lod_and_rejects_mismatched_unlock() {
        let (mut m, mut d, device) = setup();
        let id = m.service_identity().unwrap();
        d.upload_call(
            &mut m,
            Member::RawTexture,
            &[
                Ref(id),
                Ref(device),
                Int(8),
                Int(4),
                Int(0),
                Int(16),
                Int(16),
                Int(2),
            ],
        )
        .unwrap();
        assert_eq!(
            d.upload_call(&mut m, Member::TextureLOD, &[Ref(id)])
                .unwrap(),
            Some(Int(0))
        );
        assert!(!d.textures.contains_key(&id));
        assert_eq!(
            d.upload_call(&mut m, Member::LevelCount, &[Ref(id)])
                .unwrap(),
            Some(Int(4))
        );
        d.upload_call(&mut m, Member::SetTextureLOD, &[Ref(id), Int(10)])
            .unwrap();
        let pitch = Value::FieldAddress(d.control, 1);
        let Some(Ref(stream)) = d
            .upload_call(
                &mut m,
                Member::TextureLock,
                &[Ref(id), Int(3), Int(0), pitch],
            )
            .unwrap()
        else {
            panic!()
        };
        let array = m.byte_array(&[0, 248, 0, 0, 0, 0, 0, 0]).unwrap();
        d.uploads.write(&mut m, stream, array, 0, 8).unwrap();
        assert!(d
            .upload_call(&mut m, Member::TextureUnlock, &[Ref(id), Int(2)])
            .is_err());
        d.upload_call(&mut m, Member::TextureUnlock, &[Ref(id), Int(3)])
            .unwrap();
        assert_eq!(
            d.upload_call(&mut m, Member::TextureLOD, &[Ref(id)])
                .unwrap(),
            Some(Int(3))
        );
        let mut out = [0; 4];
        d.device.read_level(&d.textures[&id], 3, &mut out).unwrap();
        assert_eq!(out, [255, 0, 0, 255]);
    }
    #[test]
    fn palette_switch_recolors_uploaded_indices_without_changing_alpha() {
        let (mut m, mut d, device) = setup();
        let id = m.service_identity().unwrap();
        let pitch = Value::FieldAddress(d.control, 1);
        d.upload_call(
            &mut m,
            Member::RawTexture,
            &[
                Ref(id),
                Ref(device),
                Int(1),
                Int(1),
                Int(1),
                Int(16),
                Int(11),
                Int(2),
            ],
        )
        .unwrap();
        let Some(Ref(stream)) = d
            .upload_call(
                &mut m,
                Member::TextureLock,
                &[Ref(id), Int(0), Int(0), pitch],
            )
            .unwrap()
        else {
            panic!()
        };
        let bytes = m.byte_array(&[1, 91]).unwrap();
        d.uploads.write(&mut m, stream, bytes, 0, 2).unwrap();
        d.upload_call(&mut m, Member::TextureUnlock, &[Ref(id), Int(0)])
            .unwrap();
        let entries = m.service_array(256, Int(0)).unwrap();
        m.array_mut(entries).unwrap()[1] = Int(0x332211);
        d.upload_call(&mut m, Member::SetPalette, &[Ref(device), Int(1), entries])
            .unwrap();
        d.upload_call(&mut m, Member::SetCurrentPalette, &[Ref(device), Int(1)])
            .unwrap();
        let mut pixel = [0; 4];
        d.device
            .read_level(&d.textures[&id], 0, &mut pixel)
            .unwrap();
        assert_eq!(pixel, [17, 34, 51, 91]);
    }
    fn setup() -> (Machine, Display, usize) {
        let mut m = Machine::new(100000);
        let device = m.service_identity().unwrap();
        let control = m.service_identity().unwrap();
        let d = Display::new(
            &mut m,
            device,
            control,
            pocket_d3dm::Device::new((8, 8), false, 1).unwrap(),
        )
        .unwrap();
        (m, d, device)
    }
    #[test]
    fn invalid_full_upload_retires_stream_and_preserves_vertices() {
        let (mut m, mut d, device) = setup();
        let id = m.service_identity().unwrap();
        d.upload_call(
            &mut m,
            Member::RawBuffer,
            &[Ref(id), Ref(device), Int(20), Int(0), Int(257), Int(1)],
        )
        .unwrap();
        let args = [Ref(id), Int(0), Int(20), Int(0)];
        for (u, published) in [(f32::NAN, false), (0., true), (f32::NAN, true), (1., true)] {
            let Some(Ref(stream)) = d
                .upload_call(&mut m, Member::VertexStreamLock, &args)
                .unwrap()
            else {
                panic!()
            };
            let mut bytes = [0u8; 20];
            bytes[12..16].copy_from_slice(&u.to_le_bytes());
            let array = m.byte_array(&bytes).unwrap();
            d.uploads.write(&mut m, stream, array, 0, 20).unwrap();
            let result = d.upload_call(&mut m, Member::Unlock, &[Ref(id)]);
            if u.is_nan() {
                assert_eq!(result, Err(Fault::InvalidD3dmCall));
            } else {
                result.unwrap();
            }
            assert_eq!(d.uploads.vertex(id).is_some(), published);
            assert!(!d.uploads.write(&mut m, stream, array, 0, 1).unwrap());
        }
    }
    #[test]
    fn replacing_a_texture_at_the_identity_limit_succeeds() {
        let (mut m, mut d, device) = setup();
        let bytes = m.byte_array(&[1, 2]).unwrap();
        let pitch = Value::FieldAddress(d.control, 1);
        let publish = |m: &mut Machine, d: &mut Display, id| {
            let Some(Ref(stream)) = d
                .upload_call(m, Member::TextureLock, &[Ref(id), Int(0), Int(0), pitch])
                .unwrap()
            else {
                panic!()
            };
            assert!(d.uploads.write(m, stream, bytes, 0, 2).unwrap());
            d.upload_call(m, Member::TextureUnlock, &[Ref(id), Int(0)])
                .unwrap();
        };
        let first = m.service_identity().unwrap();
        for index in 0..super::super::MAX_TEXTURES {
            let id = if index == 0 {
                first
            } else {
                m.service_identity().unwrap()
            };
            d.upload_call(
                &mut m,
                Member::RawTexture,
                &[
                    Ref(id),
                    Ref(device),
                    Int(1),
                    Int(1),
                    Int(1),
                    Int(16),
                    Int(4),
                    Int(0),
                ],
            )
            .unwrap();
            publish(&mut m, &mut d, id);
        }
        assert_eq!(
            Display::reserve_texture(&mut d.textures, None, 1, 1),
            Err(Fault::Budget)
        );
        m.bytes_mut(bytes).unwrap().copy_from_slice(&[3, 4]);
        publish(&mut m, &mut d, first);
        assert_eq!(d.textures.len(), super::super::MAX_TEXTURES);
        assert!(!d.uploads.locked(first));
    }
}
