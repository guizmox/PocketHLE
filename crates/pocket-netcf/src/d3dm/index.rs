//! Standalone managed index buffers. Mesh-owned buffers have their own lock protocol.
use super::{fault, subscribe, Assembly, Fault, Graphics, Machine, Member, Value};

pub(super) struct Buffer {
    count: usize,
    data: Vec<u32>,
    pub created: Vec<Value>,
}

impl Buffer {
    fn upload(&mut self, items: &[Value]) -> Result<(), Fault> {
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
            data.push(u32::from(short as u16));
        }
        self.data = data;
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
                [Ref(id), ManagedType(ty), Int(n), Ref(device), Int(0 | 128), Int(1)],
            ) if *device == d.id && *n > 0 => {
                if assembly.framework_type(*ty) != Some(("System", "Int16")) {
                    return Err(Fault::UnsupportedD3dmState);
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
                        count,
                        data: Vec::new(),
                        created: Vec::new(),
                    },
                );
            }
            (Member::IndexCreated, [Ref(id), handler @ Delegate { .. }]) => subscribe(
                &mut d.index_buffers.get_mut(id).ok_or(InvalidD3dmCall)?.created,
                *handler,
            )?,
            (Member::IndexData, [Ref(id), array, Int(0), Int(0)]) => {
                let buffer = d.index_buffers.get_mut(id).ok_or(InvalidD3dmCall)?;
                machine.charge(buffer.count)?;
                buffer.upload(machine.array(*array).ok_or(InvalidD3dmCall)?)?;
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
                [Ref(id), Int(4), Int(0), Int(min), Int(count), Int(start), Int(faces)],
            ) if *id == d.id => {
                let vertices = super::Display::vertex_data(d.stream, &d.uploads, &self.buffers)?;
                let buffer = d
                    .indices
                    .and_then(|key| d.index_buffers.get(&key))
                    .ok_or(InvalidD3dmCall)?;
                let end = faces
                    .checked_mul(3)
                    .and_then(|n| start.checked_add(n))
                    .ok_or(InvalidD3dmCall)?;
                let indices = buffer
                    .data
                    .get(*start as usize..end as usize)
                    .ok_or(InvalidD3dmCall)?;
                let limit = min.checked_add(*count).ok_or(InvalidD3dmCall)?;
                d.device
                    .draw_indexed(vertices, indices, *min as u32..limit as u32)
                    .map_err(fault)?;
            }
            _ => return Err(InvalidD3dmCall),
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
        let mut b = Buffer {
            count: 3,
            data: Vec::new(),
            created: Vec::new(),
        };
        b.upload(&[Int(0), Int(-1), Int(7)]).unwrap();
        assert_eq!(b.upload(&[Int(1)]), Err(Fault::InvalidD3dmCall));
        assert_eq!(
            b.upload(&[Int(1), Int(2), Value::Null]),
            Err(Fault::InvalidD3dmCall)
        );
        assert_eq!(b.data, [0, 65535, 7]);
    }
}
