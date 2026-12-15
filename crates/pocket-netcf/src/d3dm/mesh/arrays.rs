//! Convert a full typed lock once, at upload. Arrays remain ordinary managed values.
use super::{fault, Entry, Fault, Lock, Machine, Meshes, Target, Value};
use crate::metadata::{d3dm::MeshMember, Assembly};
use pocket_d3dm::Layout;

impl Meshes {
    pub(in crate::d3dm) fn lock_array(
        &mut self,
        machine: &mut Machine,
        assembly: &Assembly<'_>,
        method: MeshMember,
        args: &[Value],
    ) -> Result<Value, Fault> {
        use Value::{Int, ManagedType, Reference};
        let [Reference(id), Int(0), ManagedType(ty), Int(0), Int(count)] = args else {
            return Err(Fault::InvalidD3dmCall);
        };
        let entry = self.child(*id)?;
        if entry.lock.is_some() {
            return Err(Fault::InvalidD3dmCall);
        }
        let mesh = &entry.mesh;
        let (target, initial) = match method {
            MeshMember::VertexArray
                if *id == entry.vertex
                    && mesh.format() == Layout::PositionTextured.flags()
                    && *count as usize == mesh.vertex_count()
                    && assembly.vertex_layout(*ty) == Some(Layout::PositionTextured) =>
            {
                (
                    Target::Vertices,
                    Value::Vertex(Layout::PositionTextured, [0; 8]),
                )
            }
            MeshMember::VertexArray
                if *id == entry.vertex
                    && mesh.format() == Layout::PositionNormal.flags()
                    && *count as usize == mesh.vertex_count() =>
            {
                let fields = assembly
                    .vector_pair(*ty)
                    .ok_or(Fault::UnsupportedD3dmState)?;
                (Target::Vertices, Value::VectorPair(fields, [[0; 3]; 2]))
            }
            MeshMember::IndexArray
                if *id == entry.index
                    && *count as usize == mesh.face_count() * 3
                    && assembly.framework_type(*ty) == Some(("System", "UInt16")) =>
            {
                (Target::Indices, Int(0))
            }
            _ => return Err(Fault::InvalidD3dmCall),
        };
        let array = machine.service_array(*count as usize, initial)?;
        let items = machine.array_mut(array).ok_or(Fault::Reference)?;
        match initial {
            Value::Vertex(layout, _) => {
                for (item, vertex) in items.iter_mut().zip(mesh.vertex_data().chunks_exact(20)) {
                    let mut fields = [0; 8];
                    for (dst, src) in fields.iter_mut().zip(vertex.chunks_exact(4)) {
                        *dst = u32::from_le_bytes(src.try_into().unwrap());
                    }
                    *item = Value::Vertex(layout, fields);
                }
            }
            Value::VectorPair(keys, _) => {
                for (item, vertex) in items.iter_mut().zip(mesh.vertex_data().chunks_exact(24)) {
                    let vectors = std::array::from_fn(|i| {
                        std::array::from_fn(|j| {
                            let start = i * 12 + j * 4;
                            u32::from_le_bytes(vertex[start..start + 4].try_into().unwrap())
                        })
                    });
                    *item = Value::VectorPair(keys, vectors);
                }
            }
            _ => {
                for (item, &index) in items.iter_mut().zip(mesh.indices()) {
                    *item = Int(index as i32);
                }
            }
        }
        entry.lock = Some(Lock::Array { array, target });
        Ok(array)
    }
}
impl Entry {
    pub(super) fn commit_array(
        &mut self,
        machine: &Machine,
        array: Value,
        target: Target,
    ) -> Result<(), Fault> {
        let items = machine.array(array).ok_or(Fault::Reference)?;
        let mut bytes = Vec::new();
        match target {
            Target::Vertices => {
                bytes
                    .try_reserve_exact(self.mesh.vertex_bytes())
                    .map_err(|_| Fault::Budget)?;
                for item in items {
                    if self.mesh.format() == Layout::PositionTextured.flags() {
                        let Value::Vertex(Layout::PositionTextured, fields) = item else {
                            return Err(Fault::InvalidD3dmCall);
                        };
                        for v in &fields[..5] {
                            bytes.extend(v.to_le_bytes());
                        }
                        continue;
                    }
                    let Value::VectorPair(_, vectors) = item else {
                        return Err(Fault::InvalidD3dmCall);
                    };
                    for v in vectors.iter().flatten() {
                        bytes.extend(v.to_le_bytes());
                    }
                }
                self.mesh.set_vertices(bytes).map_err(fault)
            }
            Target::Indices => {
                bytes
                    .try_reserve_exact(self.mesh.index_bytes())
                    .map_err(|_| Fault::Budget)?;
                for item in items {
                    let Value::Int(index) = item else {
                        return Err(Fault::InvalidD3dmCall);
                    };
                    bytes.extend(
                        u16::try_from(*index)
                            .map_err(|_| Fault::InvalidD3dmCall)?
                            .to_le_bytes(),
                    );
                }
                self.mesh.set_indices(&bytes).map_err(fault)?;
                self.mesh.single_subset().map_err(fault)
            }
            Target::Attributes => Err(Fault::InvalidD3dmCall),
        }
    }
}
