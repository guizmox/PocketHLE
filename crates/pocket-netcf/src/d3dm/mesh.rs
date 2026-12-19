//! Managed mesh identities. A lock exposes a bounded stream until its matching unlock.
mod arrays;
use super::{fault, Device, Error, Fault, Graphics, Machine, Value};
use crate::metadata::d3dm::MeshMember;
use pocket_d3dm::{AttributeRange, Mesh};
use std::collections::BTreeMap;

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Meshes {
    entries: BTreeMap<usize, Entry>,
    // Child buffers and live streams keep their parent alive.
    owners: BTreeMap<usize, usize>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Entry {
    mesh: Mesh,
    vertex: usize,
    index: usize,
    lock: Option<Lock>,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Lock {
    Stream(Stream),
    Array { array: Value, target: Target },
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Stream {
    stream: usize,
    target: Target,
    bytes: Vec<u8>,
    capacity: usize,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum Target {
    Vertices,
    Indices,
    Attributes,
}

impl Graphics {
    pub(crate) fn write_stream(
        &mut self,
        machine: &mut Machine,
        stream: usize,
        array: Value,
        offset: i32,
        count: i32,
    ) -> Result<(), Fault> {
        let display = self.display.as_mut().ok_or(Fault::StreamIo)?;
        if display
            .uploads
            .write(machine, stream, array, offset, count)?
        {
            return Ok(());
        }
        let meshes = &mut display.meshes;
        let entry = meshes.child(stream).map_err(|_| Fault::StreamIo)?;
        let Some(Lock::Stream(lock)) = &mut entry.lock else {
            return Err(Fault::StreamIo);
        };
        if lock.stream != stream {
            return Err(Fault::StreamIo);
        }
        if lock.target == Target::Attributes {
            return Err(Fault::UnsupportedD3dmState);
        }
        let len = machine.bytes(array).ok_or(Fault::Reference)?.len();
        let span = crate::binary::range(offset, count, len)?;
        if span.len() > lock.capacity - lock.bytes.len() {
            return Err(Fault::StreamIo);
        }
        // The stream copies packed data in bulk, without guest element dispatch.
        machine.charge(span.len().div_ceil(4))?;
        lock.bytes
            .extend_from_slice(&machine.bytes(array).ok_or(Fault::Reference)?[span]);
        Ok(())
    }
}

impl Meshes {
    pub(super) fn trace(&self, id: usize, device: usize, roots: &mut Vec<Value>) {
        if let Some(owner) = self.owners.get(&id) {
            roots.push(Value::Reference(*owner));
        }
        if let Some(entry) = self.entries.get(&id) {
            roots.extend([device, entry.vertex, entry.index].map(Value::Reference));
            if let Some(lock) = &entry.lock {
                roots.push(match lock {
                    Lock::Stream(s) => Value::Reference(s.stream),
                    Lock::Array { array, .. } => *array,
                });
            }
        }
    }

    pub(super) fn sweep(&mut self, live: &[bool]) {
        self.entries.retain(|&id, _| live[id]);
        self.owners.retain(|&id, _| live[id]);
    }

    fn child(&mut self, id: usize) -> Result<&mut Entry, Fault> {
        self.owners
            .get(&id)
            .and_then(|owner| self.entries.get_mut(owner))
            .ok_or(Fault::InvalidD3dmCall)
    }

    fn lock(
        &mut self,
        machine: &mut Machine,
        id: usize,
        target: Target,
        size: usize,
    ) -> Result<Value, Fault> {
        let owner = if target == Target::Attributes {
            id
        } else {
            *self.owners.get(&id).ok_or(Fault::InvalidD3dmCall)?
        };
        let entry = self.entries.get_mut(&owner).ok_or(Fault::InvalidD3dmCall)?;
        if entry.lock.is_some() {
            return Err(Fault::InvalidD3dmCall);
        }
        let capacity = match target {
            Target::Vertices if entry.vertex == id => entry.mesh.vertex_bytes(),
            Target::Indices if entry.index == id => entry.mesh.index_bytes(),
            Target::Attributes => 0,
            _ => return Err(Fault::InvalidD3dmCall),
        };
        if size != 0 && size != capacity {
            return Err(Fault::InvalidD3dmCall);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(capacity)
            .map_err(|_| Fault::Budget)?;
        let stream = machine.service_identity()?;
        entry.lock = Some(Lock::Stream(Stream {
            stream,
            target,
            bytes,
            capacity,
        }));
        self.owners.insert(stream, owner);
        Ok(Value::Reference(stream))
    }

    pub(super) fn unlock_vertices(&mut self, machine: &Machine, id: usize) -> Result<(), Fault> {
        self.unlock(machine, id, Target::Vertices, None)
    }

    fn unlock(
        &mut self,
        machine: &Machine,
        id: usize,
        target: Target,
        attributes: Option<&[Value]>,
    ) -> Result<(), Fault> {
        let entry = match target {
            Target::Attributes => self.entries.get_mut(&id).ok_or(Fault::InvalidD3dmCall)?,
            _ => self.child(id)?,
        };
        // A short write can still be completed. A full stream has no space for
        // corrections, so retire it even when the replacement data is invalid.
        let expected = match target {
            Target::Vertices => entry.vertex,
            Target::Indices => entry.index,
            Target::Attributes => id,
        };
        if expected != id {
            return Err(Fault::InvalidD3dmCall);
        }
        let lock = entry
            .lock
            .take_if(|l| match l {
                Lock::Stream(s) => s.target == target && s.bytes.len() == s.capacity,
                Lock::Array { target: t, .. } => *t == target,
            })
            .ok_or(Fault::InvalidD3dmCall)?;
        let lock = match lock {
            Lock::Array { array, target } => return entry.commit_array(machine, array, target),
            Lock::Stream(s) => s,
        };
        let result = match target {
            Target::Vertices => entry.mesh.set_vertices(lock.bytes),
            Target::Indices => entry.mesh.set_indices(&lock.bytes),
            Target::Attributes => attributes.ok_or(Error::InvalidCall).and_then(|values| {
                entry
                    .mesh
                    .set_attributes(values.iter().map(|value| match value {
                        Value::Int(id) => Ok(*id as u32),
                        _ => Err(Error::InvalidCall),
                    }))
            }),
        };
        self.owners.remove(&lock.stream);
        result.map_err(fault)
    }

    fn insert(&mut self, machine: &mut Machine, id: usize, mesh: Mesh) -> Result<(), Fault> {
        if self.entries.contains_key(&id) || self.owners.contains_key(&id) {
            return Err(Fault::InvalidD3dmCall);
        }
        let used: usize = self.entries.values().map(|e| e.mesh.storage_limit()).sum();
        if self.entries.len() >= 256 || used + mesh.storage_limit() > 64 * 1024 * 1024 {
            return Err(Fault::Budget);
        }
        let vertex = machine.service_identity()?;
        let index = machine.service_identity()?;
        self.owners.insert(vertex, id);
        self.owners.insert(index, id);
        self.entries.insert(
            id,
            Entry {
                mesh,
                vertex,
                index,
                lock: None,
            },
        );
        Ok(())
    }

    fn publish(&mut self, machine: &mut Machine, mesh: Mesh) -> Result<Option<Value>, Fault> {
        let id = machine.service_identity()?;
        self.insert(machine, id, mesh)?;
        Ok(Some(Value::Reference(id)))
    }

    fn unlocked(&self, id: usize) -> Result<&Mesh, Fault> {
        self.entries
            .get(&id)
            .filter(|e| e.lock.is_none())
            .map(|e| &e.mesh)
            .ok_or(Fault::InvalidD3dmCall)
    }

    pub(super) fn call(
        &mut self,
        machine: &mut Machine,
        device_id: usize,
        device: &mut Device,
        passes: &mut super::passes::Passes,
        method: MeshMember,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use MeshMember::*;
        use Value::{Int, Reference as Ref};
        let [Ref(id), args @ ..] = args else {
            return Err(Fault::InvalidD3dmCall);
        };
        match (method, args) {
            (Sphere, [Value::Float(r), Int(slices), Int(stacks)]) if *id == device_id => {
                return self.publish(
                    machine,
                    Mesh::sphere(f32::from_bits(*r), *slices as usize, *stacks as usize)
                        .map_err(fault)?,
                );
            }
            (
                Cylinder,
                [Value::Float(a), Value::Float(b), Value::Float(length), Int(slices), Int(stacks)],
            ) if *id == device_id => {
                return self.publish(
                    machine,
                    Mesh::cylinder(
                        f32::from_bits(*a),
                        f32::from_bits(*b),
                        f32::from_bits(*length),
                        *slices as usize,
                        *stacks as usize,
                    )
                    .map_err(fault)?,
                );
            }
            (Adjacency, [Value::Float(epsilon), dst]) => {
                let mesh = self.unlocked(*id)?;
                let out = machine
                    .array_mut(*dst)
                    .filter(|a| a.len() == mesh.face_count() * 3)
                    .ok_or(Fault::InvalidD3dmCall)?;
                let neighbors = mesh.adjacency(f32::from_bits(*epsilon)).map_err(fault)?;
                for (item, neighbor) in out.iter_mut().zip(neighbors) {
                    *item = Int(neighbor as i32);
                }
            }
            (Optimize, [Int(flags), src]) => {
                let mesh = self.unlocked(*id)?;
                let values = machine
                    .array(*src)
                    .filter(|a| a.len() == mesh.face_count() * 3)
                    .ok_or(Fault::InvalidD3dmCall)?;
                let mut adjacent = Vec::new();
                adjacent
                    .try_reserve_exact(values.len())
                    .map_err(|_| Fault::Budget)?;
                for v in values {
                    let Int(index) = v else {
                        return Err(Fault::InvalidD3dmCall);
                    };
                    adjacent.push(*index as u32);
                }
                let optimized = mesh.optimized(*flags as u32, &adjacent).map_err(fault)?;
                return self.publish(machine, optimized);
            }
            (New, [Int(faces), Int(vertices), Int(flags), Int(format), Ref(d)])
                if *d == device_id =>
            {
                let mesh = Mesh::new(
                    *faces as usize,
                    *vertices as usize,
                    *flags as u32,
                    *format as u32,
                )
                .map_err(fault)?;
                self.insert(machine, *id, mesh)?;
            }
            (VertexCount, []) => return Ok(Some(Int(self.unlocked(*id)?.vertex_count() as i32))),
            (VertexFormat, []) => return Ok(Some(Int(self.unlocked(*id)?.format() as i32))),
            (Dispose, []) => {
                if let Some(entry) = self.entries.remove(id) {
                    self.owners.remove(&entry.vertex);
                    self.owners.remove(&entry.index);
                    if let Some(Lock::Stream(lock)) = entry.lock {
                        self.owners.remove(&lock.stream);
                    }
                }
            }
            (VertexBuffer | IndexBuffer, []) => {
                let entry = self.entries.get(id).ok_or(Fault::InvalidD3dmCall)?;
                return Ok(Some(Ref(if method == VertexBuffer {
                    entry.vertex
                } else {
                    entry.index
                })));
            }
            (LockVertices | LockIndices, [Int(0), Int(size), Int(0)]) => {
                let target = if method == LockVertices {
                    Target::Vertices
                } else {
                    Target::Indices
                };
                return self.lock(machine, *id, target, *size as usize).map(Some);
            }
            (UnlockIndices, []) => self.unlock(machine, *id, Target::Indices, None)?,
            (LockAttributes, [Int(0)]) => {
                return self.lock(machine, *id, Target::Attributes, 0).map(Some)
            }
            (UnlockAttributes, [array]) => {
                self.unlock(machine, *id, Target::Attributes, machine.array(*array))?
            }
            (SetTable, [table]) => {
                let entry = self
                    .entries
                    .get_mut(id)
                    .filter(|e| e.lock.is_none())
                    .ok_or(Fault::InvalidD3dmCall)?;
                let values = machine.array(*table).ok_or(Fault::InvalidD3dmCall)?;
                entry
                    .mesh
                    .set_ranges(values.iter().map(attribute_range))
                    .map_err(fault)?;
            }
            (DrawSubset, [Int(subset)]) => {
                let entry = self
                    .entries
                    .get(id)
                    .filter(|e| e.lock.is_none())
                    .ok_or(Fault::InvalidD3dmCall)?;
                passes
                    .run(device, |dev| dev.draw_subset(&entry.mesh, *subset as u32))
                    .map_err(fault)?;
            }
            _ => return Err(Fault::InvalidD3dmCall),
        }
        Ok(None)
    }
}

fn attribute_range(value: &Value) -> Result<AttributeRange, Error> {
    let Value::AttributeRange(fields) = value else {
        return Err(Error::InvalidCall);
    };
    let [id, first_face, faces, first_vertex, vertices] = fields.map(|v| v as u32);
    Ok(AttributeRange {
        id,
        first_face,
        faces,
        first_vertex,
        vertices,
    })
}

impl Meshes {
    pub(super) fn busy(&self) -> bool {
        self.entries.values().any(|e| e.lock.is_some())
    }
    pub(super) fn restore(&mut self, live: impl Fn(usize) -> bool) -> Result<(), Error> {
        if self.entries.len() > 256 || self.busy() || self.owners.len() != self.entries.len() * 2 {
            return Err(Error::InvalidCall);
        }
        let mut budget = 64usize << 20;
        for (&id, e) in &mut self.entries {
            if !live(id)
                || e.vertex == e.index
                || [e.vertex, e.index]
                    .iter()
                    .any(|x| !live(*x) || self.owners.get(x) != Some(&id))
            {
                return Err(Error::InvalidCall);
            }
            e.mesh.validate_snapshot()?;
            budget = budget
                .checked_sub(e.mesh.storage_limit())
                .ok_or(Error::WorkLimit)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d3dm::Display;
    use Value::Reference;

    #[test]
    fn stream_owns_its_mesh_until_unlock_or_dispose() {
        let mut machine = Machine::new(1024);
        let id = machine.service_identity().unwrap();
        let control = machine.service_identity().unwrap();
        let mut d = Display::new(
            &mut machine,
            id,
            control,
            Device::new((8, 8), false, 1).unwrap(),
        )
        .unwrap();
        let mesh = machine.service_identity().unwrap();
        d.meshes
            .insert(&mut machine, mesh, Mesh::new(1, 3, 0, 0x100).unwrap())
            .unwrap();
        let vertex = d.meshes.entries[&mesh].vertex;
        assert_eq!(
            d.meshes.lock(&mut machine, vertex, Target::Indices, 0),
            Err(Fault::InvalidD3dmCall)
        );
        let Reference(stream) = d
            .meshes
            .lock(&mut machine, vertex, Target::Vertices, 60)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            d.meshes.lock(&mut machine, vertex, Target::Vertices, 60),
            Err(Fault::InvalidD3dmCall)
        );
        let mut graphics = Graphics {
            display: Some(Box::new(d)),
            ..Default::default()
        };
        let live = machine.collect([Reference(stream)], |value, roots| {
            if let Reference(key) = value {
                graphics.trace(key, roots)
            }
        });
        graphics.sweep(&live);
        assert!(live[id] && live[mesh] && live[vertex]);
        let data = machine.byte_array(&[0; 61]).unwrap();
        assert_eq!(
            graphics.write_stream(&mut machine, stream, data, 0, 61),
            Err(Fault::StreamIo)
        );
        assert_eq!(
            graphics.write_stream(&mut machine, stream, data, 2, 60),
            Err(Fault::InvalidRange)
        );
        graphics
            .write_stream(&mut machine, stream, data, 1, 30)
            .unwrap();
        assert_eq!(
            graphics
                .display(id)
                .unwrap()
                .meshes
                .unlock_vertices(&machine, vertex),
            Err(Fault::InvalidD3dmCall)
        );
        graphics
            .write_stream(&mut machine, stream, data, 31, 30)
            .unwrap();
        graphics
            .display(id)
            .unwrap()
            .meshes
            .unlock_vertices(&machine, vertex)
            .unwrap();
        assert_eq!(
            graphics.write_stream(&mut machine, stream, data, 0, 1),
            Err(Fault::StreamIo)
        );
        let d = graphics.display(id).unwrap();
        let Reference(bad) = d
            .meshes
            .lock(&mut machine, vertex, Target::Vertices, 0)
            .unwrap()
        else {
            panic!()
        };
        let invalid = machine.byte_array(&[255; 60]).unwrap();
        graphics
            .write_stream(&mut machine, bad, invalid, 0, 60)
            .unwrap();
        assert_eq!(
            graphics
                .display(id)
                .unwrap()
                .meshes
                .unlock_vertices(&machine, vertex),
            Err(Fault::InvalidD3dmCall)
        );
        let d = graphics.display(id).unwrap();
        d.meshes
            .lock(&mut machine, vertex, Target::Vertices, 0)
            .unwrap();
        for _ in 0..2 {
            d.meshes
                .call(
                    &mut machine,
                    id,
                    &mut d.device,
                    &mut d.passes,
                    MeshMember::Dispose,
                    &[Reference(mesh)],
                )
                .unwrap();
        }
        assert!(d.meshes.owners.is_empty() && d.meshes.entries.is_empty());
    }
}
