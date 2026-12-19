//! Typed CustomVertex buffers. Raw GraphicsStream uploads live in upload.rs.
use super::{fault, subscribe, upload, Assembly, Display, Fault, Graphics, Machine, Member, Value};
use pocket_d3dm::{Error, Layout, Vertex, VertexBuffer, MAX_VERTICES};
use std::collections::BTreeMap;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Buffer {
    pub(super) video: bool,
    layout: Layout,
    count: usize,
    data: Option<VertexBuffer>,
    locked: Option<Value>,
    created: Vec<Value>,
}

impl Buffer {
    pub(super) fn trace(&self, roots: &mut Vec<Value>) {
        roots.extend(self.locked);
        roots.extend(self.created.iter().copied());
    }

    fn lock(&mut self, machine: &mut Machine) -> Result<Value, Fault> {
        if self.locked.is_some() {
            return Err(Fault::InvalidD3dmCall);
        }
        let values = machine.service_array(self.count, Value::Vertex(self.layout, [0; 8]))?;
        if let Some(data) = &self.data {
            for (dst, v) in machine
                .array_mut(values)
                .ok_or(Fault::Reference)?
                .iter_mut()
                .zip(data.vertices(self.layout).map_err(fault)?)
            {
                let fields = match v {
                    Vertex::PositionUv {
                        position: [x, y, z],
                        uv: [u, v],
                    } => [x, y, z, u, v, 0., 0., 0.].map(f32::to_bits),
                    Vertex::ColoredUv { position, uv, argb } => {
                        let [x, y, z] = position.map(f32::to_bits);
                        [x, y, z, argb, uv[0].to_bits(), uv[1].to_bits(), 0, 0]
                    }
                    Vertex::Colored { position, argb } => {
                        let [x, y, z] = position.map(f32::to_bits);
                        [x, y, z, argb, 0, 0, 0, 0]
                    }
                    Vertex::NormalColored {
                        position,
                        normal,
                        argb,
                    } => {
                        let [x, y, z] = position.map(f32::to_bits);
                        let [nx, ny, nz] = normal.map(f32::to_bits);
                        [x, y, z, nx, ny, nz, argb, 0]
                    }
                    Vertex::Normal {
                        position: [x, y, z],
                        normal: [nx, ny, nz],
                    } => [x, y, z, nx, ny, nz, 0., 0.].map(f32::to_bits),
                    Vertex::Textured {
                        position: [x, y, z],
                        normal: [nx, ny, nz],
                        uv: [u, v],
                    } => [x, y, z, nx, ny, nz, u, v].map(f32::to_bits),
                };
                *dst = Value::Vertex(self.layout, fields);
            }
        }
        self.locked = Some(values);
        Ok(values)
    }

    pub(super) fn unlock(
        &mut self,
        machine: &Machine,
        device: &mut pocket_d3dm::Device,
    ) -> Result<(), Fault> {
        // Commit only a fully validated upload. Failed writes leave the lock intact.
        let array = machine
            .array(self.locked.ok_or(Fault::InvalidD3dmCall)?)
            .ok_or(Fault::Reference)?;
        self.upload(array, device)?;
        self.locked = None;
        Ok(())
    }

    fn upload(&mut self, array: &[Value], device: &mut pocket_d3dm::Device) -> Result<(), Fault> {
        if array.len() != self.count {
            return Err(Fault::InvalidD3dmCall);
        }
        let vertices = array.iter().map(|&value| {
            let Value::Vertex(layout, [x, y, z, a, b, c, u, v]) = value else {
                return Err(Error::InvalidCall);
            };
            let position = [x, y, z].map(f32::from_bits);
            Ok(match layout {
                Layout::PositionTextured => Vertex::PositionUv {
                    position,
                    uv: [a, b].map(f32::from_bits),
                },
                Layout::PositionColoredTextured => Vertex::ColoredUv {
                    position,
                    argb: a,
                    uv: [b, c].map(f32::from_bits),
                },
                Layout::PositionColored => Vertex::Colored { position, argb: a },
                Layout::PositionNormalColored => Vertex::NormalColored {
                    position,
                    normal: [a, b, c].map(f32::from_bits),
                    argb: u,
                },
                Layout::PositionNormal => Vertex::Normal {
                    position,
                    normal: [a, b, c].map(f32::from_bits),
                },
                Layout::PositionNormalTextured => Vertex::Textured {
                    position,
                    normal: [a, b, c].map(f32::from_bits),
                    uv: [u, v].map(f32::from_bits),
                },
            })
        });
        device
            .commit_vertices(
                &mut self.data,
                VertexBuffer::upload(self.layout, vertices).map_err(fault)?,
            )
            .map_err(fault)?;

        Ok(())
    }
}

impl Display {
    pub(super) fn vertex_data<'a>(
        stream: Option<usize>,
        uploads: &'a upload::Uploads,
        buffers: &'a BTreeMap<usize, Buffer>,
    ) -> Result<&'a VertexBuffer, Fault> {
        let key = stream.ok_or(Fault::InvalidD3dmCall)?;
        if let Some(data) = uploads.vertex(key) {
            return Ok(data);
        }
        buffers
            .get(&key)
            .filter(|b| b.locked.is_none())
            .and_then(|b| b.data.as_ref())
            .ok_or(Fault::InvalidD3dmCall)
    }
}

impl Graphics {
    pub(super) fn vertex_call(
        &mut self,
        machine: &mut Machine,
        assembly: &Assembly<'_>,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Delegate, Int, Reference as Ref};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
            (
                Member::Buffer,
                [Ref(id), Value::ManagedType(ty), Int(count), Ref(device), Int(0 | 128), Value::VertexFormat(layout), Int(pool @ (0 | 1))],
            ) => {
                self.display(*device)?;
                if assembly.vertex_layout(*ty) != Some(*layout) {
                    return Err(Fault::UnsupportedD3dmState);
                }
                let count = usize::try_from(*count).map_err(|_| Fault::InvalidD3dmCall)?;
                if !(1..=MAX_VERTICES).contains(&count) {
                    return Err(invalid);
                }
                if self.buffers.len() >= 256
                    || self.buffers.values().map(|b| b.count).sum::<usize>() + count
                        > 4 * MAX_VERTICES
                {
                    return Err(Fault::Budget);
                }
                let data = if *pool == 0 {
                    Some(
                        self.display(*device)?
                            .device
                            .reserve_vertices(layout.flags(), count)
                            .map_err(fault)?,
                    )
                } else {
                    None
                };
                self.buffers.insert(
                    *id,
                    Buffer {
                        video: *pool == 0,
                        layout: *layout,
                        count,
                        data,
                        locked: None,
                        created: Vec::new(),
                    },
                );
            }
            (Member::Disposed, [Ref(id)]) if self.buffers.contains_key(id) => {
                return Ok(Some(Int(0)))
            }
            (Member::VertexData, [Ref(id), array, Int(0), Int(0)]) => {
                let buffer = self
                    .buffers
                    .get_mut(id)
                    .filter(|b| b.locked.is_none())
                    .ok_or(invalid)?;
                machine.charge(buffer.count)?;
                buffer.upload(
                    machine.array(*array).ok_or(Fault::InvalidD3dmCall)?,
                    &mut self.display.as_mut().ok_or(Fault::InvalidD3dmCall)?.device,
                )?;
            }
            (Member::CreatedHandler, [Ref(id), handler @ Delegate { .. }]) => subscribe(
                &mut self.buffers.get_mut(id).ok_or(invalid)?.created,
                *handler,
            )?,
            (Member::Lock, [Ref(id), Int(0), Int(0)]) => {
                return self
                    .buffers
                    .get_mut(id)
                    .ok_or(invalid)?
                    .lock(machine)
                    .map(Some)
            }
            _ => return Err(invalid),
        }
        Ok(None)
    }
}

impl Buffer {
    pub(super) fn busy(&self) -> bool {
        self.locked.is_some()
    }
    pub(super) fn restore(
        &mut self,
        dev: &mut pocket_d3dm::Device,
        remaining: &mut usize,
    ) -> Result<(), Error> {
        if self.locked.is_some() || !(1..=MAX_VERTICES).contains(&self.count) {
            return Err(Error::InvalidCall);
        }
        *remaining = remaining.checked_sub(self.count).ok_or(Error::WorkLimit)?;
        dev.restore_vertices(&mut self.data, self.layout.flags(), self.count, self.video)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lock_rejects_reentry_and_preserves_committed_data() {
        let mut device = pocket_d3dm::Device::new((1, 1), false, 1).unwrap();
        let mut machine = Machine::new(32);
        let mut buffer = Buffer {
            video: false,
            layout: Layout::PositionColored,
            count: 1,
            data: None,
            locked: None,
            created: Vec::new(),
        };
        assert_eq!(
            buffer.unlock(&machine, &mut device),
            Err(Fault::InvalidD3dmCall)
        );
        let array = buffer.lock(&mut machine).unwrap();
        assert_eq!(buffer.lock(&mut machine), Err(Fault::InvalidD3dmCall));
        let vertex = Value::Vertex(
            Layout::PositionColored,
            [1f32.to_bits(), 0, 0, 0x78123456, 0, 0, 0, 0],
        );
        machine.array_mut(array).unwrap()[0] = vertex;
        buffer.unlock(&machine, &mut device).unwrap();
        machine.array_mut(array).unwrap()[0] = Value::Null;
        let next = buffer.lock(&mut machine).unwrap();
        assert_eq!(machine.array(next).unwrap(), &[vertex]);
        machine.array_mut(next).unwrap()[0] = Value::Null;
        assert_eq!(
            buffer.unlock(&machine, &mut device),
            Err(Fault::InvalidD3dmCall)
        );
        assert_eq!(buffer.locked, Some(next));
        assert!(matches!(
            buffer
                .data
                .unwrap()
                .vertices(Layout::PositionColored)
                .unwrap()
                .next(),
            Some(Vertex::Colored {
                argb: 0x78123456,
                ..
            })
        ));
    }

    #[test]
    fn typed_locks_round_trip_all_layouts() {
        let mut device = pocket_d3dm::Device::new((1, 1), false, 1).unwrap();
        let mut machine = Machine::new(64);
        for (layout, words, color) in [
            (Layout::PositionTextured, 5, None),
            (Layout::PositionColored, 4, Some(3)),
            (Layout::PositionColoredTextured, 6, Some(3)),
            (Layout::PositionNormal, 6, None),
            (Layout::PositionNormalColored, 7, Some(6)),
            (Layout::PositionNormalTextured, 8, None),
        ] {
            let mut fields = [0; 8];
            for (i, field) in fields[..words].iter_mut().enumerate() {
                *field = (i as f32 + 0.25).to_bits();
            }
            if let Some(i) = color {
                fields[i] = 0xffc12345;
            }
            let vertex = Value::Vertex(layout, fields);
            let mut buffer = Buffer {
                video: false,
                layout,
                count: 1,
                data: None,
                locked: None,
                created: Vec::new(),
            };
            buffer.upload(&[vertex], &mut device).unwrap();
            let array = buffer.lock(&mut machine).unwrap();
            assert_eq!(machine.array(array).unwrap(), &[vertex]);
            buffer.unlock(&machine, &mut device).unwrap();
        }
    }
}
