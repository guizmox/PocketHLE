//! Standalone managed index buffers. Mesh-owned buffers have their own lock protocol.
use super::{fault, subscribe, Assembly, Fault, Graphics, Machine, Member, Value};
use pocket_d3dm::IndexedDraw;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Buffer {
    pub(super) video: bool,
    count: usize,
    data: pocket_gles::context::IndexBuffer,
    pub created: Vec<Value>,
}

impl Buffer {
    fn upload(&mut self, device: &mut pocket_d3dm::Device, items: &[Value]) -> Result<(), Fault> {
        if items.len() != self.count {
            return Err(Fault::InvalidD3dmCall);
        }
        let mut data = Vec::new();
        data.try_reserve_exact(self.count)
            .map_err(|_| Fault::Budget)?;
        for item in items {
            let Value::Int(index) = *item else {
                return Err(Fault::InvalidD3dmCall);
            };
            let short = i16::try_from(index).map_err(|_| Fault::InvalidD3dmCall)?;
            data.push(short as u16);
        }
        device.commit_indices(&mut self.data, data).map_err(fault)?;
        Ok(())
    }
}

impl Graphics {
    pub(super) fn index_call(
        &mut self,
        machine: &mut Machine,
        assembly: &Assembly<'_>,
        member: Member,
        args: &[Value],
    ) -> Result<(), Fault> {
        use Fault::InvalidD3dmCall;
        use Value::{Delegate, Int, ManagedType, Null, Reference as Ref};
        let d = self.display.as_mut().ok_or(InvalidD3dmCall)?;
        match (member, args) {
            (
                Member::IndexBuffer,
                [Ref(id), ManagedType(ty), Int(n), Ref(device), Int(0 | 128), Int(pool @ (0 | 1))],
            ) if *device == d.id && *n > 0 => {
                let wide = match assembly.framework_type(*ty) {
                    Some(("System", "Int16")) => false,
                    Some(("System", "Int32")) => true,
                    _ => return Err(Fault::UnsupportedD3dmState),
                };
                if d.index_buffers.contains_key(id) {
                    return Err(InvalidD3dmCall);
                }
                let count = *n as usize;
                if d.index_buffers.len() >= 256
                    || d.index_buffers.values().map(|b| b.count).sum::<usize>() + count > 1_048_576
                {
                    return Err(Fault::Budget);
                }
                d.index_buffers.insert(
                    *id,
                    Buffer {
                        video: *pool == 0 && !wide,
                        count,
                        data: if *pool == 0 && !wide {
                            d.device.reserve_indices(count).map_err(fault)?
                        } else {
                            Default::default()
                        },
                        created: Vec::new(),
                    },
                );
                if wide {
                    d.wide.insert(*id, Vec::new());
                }
            }
            (Member::IndexCreated, [Ref(id), handler @ Delegate { .. }]) => subscribe(
                &mut d.index_buffers.get_mut(id).ok_or(InvalidD3dmCall)?.created,
                *handler,
            )?,
            (Member::IndexData, [Ref(id), array, Int(0), Int(0)]) => {
                let buffer = d.index_buffers.get_mut(id).ok_or(InvalidD3dmCall)?;
                machine.charge(buffer.count)?;
                let items = machine.array(*array).ok_or(InvalidD3dmCall)?;
                if let Some(data) = d.wide.get_mut(id) {
                    if items.len() != buffer.count {
                        return Err(InvalidD3dmCall);
                    }
                    *data = items
                        .iter()
                        .map(|item| {
                            if let Value::Int(v) = item {
                                Ok(*v as u32)
                            } else {
                                Err(InvalidD3dmCall)
                            }
                        })
                        .collect::<Result<_, _>>()?;
                } else {
                    buffer.upload(&mut d.device, items)?;
                }
            }
            (Member::Indices, [Ref(id), value]) if *id == d.id => {
                d.indices = match value {
                    Null => None,
                    Ref(key) if d.index_buffers.contains_key(key) => Some(*key),
                    _ => return Err(InvalidD3dmCall),
                }
            }
            (
                Member::DrawIndexed,
                [Ref(id), Int(kind), Int(base), Int(min), Int(count), Int(start), Int(primitives)],
            ) if *id == d.id => {
                let vertices = super::Display::vertex_data(d.stream, &d.uploads, &self.buffers)?;
                let buffer = d
                    .indices
                    .and_then(|key| d.index_buffers.get(&key))
                    .ok_or(InvalidD3dmCall)?;
                let first = u32::try_from(*min).map_err(|_| InvalidD3dmCall)?;
                let count = u32::try_from(*count).map_err(|_| InvalidD3dmCall)?;
                let draw = IndexedDraw {
                    primitive: (*kind).try_into().map_err(fault)?,
                    base_vertex: *base,
                    vertices: first..first.checked_add(count).ok_or(InvalidD3dmCall)?,
                    start_index: u32::try_from(*start).map_err(|_| InvalidD3dmCall)?,
                    primitive_count: u32::try_from(*primitives).map_err(|_| InvalidD3dmCall)?,
                };
                let wide = d.indices.and_then(|id| d.wide.get(&id));
                d.passes
                    .run(&mut d.device, |dev| {
                        if let Some(data) = wide {
                            dev.draw_indexed(vertices, data, draw.clone())
                        } else {
                            dev.draw_index_buffer(vertices, &buffer.data, draw.clone())
                        }
                    })
                    .map_err(fault)?;
            }
            _ => return Err(InvalidD3dmCall),
        }
        Ok(())
    }
}

impl Buffer {
    pub(super) fn valid_wide(&self, n: usize) -> bool {
        !self.video && self.data.indices().is_empty() && (n == 0 || self.count == n)
    }
    pub(super) fn restore(
        &mut self,
        dev: &mut pocket_d3dm::Device,
        remaining: &mut usize,
    ) -> Result<(), pocket_d3dm::Error> {
        use pocket_d3dm::Error;
        *remaining = remaining.checked_sub(self.count).ok_or(Error::WorkLimit)?;
        let indices = self.data.indices();
        if self.count == 0 || (!indices.is_empty() && indices.len() != self.count) {
            return Err(Error::InvalidCall);
        }
        if self.video {
            let mut data = dev.reserve_indices(self.count)?;
            if !indices.is_empty() {
                dev.commit_indices(&mut data, indices.to_vec())?;
            }
            self.data = data;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upload_preserves_index_bits_and_rejects_partial_replacement() {
        use Value::Int;
        let mut device = pocket_d3dm::Device::new((1, 1), false, 1).unwrap();
        let mut b = Buffer {
            video: false,
            count: 3,
            data: Default::default(),
            created: Vec::new(),
        };
        b.upload(&mut device, &[Int(0), Int(-1), Int(7)]).unwrap();
        assert_eq!(
            b.upload(&mut device, &[Int(1)]),
            Err(Fault::InvalidD3dmCall)
        );
        assert_eq!(
            b.upload(&mut device, &[Int(1), Int(2), Value::Null]),
            Err(Fault::InvalidD3dmCall)
        );
        assert_eq!(b.data.indices(), [0, 65535, 7]);
    }
}
