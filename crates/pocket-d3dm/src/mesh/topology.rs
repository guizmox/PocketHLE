//! Mesh adjacency uses position representatives. Attribute seams remain separate vertices.
use super::{reserved, AttributeRange, Error, Mesh};

impl Mesh {
    pub fn vertex_data(&self) -> &[u8] {
        &self.vertices
    }
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }
    pub fn vertex_count(&self) -> usize {
        self.vertex_count
    }
    pub fn face_count(&self) -> usize {
        self.face_count
    }
    pub fn format(&self) -> u32 {
        self.format
    }

    pub fn single_subset(&mut self) -> Result<(), Error> {
        if self.indices.is_empty() {
            return Err(Error::InvalidCall);
        }
        self.init_subset()
    }

    pub(super) fn init_subset(&mut self) -> Result<(), Error> {
        let mut ranges = reserved(1)?;
        ranges.push(AttributeRange {
            id: 0,
            first_face: 0,
            faces: self.face_count as u32,
            first_vertex: 0,
            vertices: self.vertex_count as u32,
        });
        self.set_attributes((0..self.face_count).map(|_| Ok(0)))?;
        self.ranges = ranges;
        Ok(())
    }

    fn representatives(&self, epsilon: f32) -> Result<Vec<usize>, Error> {
        if self.vertices.is_empty() || !epsilon.is_finite() || epsilon < 0. {
            return Err(Error::InvalidCall);
        }
        let mut positions = reserved(self.vertex_count)?;
        for (i, v) in self.vertices.chunks_exact(self.stride).enumerate() {
            let xyz: [f64; 3] = std::array::from_fn(|j| {
                f32::from_le_bytes(v[j * 4..j * 4 + 4].try_into().unwrap()) as f64
            });
            positions.push((xyz, i));
        }
        positions.sort_unstable_by(|a, b| a.0[0].total_cmp(&b.0[0]).then(a.1.cmp(&b.1)));
        let mut ids = reserved(self.vertex_count)?;
        ids.resize(self.vertex_count, 0);
        let mut first = 0;
        let mut budget = 8_000_000usize;
        let eps = f64::from(epsilon);
        for (i, &(p, index)) in positions.iter().enumerate() {
            while p[0] - positions[first].0[0] > eps {
                first += 1;
            }
            ids[index] = index;
            for &(q, other) in &positions[first..i] {
                budget = budget.checked_sub(1).ok_or(Error::WorkLimit)?;
                if ids[other] == other
                    && (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f64>() <= eps * eps
                {
                    ids[index] = other;
                    break;
                }
            }
        }
        Ok(ids)
    }

    pub fn adjacency(&self, epsilon: f32) -> Result<Vec<u32>, Error> {
        if self.indices.is_empty() {
            return Err(Error::InvalidCall);
        }
        let ids = self.representatives(epsilon)?;
        let mut edges = reserved(self.indices.len())?;
        for (face, t) in self.indices.chunks_exact(3).enumerate() {
            for j in 0..3 {
                let a = ids[t[j] as usize];
                let b = ids[t[(j + 1) % 3] as usize];
                if a != b {
                    edges.push((a.min(b), a.max(b), a < b, 3 * face + j));
                }
            }
        }
        edges.sort_unstable();
        let mut result = reserved(self.indices.len())?;
        result.resize(self.indices.len(), u32::MAX);
        for group in edges.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
            if let [a, b] = group {
                if a.2 != b.2 && a.3 / 3 != b.3 / 3 {
                    result[a.3] = (b.3 / 3) as u32;
                    result[b.3] = (a.3 / 3) as u32;
                }
            } else if group.len() > 2 {
                return Err(Error::Unsupported);
            }
        }
        Ok(result)
    }

    // Visit neighboring faces together and compact vertices in order of first use.
    pub fn optimized(&self, flags: u32, adjacency: &[u32]) -> Result<Self, Error> {
        const COMPACT: u32 = 0x01000000;
        const VERTEX_CACHE: u32 = 0x04000000;
        const PLACEMENT: u32 = 0xc0;
        if flags & !PLACEMENT != COMPACT | VERTEX_CACHE
            || self.ranges.len() != 1
            || self.ranges[0].id != 0
        {
            return Err(Error::Unsupported);
        }
        if self.vertices.is_empty() || adjacency.len() != self.indices.len() {
            return Err(Error::InvalidCall);
        }
        for (slot, &neighbor) in adjacency.iter().enumerate() {
            if neighbor == u32::MAX {
                continue;
            }
            let face = neighbor as usize;
            if face >= self.face_count
                || face == slot / 3
                || !adjacency[3 * face..3 * face + 3].contains(&((slot / 3) as u32))
            {
                return Err(Error::InvalidCall);
            }
        }
        let mut seen = reserved(self.face_count)?;
        seen.resize(self.face_count, false);
        let mut order = reserved(self.face_count)?;
        for seed in 0..self.face_count {
            if seen[seed] {
                continue;
            }
            let mut cursor = order.len();
            seen[seed] = true;
            order.push(seed);
            while cursor < order.len() {
                let face = order[cursor];
                cursor += 1;
                for &neighbor in &adjacency[3 * face..3 * face + 3] {
                    if neighbor != u32::MAX
                        && !std::mem::replace(&mut seen[neighbor as usize], true)
                    {
                        order.push(neighbor as usize);
                    }
                }
            }
        }
        let mut remap = reserved(self.vertex_count)?;
        remap.resize(self.vertex_count, u32::MAX);
        let mut used = 0;
        let mut indices = reserved(self.indices.len())?;
        for face in order {
            for &old in &self.indices[face * 3..face * 3 + 3] {
                let i = old as usize;
                if remap[i] == u32::MAX {
                    remap[i] = used;
                    used += 1;
                }
                indices.push(remap[i]);
            }
        }
        let mut mesh = Self::new(self.face_count, used as usize, 0, self.format)?;
        mesh.vertices = reserved(mesh.vertex_bytes())?;
        mesh.vertices.resize(mesh.vertex_bytes(), 0);
        for (src, dst) in self.vertices.chunks_exact(self.stride).zip(remap) {
            if dst != u32::MAX {
                let start = dst as usize * self.stride;
                mesh.vertices[start..start + self.stride].copy_from_slice(src);
            }
        }
        mesh.indices = indices;
        mesh.single_subset()?;
        Ok(mesh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adjacency_bridges_position_seams_without_merging_vertex_data() {
        let mut m = Mesh::new(2, 7, 0, 8).unwrap();
        let mut bytes = Vec::new();
        for [x, y] in [
            [0f32, 0.],
            [1., 0.],
            [0., 1.],
            [0., 1.001],
            [1., 0.],
            [1., 1.],
            [4., 5.],
        ] {
            for v in [x, y, 0., 0., 0., 1.] {
                bytes.extend(v.to_le_bytes());
            }
        }
        m.set_vertices(bytes).unwrap();
        m.set_indices(&[0, 0, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0])
            .unwrap();
        m.single_subset().unwrap();
        let none = u32::MAX;
        assert_eq!(m.adjacency(0.).unwrap(), [none; 6]);
        let adj = m.adjacency(0.01).unwrap();
        assert_eq!(adj, [none, 1, none, 0, none, none]);
        let result = m.optimized(0x05000000, &adj).unwrap();
        assert_eq!(result.vertex_count(), 6);
        assert_eq!(result.vertices.capacity(), result.vertex_bytes());
        assert_eq!(result.vertices, m.vertices[..144]);
        assert!(m.optimized(0x05000000, &[10; 6]).is_err());
    }
}
