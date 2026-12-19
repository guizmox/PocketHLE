//! Draw ranges are expressed in primitives. Validate the entire submission
//! before changing renderer state or reading a vertex.
use crate::{Device, Error, VertexBuffer};
use pocket_gles::{
    GL_LINES, GL_LINE_STRIP, GL_POINTS, GL_TRIANGLES, GL_TRIANGLE_FAN, GL_TRIANGLE_STRIP,
};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive {
    PointList,
    LineList,
    LineStrip,
    TriangleList,
    TriangleStrip,
    TriangleFan,
}

impl TryFrom<i32> for Primitive {
    type Error = Error;

    fn try_from(value: i32) -> Result<Self, Error> {
        match value {
            1 => Ok(Self::PointList),
            2 => Ok(Self::LineList),
            3 => Ok(Self::LineStrip),
            4 => Ok(Self::TriangleList),
            5 => Ok(Self::TriangleStrip),
            6 => Ok(Self::TriangleFan),
            _ => Err(Error::Unsupported),
        }
    }
}

impl Primitive {
    pub fn element_count(self, primitives: u32) -> Result<u32, Error> {
        self.submission(primitives).map(|(_, n)| n)
    }
    fn submission(self, primitives: u32) -> Result<(u32, u32), Error> {
        if primitives == 0 {
            return Err(Error::InvalidCall);
        }
        let (mode, count) = match self {
            Self::PointList => (GL_POINTS, Some(primitives)),
            Self::LineList => (GL_LINES, primitives.checked_mul(2)),
            Self::LineStrip => (GL_LINE_STRIP, primitives.checked_add(1)),
            Self::TriangleList => (GL_TRIANGLES, primitives.checked_mul(3)),
            Self::TriangleStrip => (GL_TRIANGLE_STRIP, primitives.checked_add(2)),
            Self::TriangleFan => (GL_TRIANGLE_FAN, primitives.checked_add(2)),
        };
        Ok((mode, count.ok_or(Error::InvalidCall)?))
    }
}

#[derive(Clone)]
pub struct IndexedDraw {
    pub primitive: Primitive,
    pub base_vertex: i32,
    /// Allowed indices before adding the signed base vertex.
    pub vertices: Range<u32>,
    pub start_index: u32,
    pub primitive_count: u32,
}

impl Device {
    pub fn draw(
        &mut self,
        primitive: Primitive,
        buffer: &VertexBuffer,
        first: u32,
        primitives: u32,
    ) -> Result<(), Error> {
        let (mode, count) = primitive.submission(primitives)?;
        if !self.in_scene
            || first
                .checked_add(count)
                .is_none_or(|end| end > buffer.count())
        {
            return Err(Error::InvalidCall);
        }
        let view = buffer.view();
        self.prepare_draw(&view)?;
        self.context
            .draw_arrays(&mut view.reader(), mode, first, count);
        self.check()
    }

    pub fn draw_indexed(
        &mut self,
        buffer: &VertexBuffer,
        indices: &[u32],
        draw: IndexedDraw,
    ) -> Result<(), Error> {
        let (mode, range) = self.validate_indices(buffer, indices, &draw)?;
        let adjusted = indices[range]
            .iter()
            .map(|i| i.wrapping_add_signed(draw.base_vertex));
        let view = buffer.view();
        self.prepare_draw(&view)?;
        self.context
            .draw_elements_iter(&mut view.reader(), mode, adjusted);
        self.check()
    }

    pub fn draw_index_buffer(
        &mut self,
        buffer: &VertexBuffer,
        indices: &pocket_gles::context::IndexBuffer,
        draw: IndexedDraw,
    ) -> Result<(), Error> {
        let (mode, range) = self.validate_indices(buffer, indices.indices(), &draw)?;
        let view = buffer.view();
        self.prepare_draw(&view)?;
        self.context
            .draw_index_buffer(&mut view.reader(), mode, indices, range, draw.base_vertex);
        self.check()
    }

    pub fn reserve_indices(
        &mut self,
        count: usize,
    ) -> Result<pocket_gles::context::IndexBuffer, Error> {
        self.context
            .reserve_indices(count)
            .map_err(|_| Error::Renderer)
    }

    pub fn commit_indices(
        &mut self,
        buffer: &mut pocket_gles::context::IndexBuffer,
        indices: Vec<u16>,
    ) -> Result<(), Error> {
        self.context
            .upload_indices(buffer, indices)
            .map_err(|_| Error::Renderer)
    }

    fn validate_indices<T: Copy + Into<u32>>(
        &self,
        buffer: &VertexBuffer,
        indices: &[T],
        draw: &IndexedDraw,
    ) -> Result<(u32, Range<usize>), Error> {
        let (mode, count) = draw.primitive.submission(draw.primitive_count)?;
        let end = draw
            .start_index
            .checked_add(count)
            .ok_or(Error::InvalidCall)?;
        let indices = indices
            .get(draw.start_index as usize..end as usize)
            .ok_or(Error::InvalidCall)?;
        let base = draw.base_vertex;
        if !self.in_scene
            || draw.primitive == Primitive::PointList
            || draw.vertices.start.checked_add_signed(base).is_none()
            || draw
                .vertices
                .end
                .checked_add_signed(base)
                .is_none_or(|end| end > buffer.count())
            || indices
                .iter()
                .any(|i| !draw.vertices.contains(&(*i).into()))
        {
            return Err(Error::InvalidCall);
        }
        Ok((mode, draw.start_index as usize..end as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cull, Layout, Vertex};
    use Primitive::*;

    fn quad() -> VertexBuffer {
        // The extra vertex is deliberately outside the quad.
        VertexBuffer::upload(
            Layout::PositionColored,
            [
                [0., 0.],
                [-0.75, -0.75],
                [0.75, -0.75],
                [0.75, 0.75],
                [-0.75, 0.75],
            ]
            .into_iter()
            .map(|[x, y]| {
                Ok(Vertex::Colored {
                    position: [x, y, 0.5],
                    argb: 0xffff0000,
                })
            }),
        )
        .unwrap()
    }

    #[test]
    fn primitive_counts_and_signed_base_offsets_select_the_same_vertices() {
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut d = Device::new((32, 32), gpu, 1).unwrap();
        d.lighting = false;
        d.cull = Cull::None;
        let buffer = quad();
        let submitted = |d: &mut Device| {
            d.end_scene().unwrap();
            d.present().unwrap();
            assert_eq!(d.gpu_active(), gpu);
            d.frame().unwrap().2.to_vec()
        };
        for (primitive, count, coverage) in [
            (PointList, 4, 4..=4),
            (LineList, 2, 44..=52),
            (LineStrip, 3, 68..=78),
            (TriangleList, 1, 270..=305),
            (TriangleStrip, 2, 400..=576),
            (TriangleFan, 2, 576..=576),
        ] {
            d.clear_target(0).unwrap();
            d.begin_scene().unwrap();
            d.draw(primitive, &buffer, 1, count).unwrap();
            let reference = submitted(&mut d);
            let pixels = reference.chunks_exact(2).filter(|c| *c == [0, 248]).count();
            assert!(coverage.contains(&pixels), "{primitive:?}: {pixels}");
            if primitive == PointList {
                continue;
            }
            for (base, first) in [(1, 0), (0, 1), (-1, 2)] {
                d.clear_target(0).unwrap();
                d.begin_scene().unwrap();
                let draw = IndexedDraw {
                    primitive,
                    base_vertex: base,
                    vertices: first..first + 4,
                    start_index: 1,
                    primitive_count: count,
                };
                let indices = [65535, first, first + 1, first + 2, first + 3, 65535];
                d.draw_indexed(&buffer, &indices, draw).unwrap();
                assert!(submitted(&mut d) == reference, "{primitive:?}, base {base}");
            }
        }
    }

    #[test]
    fn malformed_draws_do_not_reach_the_renderer() {
        let mut d = Device::new((16, 16), false, 1).unwrap();
        d.lighting = false;
        let buffer = quad();
        d.begin_scene().unwrap();
        for (primitive, base_vertex, vertices, start_index, primitive_count) in [
            (PointList, 0, 0..4, 0, 1),
            (TriangleFan, -1, 0..4, 0, 2),
            (TriangleStrip, 2, 0..4, 0, 2),
            (LineList, 0, 0..4, 1, 2),
            (LineStrip, 0, 0..4, u32::MAX, 1),
            (TriangleList, 0, 0..4, 0, u32::MAX),
            (TriangleStrip, 0, 0..4, 0, 0),
            (TriangleFan, 0, 1..4, 0, 2),
            (LineList, i32::MAX, 0..u32::MAX, 0, 1),
        ] {
            let draw = IndexedDraw {
                primitive,
                base_vertex,
                vertices,
                start_index,
                primitive_count,
            };
            assert_eq!(
                d.draw_indexed(&buffer, &[0, 1, 2, 3], draw),
                Err(Error::InvalidCall)
            );
        }
        assert_eq!(
            d.draw(LineStrip, &buffer, 0, u32::MAX),
            Err(Error::InvalidCall)
        );
        assert_eq!(d.draw(TriangleFan, &buffer, 2, 2), Err(Error::InvalidCall));
        assert_eq!(Primitive::try_from(7), Err(Error::Unsupported));
    }
}
