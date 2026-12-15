//! Whole-resource stream locks. Publish only after a complete, validated upload.
use super::{fault, Display, Fault, Machine, Member, Texture, Value, VertexBuffer};
use pocket_kernel::framebuffer::rgb565_to_rgba8888;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Uploads {
    resources: BTreeMap<usize, Resource>,
    owners: BTreeMap<usize, usize>,
}
struct Resource {
    size: usize,
    target: Target,
    lock: Option<Lock>,
}
enum Target {
    Vertex {
        format: u32,
        data: Option<VertexBuffer>,
    },
    Texture {
        width: u32,
        height: u32,
    },
}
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
                [Ref(id), Ref(device), Int(n), Int(0), Int(format @ (0 | 257)), Int(1)],
            ) if *device == self.id => {
                let stride = pocket_d3dm::format_size(*format as u32).map_err(fault)? as i32;
                if *n <= 0 || n % stride != 0 || (*n / stride) as usize > pocket_d3dm::MAX_VERTICES
                {
                    return Err(INVALID);
                }
                uploads.insert(
                    *id,
                    *n as usize,
                    Target::Vertex {
                        format: *format as u32,
                        data: None,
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
                if self.bound == Some(*id) {
                    return Err(INVALID);
                }
                machine.write_address(*pitch, Int((*width * 2) as i32))?;
                return uploads.lock(machine, *id).map(Some);
            }
            (Member::TextureUnlock, [Ref(id), Int(0)]) | (Member::Unlock, [Ref(id)]) => {
                let r = uploads.resources.get_mut(id).ok_or(INVALID)?;
                let lock = r
                    .lock
                    .as_ref()
                    .filter(|l| l.bytes.len() == r.size)
                    .ok_or(Fault::InvalidD3dmCall)?;
                machine.charge(r.size / 2)?;
                match &mut r.target {
                    Target::Vertex { format, data } if member == Member::Unlock => {
                        *data =
                            Some(VertexBuffer::from_packed(*format, &lock.bytes).map_err(fault)?);
                    }
                    Target::Texture { width, height } if member == Member::TextureUnlock => {
                        let cost = Texture::storage_bytes(*width, *height).map_err(fault)?;
                        if self.textures.len() >= 256
                            || self.textures.values().map(Texture::bytes).sum::<usize>() + cost
                                > 64 * 1024 * 1024
                        {
                            return Err(Fault::Budget);
                        }
                        self.textures.try_reserve(1).map_err(|_| Fault::Budget)?;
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
                            .upload_rgba(*width, *height, &rgba)
                            .map_err(fault)?;
                        if let Some(old) = self.textures.insert(*id, texture) {
                            self.device.release_texture(old);
                        }
                    }
                    _ => return Err(INVALID),
                }
                uploads.owners.remove(&lock.stream);
                r.lock = None;
            }
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::{Int, Reference as Ref};
    #[test]
    fn rgb565_lock_checks_pitch_capacity_and_publication() {
        let mut m = Machine::new(1024);
        let device = m.service_identity().unwrap();
        let control = m.service_identity().unwrap();
        let mut d = Display::new(
            &mut m,
            device,
            control,
            pocket_d3dm::Device::new((8, 8), false, 1).unwrap(),
        )
        .unwrap();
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
        assert!(!d.uploads.write(&mut m, stream, bytes, 0, 1).unwrap());
        assert!(d
            .upload_call(&mut m, Member::TextureUnlock, &unlock)
            .is_err());
    }
}
