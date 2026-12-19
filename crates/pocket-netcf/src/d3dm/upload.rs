//! Whole-resource stream locks. Publish only after a complete, validated upload.
use super::{fault, Display, Fault, Machine, Member, Texture, Value};
use pocket_d3dm::VertexBuffer;
use pocket_kernel::framebuffer::rgb565_to_rgba8888;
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
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Lock {
    stream: usize,
    bytes: Vec<u8>,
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
        let span = crate::binary::range(
            offset,
            count,
            machine.bytes(array).ok_or(Fault::Reference)?.len(),
        )?;
        if span.len() > r.size - lock.bytes.len() {
            return Err(Fault::StreamIo);
        }
        machine.charge(span.len().div_ceil(4))?;
        lock.bytes
            .extend_from_slice(&machine.bytes(array).ok_or(Fault::Reference)?[span]);
        Ok(true)
    }
    fn lock(&mut self, machine: &mut Machine, id: usize) -> Result<Value, Fault> {
        let r = self
            .resources
            .get_mut(&id)
            .filter(|r| r.lock.is_none())
            .ok_or(Fault::InvalidD3dmCall)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(r.size).map_err(|_| Fault::Budget)?;
        let stream = machine.service_identity()?;
        self.owners.insert(stream, id);
        r.lock = Some(Lock { stream, bytes });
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
                [Ref(id), Ref(device), Int(w), Int(h), Int(1), Int(16), Int(4), Int(0)],
            ) if *device == self.id => {
                let (width, height) = (*w as u32, *h as u32);
                Texture::storage_bytes(width, height).map_err(fault)?;
                uploads.insert(
                    *id,
                    (width * height * 2) as usize,
                    Target::Texture { width, height },
                )?;
            }
            (Member::RawSize, [Ref(id)]) => {
                let r = uploads
                    .resources
                    .get(id)
                    .filter(|r| matches!(r.target, Target::Vertex { .. }))
                    .ok_or(INVALID)?;
                return Ok(Some(Int(r.size as i32)));
            }
            (Member::VertexStreamLock, [Ref(id), Int(0), Int(n), Int(0)]) => {
                let r = uploads.resources.get(id).ok_or(INVALID)?;
                if !matches!(r.target, Target::Vertex { .. }) || (*n != 0 && *n as usize != r.size)
                {
                    return Err(Fault::UnsupportedD3dmState);
                }
                return uploads.lock(machine, *id).map(Some);
            }
            (Member::TextureLock, [Ref(id), Int(0), Int(0), pitch]) => {
                let Some(Resource {
                    target: Target::Texture { width, .. },
                    lock: None,
                    ..
                }) = uploads.resources.get(id)
                else {
                    return Err(INVALID);
                };
                if self.bound.contains(&Some(*id)) {
                    return Err(INVALID);
                }
                machine.write_address(*pitch, Int((*width * 2) as i32))?;
                return uploads.lock(machine, *id).map(Some);
            }
            (Member::TextureUnlock, [Ref(id), Int(0)]) | (Member::Unlock, [Ref(id)]) => {
                let r = uploads.resources.get_mut(id).ok_or(INVALID)?;
                if !matches!(
                    (&r.target, member),
                    (Target::Vertex { .. }, Member::Unlock)
                        | (Target::Texture { .. }, Member::TextureUnlock)
                ) {
                    return Err(INVALID);
                }
                // A short write can be completed. A full stream is exhausted
                // even if validation fails, just as for mesh streams.
                let lock = r.lock.take_if(|l| l.bytes.len() == r.size).ok_or(INVALID)?;
                uploads.owners.remove(&lock.stream);
                machine.charge(r.size / 2)?;
                match &mut r.target {
                    Target::Vertex { format, data, .. } => {
                        self.device
                            .commit_vertices(
                                data,
                                VertexBuffer::from_packed(*format, lock.bytes).map_err(fault)?,
                            )
                            .map_err(fault)?;
                    }
                    Target::Texture { width, height } => {
                        Self::reserve_texture(&mut self.textures, Some(*id), *width, *height)?;
                        let mut rgba = Vec::new();
                        rgba.try_reserve_exact(r.size * 2)
                            .map_err(|_| Fault::Budget)?;
                        for p in lock.bytes.chunks_exact(2) {
                            rgba.extend_from_slice(
                                &rgb565_to_rgba8888(u16::from_le_bytes([p[0], p[1]])).to_le_bytes(),
                            );
                        }
                        let texture = self
                            .device
                            .upload_rgba(*width, *height, rgba)
                            .map_err(fault)?;
                        if let Some(old) = self.textures.insert(*id, texture) {
                            Self::retire_texture(&mut self.device, old);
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
                    dev.restore_vertices(
                        data,
                        if *format == 0x101 { 0x100 } else { *format },
                        r.size / stride,
                        *video,
                    )?;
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
