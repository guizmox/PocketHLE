//! Interleaved XYZ and diffuse colour. Convert ARGB once on upload.
use crate::Error;
use pocket_gles::{
    context::{Context, GuestMemory},
    GL_COLOR_ARRAY, GL_FLOAT, GL_UNSIGNED_BYTE, GL_VERTEX_ARRAY,
};

const STRIDE: u32 = 16;
const BASE: u32 = 16;
pub const MAX_VERTICES: usize = 65536;

pub struct Vertex {
    pub position: [f32; 3],
    pub argb: u32,
}

pub struct VertexBuffer(Vec<u8>);
impl VertexBuffer {
    pub fn upload(
        vertices: impl ExactSizeIterator<Item = Result<Vertex, Error>>,
    ) -> Result<Self, Error> {
        let count = vertices.len();
        if !(1..=MAX_VERTICES).contains(&count) {
            return Err(Error::InvalidCall);
        }
        let bytes = count
            .checked_mul(STRIDE as usize)
            .ok_or(Error::InvalidCall)?;
        let mut out = Vec::new();
        out.try_reserve_exact(bytes)
            .map_err(|_| Error::OutOfMemory)?;
        for v in vertices {
            let v = v?;
            if out.len() >= bytes || !v.position.iter().all(|x| x.is_finite()) {
                return Err(Error::InvalidCall);
            }
            for x in v.position {
                out.extend_from_slice(&x.to_le_bytes());
            }
            let [a, r, g, b] = v.argb.to_be_bytes();
            out.extend_from_slice(&[r, g, b, a]);
        }
        if out.len() != bytes {
            return Err(Error::InvalidCall);
        }
        Ok(Self(out))
    }
    pub fn vertices(&self) -> impl Iterator<Item = Vertex> + '_ {
        self.0.chunks_exact(16).map(|v| {
            let [r, g, b, a] = [v[12], v[13], v[14], v[15]];
            Vertex {
                position: std::array::from_fn(|i| {
                    f32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap())
                }),
                argb: u32::from_be_bytes([a, r, g, b]),
            }
        })
    }
    pub(crate) fn count(&self) -> u32 {
        self.0.len() as u32 / STRIDE
    }
    pub(crate) fn reader(&self) -> impl GuestMemory + '_ {
        Reader(&self.0)
    }
}
struct Reader<'a>(&'a [u8]);
impl GuestMemory for Reader<'_> {
    fn read(&mut self, addr: u32, len: usize, out: &mut Vec<u8>) -> bool {
        let Some(bytes) = addr
            .checked_sub(BASE)
            .and_then(|i| self.0.get(i as usize..))
            .and_then(|s| s.get(..len))
        else {
            return false;
        };
        out.clear();
        if out.try_reserve(len).is_err() {
            return false;
        }
        out.extend_from_slice(bytes);
        true
    }
}
pub(crate) fn configure(ctx: &mut Context) {
    ctx.set_vertex_pointer(3, GL_FLOAT, STRIDE, BASE);
    ctx.set_color_pointer(4, GL_UNSIGNED_BYTE, STRIDE, BASE + 12);
    ctx.set_client_state(GL_VERTEX_ARRAY, true);
    ctx.set_client_state(GL_COLOR_ARRAY, true);
}
