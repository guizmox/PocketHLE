//! Convert managed vertex data once at upload. All layouts use little-endian floats.
use crate::Error;
use pocket_gles::{
    context::{Context, GuestMemory},
    GL_COLOR_ARRAY, GL_FLOAT, GL_TEXTURE_COORD_ARRAY, GL_UNSIGNED_BYTE, GL_VERTEX_ARRAY,
};

const BASE: u32 = 16;
pub const MAX_VERTICES: usize = 65536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    PositionColored,
    PositionTextured,
    PositionColoredTextured,
    PositionNormal,
    PositionNormalColored,
    PositionNormalTextured,
}
// The untransformed position is implicit. Each standard UV set is two floats.
pub(super) const NORMAL: u32 = 0x08;
const DIFFUSE: u32 = 0x40;
const SPECULAR: u32 = 0x80;
const TEXTURE_COUNT: u32 = 0x700;
pub(super) const TEX1: u32 = 1 << 8;

pub fn format_size(flags: u32) -> Result<u32, Error> {
    if flags == 0x101 {
        return Ok(20);
    }
    let sets = (flags & TEXTURE_COUNT) >> 8;
    if flags & !(NORMAL | DIFFUSE | SPECULAR | TEXTURE_COUNT) != 0 || sets > 4 {
        return Err(Error::Unsupported);
    }
    Ok(xyz_stride(flags))
}
fn xyz_stride(flags: u32) -> u32 {
    let sets = (flags & TEXTURE_COUNT) >> 8;
    let colors = (flags & (DIFFUSE | SPECULAR)).count_ones();
    let normal = if flags & NORMAL != 0 { 12 } else { 0 };
    12 + normal + 4 * colors + 8 * sets
}
impl Layout {
    pub fn flags(self) -> u32 {
        match self {
            Self::PositionTextured => TEX1,
            Self::PositionColoredTextured => DIFFUSE | TEX1,
            Self::PositionColored => DIFFUSE,
            Self::PositionNormalColored => NORMAL | DIFFUSE,
            Self::PositionNormal => NORMAL,
            Self::PositionNormalTextured => NORMAL | TEX1,
        }
    }
    fn stride(self) -> usize {
        xyz_stride(self.flags()) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Vertex {
    PositionUv {
        position: [f32; 3],
        uv: [f32; 2],
    },
    ColoredUv {
        position: [f32; 3],
        argb: u32,
        uv: [f32; 2],
    },
    Colored {
        position: [f32; 3],
        argb: u32,
    },
    NormalColored {
        position: [f32; 3],
        normal: [f32; 3],
        argb: u32,
    },
    Normal {
        position: [f32; 3],
        normal: [f32; 3],
    },
    Textured {
        position: [f32; 3],
        normal: [f32; 3],
        uv: [f32; 2],
    },
}

pub struct VertexBuffer {
    layout: Layout,
    bytes: Vec<u8>,
}
fn floats(out: &mut Vec<u8>, values: &[f32]) -> Result<(), Error> {
    for x in values {
        if !x.is_finite() {
            return Err(Error::InvalidCall);
        }
        out.extend_from_slice(&x.to_le_bytes());
    }
    Ok(())
}

impl VertexBuffer {
    /// Untransformed XYZ with either float positions or signed 16.16 positions and float UVs.
    pub fn from_packed(flags: u32, bytes: &[u8]) -> Result<Self, Error> {
        let stride = match flags {
            0 => 12,
            0x101 => 20,
            _ => return Err(Error::Unsupported),
        };
        if !bytes.len().is_multiple_of(stride) {
            return Err(Error::InvalidCall);
        }
        let layout = if flags == 0 {
            Layout::PositionColored
        } else {
            Layout::PositionTextured
        };
        Self::upload(
            layout,
            bytes.chunks_exact(stride).map(|row| {
                let word =
                    |i: usize| u32::from_le_bytes([row[i], row[i + 1], row[i + 2], row[i + 3]]);
                let xyz = [word(0), word(4), word(8)];
                Ok(if flags == 0 {
                    Vertex::Colored {
                        position: xyz.map(f32::from_bits),
                        argb: u32::MAX,
                    }
                } else {
                    Vertex::PositionUv {
                        position: xyz.map(|v| v as i32 as f32 / 65536.),
                        uv: [word(12), word(16)].map(f32::from_bits),
                    }
                })
            }),
        )
    }

    pub fn upload(
        layout: Layout,
        vertices: impl ExactSizeIterator<Item = Result<Vertex, Error>>,
    ) -> Result<Self, Error> {
        let count = vertices.len();
        if !(1..=MAX_VERTICES).contains(&count) {
            return Err(Error::InvalidCall);
        }
        let bytes = count
            .checked_mul(layout.stride())
            .ok_or(Error::InvalidCall)?;
        let mut out = Vec::new();
        out.try_reserve_exact(bytes)
            .map_err(|_| Error::OutOfMemory)?;
        for v in vertices {
            if out.len() >= bytes {
                return Err(Error::InvalidCall);
            }
            match (layout, v?) {
                (Layout::PositionTextured, Vertex::PositionUv { position, uv }) => {
                    floats(&mut out, &position)?;
                    floats(&mut out, &uv)?;
                }
                (Layout::PositionColoredTextured, Vertex::ColoredUv { position, argb, uv }) => {
                    floats(&mut out, &position)?;
                    let [a, r, g, b] = argb.to_be_bytes();
                    out.extend_from_slice(&[r, g, b, a]);
                    floats(&mut out, &uv)?;
                }
                (Layout::PositionNormal, Vertex::Normal { position, normal }) => {
                    floats(&mut out, &position)?;
                    floats(&mut out, &normal)?;
                }
                (
                    Layout::PositionNormalColored,
                    Vertex::NormalColored {
                        position,
                        normal,
                        argb,
                    },
                ) => {
                    floats(&mut out, &position)?;
                    floats(&mut out, &normal)?;
                    let [a, r, g, b] = argb.to_be_bytes();
                    out.extend_from_slice(&[r, g, b, a]);
                }
                (Layout::PositionColored, Vertex::Colored { position, argb }) => {
                    floats(&mut out, &position)?;
                    let [a, r, g, b] = argb.to_be_bytes();
                    out.extend_from_slice(&[r, g, b, a]);
                }
                (
                    Layout::PositionNormalTextured,
                    Vertex::Textured {
                        position,
                        normal,
                        uv,
                    },
                ) => {
                    floats(&mut out, &position)?;
                    floats(&mut out, &normal)?;
                    floats(&mut out, &uv)?;
                }
                _ => return Err(Error::InvalidCall),
            }
        }
        if out.len() != bytes {
            return Err(Error::InvalidCall);
        }
        Ok(Self { layout, bytes: out })
    }
    pub fn vertices(&self) -> impl Iterator<Item = Vertex> + '_ {
        self.bytes.chunks_exact(self.layout.stride()).map(|v| {
            let component = |i: usize| f32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap());
            let position = std::array::from_fn(component);
            match self.layout {
                Layout::PositionTextured => Vertex::PositionUv {
                    position,
                    uv: [component(3), component(4)],
                },
                Layout::PositionColoredTextured => Vertex::ColoredUv {
                    position,
                    argb: u32::from_be_bytes([v[15], v[12], v[13], v[14]]),
                    uv: [component(4), component(5)],
                },
                Layout::PositionNormalColored => Vertex::NormalColored {
                    position,
                    normal: std::array::from_fn(|i| component(i + 3)),
                    argb: u32::from_be_bytes([v[27], v[24], v[25], v[26]]),
                },
                Layout::PositionNormal => Vertex::Normal {
                    position,
                    normal: std::array::from_fn(|i| component(i + 3)),
                },
                Layout::PositionColored => Vertex::Colored {
                    position,
                    argb: u32::from_be_bytes([v[15], v[12], v[13], v[14]]),
                },
                Layout::PositionNormalTextured => Vertex::Textured {
                    position,
                    normal: std::array::from_fn(|i| component(i + 3)),
                    uv: [component(6), component(7)],
                },
            }
        })
    }
    pub(crate) fn count(&self) -> u32 {
        (self.bytes.len() / self.layout.stride()) as u32
    }
    pub(crate) fn view(&self) -> VertexView<'_> {
        VertexView {
            flags: self.layout.flags(),
            bytes: &self.bytes,
        }
    }
}

pub(crate) struct VertexView<'a> {
    pub flags: u32,
    pub bytes: &'a [u8],
}

impl VertexView<'_> {
    pub(crate) fn reader(&self) -> impl GuestMemory + '_ {
        Reader(self.bytes)
    }
    pub(crate) fn configure(&self, ctx: &mut Context, texture: bool) -> Result<(), Error> {
        let textured = self.flags & TEX1 != 0;
        let colored = self.flags & DIFFUSE != 0;
        let normals = self.flags & NORMAL != 0;
        if (texture && !textured) || (ctx.lighting.enabled && colored) {
            return Err(Error::Unsupported);
        }
        let stride = xyz_stride(self.flags);
        ctx.set_vertex_pointer(3, GL_FLOAT, stride, BASE);
        ctx.set_client_state(GL_VERTEX_ARRAY, true);
        ctx.set_client_state(GL_COLOR_ARRAY, colored);
        ctx.set_client_state(
            pocket_gles::GL_NORMAL_ARRAY,
            ctx.lighting.enabled && normals,
        );
        if ctx.lighting.enabled && normals {
            ctx.set_normal_pointer(GL_FLOAT, stride, BASE + 12);
        }
        ctx.set_client_state(GL_TEXTURE_COORD_ARRAY, texture);
        if texture {
            ctx.set_texcoord_pointer(2, GL_FLOAT, stride, BASE + stride - 8);
        }
        if !colored {
            ctx.current_color = [1.; 4];
        } else {
            ctx.set_color_pointer(
                4,
                GL_UNSIGNED_BYTE,
                stride,
                BASE + if normals { 24 } else { 12 },
            );
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_xyz_and_float_uv_are_decoded_independently() {
        let words = [
            (-98304i32) as u32,
            0,
            65536,
            0.5f32.to_bits(),
            1f32.to_bits(),
        ];
        let mut bytes = words.map(u32::to_le_bytes).concat();
        let buffer = VertexBuffer::from_packed(0x101, &bytes).unwrap();
        assert_eq!(
            buffer.vertices().next(),
            Some(Vertex::PositionUv {
                position: [-1.5, 0., 1.],
                uv: [0.5, 1.]
            })
        );
        assert!(VertexBuffer::from_packed(0x101, &bytes[..19]).is_err());
        bytes[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(VertexBuffer::from_packed(0x101, &bytes).is_err());
    }
    #[test]
    fn format_size_counts_xyz_colors_normals_and_uv_sets() {
        for (flags, size) in [(0, 12), (0x100, 20), (0x108, 32), (0x40, 16), (0x4c8, 64)] {
            assert_eq!(format_size(flags), Ok(size));
        }
        for flags in [0x500, 0x800, u32::MAX] {
            assert_eq!(format_size(flags), Err(Error::Unsupported));
        }
    }
}
