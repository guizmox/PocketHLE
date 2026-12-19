//! Indexed triangle lists. Decode indices once and validate subsets before drawing.
mod primitives;
mod topology;
use crate::{
    vertex::{VertexView, NORMAL, TEXTURE_COUNT},
    Device, Error, MAX_VERTICES,
};
use pocket_gles::GL_TRIANGLES;

const SUPPORTED_OPTIONS: u32 = 0x110;
const MAX_FACES: usize = 262_144;

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct AttributeRange {
    pub id: u32,
    pub first_face: u32,
    pub faces: u32,
    pub first_vertex: u32,
    pub vertices: u32,
}

impl AttributeRange {
    // Face and vertex bounds are checked before a range is installed.
    fn contains_indices(&self, indices: &[u32]) -> bool {
        let start = self.first_face as usize * 3;
        let vertices = self.first_vertex..self.first_vertex + self.vertices;
        indices[start..start + self.faces as usize * 3]
            .iter()
            .all(|i| vertices.contains(i))
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Mesh {
    vertex_count: usize,
    face_count: usize,
    format: u32,
    stride: usize,
    vertices: Vec<u8>,
    indices: Vec<u32>,
    attributes: Vec<u32>,
    ranges: Vec<AttributeRange>,
}

fn reserved<T>(count: usize) -> Result<Vec<T>, Error> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| Error::OutOfMemory)?;
    Ok(values)
}

impl Mesh {
    pub fn new(faces: usize, vertices: usize, options: u32, format: u32) -> Result<Self, Error> {
        if !(1..=MAX_VERTICES).contains(&vertices) || !(1..=MAX_FACES).contains(&faces) {
            return Err(Error::InvalidCall);
        }
        // Only 16-bit indices and standard float XYZ/UV layouts are supported.
        if options & !SUPPORTED_OPTIONS != 0
            || format == 0
            || format & !(NORMAL | TEXTURE_COUNT) != 0
        {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            vertex_count: vertices,
            face_count: faces,
            format,
            stride: crate::format_size(format)? as usize,
            vertices: Vec::new(),
            indices: Vec::new(),
            attributes: Vec::new(),
            ranges: Vec::new(),
        })
    }
    pub fn vertex_bytes(&self) -> usize {
        self.vertex_count * self.stride
    }
    pub fn index_bytes(&self) -> usize {
        self.face_count * 3 * 2
    }

    // Upper bound includes a pending full-buffer upload and replacement tables.
    pub fn storage_limit(&self) -> usize {
        2 * self.vertex_bytes()
            + 2 * self.face_count * (3 * 4 + 4 + std::mem::size_of::<AttributeRange>())
    }
    /// Transfer the upload allocation only after validating every component.
    pub fn set_vertices(&mut self, data: Vec<u8>) -> Result<(), Error> {
        if data.len() != self.vertex_bytes()
            || data
                .chunks_exact(4)
                .any(|b| !f32::from_le_bytes(b.try_into().unwrap()).is_finite())
        {
            return Err(Error::InvalidCall);
        }
        self.vertices = data.into_boxed_slice().into_vec();
        Ok(())
    }
    pub fn set_indices(&mut self, data: &[u8]) -> Result<(), Error> {
        if data.len() != self.index_bytes() {
            return Err(Error::InvalidCall);
        }
        let indices = self.decode_indices(
            data.chunks_exact(2)
                .map(|p| Ok(u16::from_le_bytes([p[0], p[1]]))),
        )?;
        self.indices = indices;
        Ok(())
    }

    /// Typed buffers default to subset zero until the caller supplies attributes.
    pub fn set_index_array(
        &mut self,
        values: impl ExactSizeIterator<Item = Result<u16, Error>>,
    ) -> Result<(), Error> {
        let indices = self.decode_indices(values)?;
        if self.attributes.is_empty() {
            self.init_subset()?;
        }
        self.indices = indices;
        Ok(())
    }

    fn decode_indices(
        &self,
        values: impl ExactSizeIterator<Item = Result<u16, Error>>,
    ) -> Result<Vec<u32>, Error> {
        let count = self.face_count * 3;
        if values.len() != count {
            return Err(Error::InvalidCall);
        }
        let mut indices = reserved(count)?;
        for value in values {
            let index = value?;
            if indices.len() == count || usize::from(index) >= self.vertex_count {
                return Err(Error::InvalidCall);
            }
            indices.push(u32::from(index));
        }
        if indices.len() != count || self.ranges.iter().any(|r| !r.contains_indices(&indices)) {
            return Err(Error::InvalidCall);
        }
        Ok(indices)
    }

    pub fn set_attributes(
        &mut self,
        values: impl ExactSizeIterator<Item = Result<u32, Error>>,
    ) -> Result<(), Error> {
        if values.len() != self.face_count {
            return Err(Error::InvalidCall);
        }
        let mut attributes = reserved(self.face_count)?;
        for id in values {
            if attributes.len() == self.face_count {
                return Err(Error::InvalidCall);
            }
            attributes.push(id?);
        }
        if attributes.len() != self.face_count {
            return Err(Error::InvalidCall);
        }
        self.attributes = attributes;
        self.ranges.clear();
        Ok(())
    }

    pub fn set_ranges(
        &mut self,
        values: impl ExactSizeIterator<Item = Result<AttributeRange, Error>>,
    ) -> Result<(), Error> {
        if self.indices.is_empty()
            || self.attributes.is_empty()
            || !(1..=self.face_count).contains(&values.len())
        {
            return Err(Error::InvalidCall);
        }
        let count = values.len();
        let mut ranges = reserved(count)?;
        let mut next = 0;
        for value in values {
            let r = value?;
            let end = r
                .first_face
                .checked_add(r.faces)
                .ok_or(Error::InvalidCall)?;
            let limit = r
                .first_vertex
                .checked_add(r.vertices)
                .ok_or(Error::InvalidCall)?;
            if ranges.len() == count
                || r.first_face != next
                || r.faces == 0
                || end as usize > self.face_count
                || limit as usize > self.vertex_count
            {
                return Err(Error::InvalidCall);
            }
            let faces = next as usize..end as usize;
            if self.attributes[faces].iter().any(|&id| id != r.id)
                || !r.contains_indices(&self.indices)
            {
                return Err(Error::InvalidCall);
            }
            next = end;
            ranges.push(r);
        }
        if next as usize != self.face_count || ranges.len() != count {
            return Err(Error::InvalidCall);
        }
        self.ranges = ranges;
        Ok(())
    }
}

impl Device {
    pub fn draw_subset(&mut self, mesh: &Mesh, id: u32) -> Result<(), Error> {
        if !self.in_scene || mesh.vertices.is_empty() || !mesh.ranges.iter().any(|r| r.id == id) {
            return Err(Error::InvalidCall);
        }
        // Without normals only ambient material lighting is defined here.
        if mesh.format & NORMAL == 0 && self.lighting && self.lights.iter().any(|l| l.enabled) {
            return Err(Error::Unsupported);
        }
        let view = VertexView {
            video: None,
            flags: mesh.format,
            bytes: &mesh.vertices,
        };
        self.prepare_draw(&view)?;
        for range in mesh.ranges.iter().filter(|r| r.id == id) {
            let start = range.first_face as usize * 3;
            let end = start + range.faces as usize * 3;
            self.context
                .draw_elements(&mut view.reader(), GL_TRIANGLES, &mesh.indices[start..end]);
            self.check()?;
        }
        Ok(())
    }
}

impl Mesh {
    /// Reuse construction and upload checks before accepting archived mesh data.
    pub fn validate_snapshot(&mut self) -> Result<(), Error> {
        let mut checked = Self::new(self.face_count, self.vertex_count, 0, self.format)?;
        if self.stride != checked.stride {
            return Err(Error::InvalidCall);
        }
        if !self.vertices.is_empty() {
            checked.set_vertices(std::mem::take(&mut self.vertices))?
        }
        if !self.indices.is_empty() {
            checked.indices = checked.decode_indices(
                self.indices
                    .iter()
                    .map(|&i| u16::try_from(i).map_err(|_| Error::InvalidCall)),
            )?;
        }
        if !self.attributes.is_empty() {
            checked.set_attributes(self.attributes.iter().copied().map(Ok))?;
        }
        if !self.ranges.is_empty() {
            if checked.indices.is_empty() || checked.attributes.is_empty() {
                return Err(Error::InvalidCall);
            }
            checked.set_ranges(self.ranges.iter().copied().map(Ok))?;
        }
        *self = checked;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vertex::TEX1;
    #[test]
    fn reject_unsupported_formats_and_incomplete_uploads() {
        assert!(matches!(Mesh::new(1, 3, 1, TEX1), Err(Error::Unsupported)));
        assert!(matches!(Mesh::new(1, 3, 0, 0), Err(Error::Unsupported)));
        assert!(matches!(
            Mesh::new(usize::MAX, 3, 0, TEX1),
            Err(Error::InvalidCall)
        ));
        let mut mesh = Mesh::new(1, 3, 0, NORMAL | TEX1).unwrap();
        assert_eq!(mesh.vertex_bytes(), 96);
        assert_eq!(mesh.set_vertices(vec![0; 95]), Err(Error::InvalidCall));
        assert_eq!(mesh.set_indices(&[0; 5]), Err(Error::InvalidCall));
        assert_eq!(
            mesh.set_attributes(std::iter::empty()),
            Err(Error::InvalidCall)
        );
    }

    #[test]
    fn subset_uses_indices_and_rejects_invalid_replacements() {
        let mut mesh = Mesh::new(2, 4, 0, 0x100).unwrap();
        let mut data = Vec::new();
        for [x, y] in [[-1f32, -1.], [1., -1.], [-1., 1.], [1., 1.]] {
            for v in [x, y, 0.5, 0., 0.] {
                data.extend(v.to_le_bytes());
            }
        }
        mesh.set_vertices(data).unwrap();
        mesh.set_indices(&[0, 0, 2, 0, 1, 0, 1, 0, 2, 0, 3, 0])
            .unwrap();
        mesh.set_attributes([Ok(7), Ok(9)].into_iter()).unwrap();
        let a = AttributeRange {
            id: 7,
            first_face: 0,
            faces: 1,
            first_vertex: 0,
            vertices: 3,
        };
        let b = AttributeRange {
            id: 9,
            first_face: 1,
            first_vertex: 1,
            ..a
        };
        mesh.set_ranges([Ok(a), Ok(b)].into_iter()).unwrap();
        let replacement = [2, 0, 1, 1, 2, 3];
        mesh.set_index_array(replacement.into_iter().map(Ok))
            .unwrap();
        assert_eq!(
            mesh.set_index_array([3, 0, 1, 1, 2, 3].into_iter().map(Ok)),
            Err(Error::InvalidCall)
        );
        assert_eq!(mesh.indices(), &[2, 0, 1, 1, 2, 3]);
        assert_eq!(mesh.attributes, [7, 9]);
        for bad in [
            AttributeRange {
                faces: u32::MAX,
                ..b
            },
            AttributeRange {
                first_vertex: 0,
                ..b
            },
            AttributeRange { id: 7, ..b },
            AttributeRange { first_face: 0, ..b },
        ] {
            assert_eq!(
                mesh.set_ranges([Ok(a), Ok(bad)].into_iter()),
                Err(Error::InvalidCall)
            );
        }
        assert_eq!(mesh.set_indices(&[255; 12]), Err(Error::InvalidCall));
        let mut d = Device::new((16, 16), false, 1).unwrap();
        d.ambient = 0xffffffff;
        d.material.ambient = crate::rgba(0xffff0000);
        d.clear_target(0xff0000ff).unwrap();
        assert_eq!(d.draw_subset(&mesh, 9), Err(Error::InvalidCall));
        d.begin_scene().unwrap();
        assert_eq!(d.draw_subset(&mesh, 1), Err(Error::InvalidCall));
        d.draw_subset(&mesh, 9).unwrap();
        d.end_scene().unwrap();
        d.present().unwrap();
        let p = d.frame().unwrap().2;
        let pixel = |x: usize, y: usize| {
            let i = (16 * y + x) * 2;
            u16::from_le_bytes([p[i], p[i + 1]])
        };
        assert_eq!(pixel(13, 2), 0xf800);
        assert_eq!(pixel(2, 13), 31);
    }
}
