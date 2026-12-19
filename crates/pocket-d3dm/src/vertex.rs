//! Convert managed vertex data once at upload. All layouts use little-endian floats.
use crate::Error;
use pocket_gles::{
    context::{Context, GuestMemory},
    GL_COLOR_ARRAY, GL_FLOAT, GL_TEXTURE_COORD_ARRAY, GL_UNSIGNED_BYTE, GL_VERTEX_ARRAY,
};

/// Internal layout for the four clip-space components supplied by native D3DM.
pub const HOMOGENEOUS: u32 = 1 << 31;
const BASE: u32 = 16;
pub const MAX_VERTICES: usize = 65536;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
pub(super) const TEXTURE_COUNT: u32 = 0x700;
pub(super) const TEX1: u32 = 1 << 8;

pub fn format_size(flags: u32) -> Result<u32, Error> {
    if flags == 0x101 {
        return Ok(20);
    }
    let sets = (flags & TEXTURE_COUNT) >> 8;
    if flags & !(NORMAL | DIFFUSE | SPECULAR | TEXTURE_COUNT) != 0
        || sets as usize > crate::MAX_STAGES
    {
        return Err(Error::Unsupported);
    }
    Ok(xyz_stride(flags))
}
// Packed 16.16 XYZ is converted once, before CPU or video storage.
fn stored_flags(flags: u32) -> u32 {
    if flags == 0x101 {
        TEX1
    } else {
        flags
    }
}
fn xyz_stride(flags: u32) -> u32 {
    let sets = (flags & TEXTURE_COUNT) >> 8;
    let colors = (flags & (DIFFUSE | SPECULAR)).count_ones();
    let normal = if flags & NORMAL != 0 { 12 } else { 0 };
    12 + u32::from(flags & HOMOGENEOUS != 0) * 4 + normal + 4 * colors + 8 * sets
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

#[derive(serde::Serialize, serde::Deserialize)]
pub struct VertexBuffer {
    #[serde(skip)]
    video: Option<pocket_gles::gpu::VideoBuffer>,
    flags: u32,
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

impl crate::Device {
    /// Reserve native storage now, but expose no drawable vertices until upload.
    pub fn reserve_vertices(&mut self, flags: u32, count: usize) -> Result<VertexBuffer, Error> {
        if !(1..=MAX_VERTICES).contains(&count) {
            return Err(Error::InvalidCall);
        }
        let size = count
            .checked_mul(VertexBuffer::packed_stride(flags)? as usize)
            .ok_or(Error::InvalidCall)?;
        let video = self
            .context
            .reserve_vertices(size)
            .map_err(|_| Error::Renderer)?;
        Ok(VertexBuffer {
            flags: stored_flags(flags),
            bytes: Vec::new(),
            video: Some(video),
        })
    }

    pub fn commit_vertices(
        &mut self,
        slot: &mut Option<VertexBuffer>,
        mut data: VertexBuffer,
    ) -> Result<(), Error> {
        if data.video.is_some() {
            return Err(Error::InvalidCall);
        }
        if let Some(old) = slot.as_mut() {
            if let Some(video) = &old.video {
                if old.flags != data.flags {
                    return Err(Error::InvalidCall);
                }
                self.context
                    .upload_vertices(video, &data.bytes)
                    .map_err(|_| Error::Renderer)?;
                data.video = old.video.take();
            }
        }
        *slot = Some(data);
        Ok(())
    }
}

impl VertexBuffer {
    pub fn packed_stride(flags: u32) -> Result<u32, Error> {
        if flags & SPECULAR != 0 {
            return Err(Error::Unsupported);
        }
        if flags & HOMOGENEOUS != 0 {
            if flags & !(HOMOGENEOUS | DIFFUSE | TEXTURE_COUNT) != 0 {
                return Err(Error::Unsupported);
            }
            return Ok(format_size(flags & !HOMOGENEOUS)? + 4);
        }
        format_size(flags)
    }

    /// Convert a complete raw upload in place. Only 0x101 uses 16.16 XYZ;
    /// its texture coordinates, like those of float layouts, are floats.
    pub fn from_packed(flags: u32, mut bytes: Vec<u8>) -> Result<Self, Error> {
        let stride = Self::packed_stride(flags)? as usize;
        if !bytes.len().is_multiple_of(stride)
            || !(1..=MAX_VERTICES).contains(&(bytes.len() / stride))
        {
            return Err(Error::InvalidCall);
        }
        let color = (flags & DIFFUSE != 0).then_some(if flags & NORMAL != 0 {
            6
        } else if flags & HOMOGENEOUS != 0 {
            4
        } else {
            3
        });
        for row in bytes.chunks_exact_mut(stride) {
            for (i, component) in row.chunks_exact_mut(4).enumerate() {
                if Some(i) == color {
                    // Little-endian ARGB to the renderer's RGBA byte order.
                    component.swap(0, 2);
                } else if flags == 0x101 && i < 3 {
                    let fixed = i32::from_le_bytes(component.try_into().unwrap());
                    component.copy_from_slice(&(fixed as f32 / 65536.).to_le_bytes());
                } else if !f32::from_le_bytes(component.try_into().unwrap()).is_finite() {
                    return Err(Error::InvalidCall);
                }
            }
        }
        Ok(Self {
            video: None,
            flags: stored_flags(flags),
            bytes,
        })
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
        Ok(Self {
            video: None,
            flags: layout.flags(),
            bytes: out,
        })
    }
    /// Only typed managed buffers can be read back as CustomVertex arrays.
    pub fn vertices(&self, layout: Layout) -> Result<impl Iterator<Item = Vertex> + '_, Error> {
        if layout.flags() != self.flags {
            return Err(Error::InvalidCall);
        }
        Ok(self.bytes.chunks_exact(layout.stride()).map(move |v| {
            let component = |i: usize| f32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap());
            let position = std::array::from_fn(component);
            match layout {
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
        }))
    }
    pub(crate) fn count(&self) -> u32 {
        (self.bytes.len() / xyz_stride(self.flags) as usize) as u32
    }
    pub(crate) fn view(&self) -> VertexView<'_> {
        VertexView {
            video: self.video.as_ref(),
            flags: self.flags,
            bytes: &self.bytes,
        }
    }
}

pub(crate) struct VertexView<'a> {
    pub video: Option<&'a pocket_gles::gpu::VideoBuffer>,
    pub flags: u32,
    pub bytes: &'a [u8],
}

impl VertexView<'_> {
    pub(crate) fn reader(&self) -> impl GuestMemory + '_ {
        Reader(self.bytes, self.video)
    }
    pub(crate) fn configure(
        &self,
        ctx: &mut Context,
        stages: &[crate::TextureStage],
    ) -> Result<(), Error> {
        let sets = (self.flags & TEXTURE_COUNT) >> 8;
        let colored = self.flags & DIFFUSE != 0;
        let normals = self.flags & NORMAL != 0;
        if stages.iter().any(|s| s.coordinate >= sets as usize) || (ctx.lighting.enabled && colored)
        {
            return Err(Error::Unsupported);
        }
        let stride = xyz_stride(self.flags);
        let position = if self.flags & HOMOGENEOUS != 0 { 4 } else { 3 };
        ctx.set_vertex_pointer(position, GL_FLOAT, stride, BASE);
        ctx.set_client_state(GL_VERTEX_ARRAY, true);
        ctx.set_client_state(GL_COLOR_ARRAY, colored);
        ctx.set_client_state(
            pocket_gles::GL_NORMAL_ARRAY,
            ctx.lighting.enabled && normals,
        );
        if ctx.lighting.enabled && normals {
            ctx.set_normal_pointer(GL_FLOAT, stride, BASE + 12);
        }
        let uv_base = BASE + stride - 8 * sets;
        for index in 0..crate::MAX_STAGES {
            ctx.set_client_active_texture(index as u32);
            ctx.set_client_state(GL_TEXTURE_COORD_ARRAY, index < stages.len());
            if let Some(stage) = stages.get(index) {
                ctx.set_texcoord_pointer(
                    2,
                    GL_FLOAT,
                    stride,
                    uv_base + 8 * stage.coordinate as u32,
                );
            }
        }
        ctx.set_client_active_texture(0);
        if !colored {
            ctx.current_color = [1.; 4];
        } else {
            ctx.set_color_pointer(
                4,
                GL_UNSIGNED_BYTE,
                stride,
                BASE + if normals { 24 } else { position * 4 },
            );
        }
        Ok(())
    }
}
struct Reader<'a>(&'a [u8], Option<&'a pocket_gles::gpu::VideoBuffer>);
impl GuestMemory for Reader<'_> {
    fn vertex_store(&self) -> Option<(u32, &pocket_gles::gpu::VideoBuffer)> {
        self.1.map(|video| (BASE, video))
    }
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

impl crate::Device {
    pub fn restore_vertices(
        &mut self,
        slot: &mut Option<VertexBuffer>,
        flags: u32,
        count: usize,
        video: bool,
    ) -> Result<(), Error> {
        let Some(mut buffer) = slot.take() else {
            return if video {
                Err(Error::InvalidCall)
            } else {
                Ok(())
            };
        };
        if !(1..=MAX_VERTICES).contains(&count) {
            return Err(Error::InvalidCall);
        }
        let expected = VertexBuffer::packed_stride(flags)? as usize * count;
        let flags = stored_flags(flags);
        // Older checkpoints omitted W for pre-transformed vertices (always 1).
        if flags & HOMOGENEOUS != 0 && buffer.flags == flags & !HOMOGENEOUS {
            if !buffer.bytes.is_empty() {
                let old_stride = xyz_stride(buffer.flags) as usize;
                if buffer.bytes.len() != old_stride * count {
                    return Err(Error::InvalidCall);
                }
                let mut expanded = Vec::new();
                expanded
                    .try_reserve_exact(expected)
                    .map_err(|_| Error::OutOfMemory)?;
                for row in buffer.bytes.chunks_exact(old_stride) {
                    expanded.extend_from_slice(&row[..12]);
                    expanded.extend_from_slice(&1f32.to_le_bytes());
                    expanded.extend_from_slice(&row[12..]);
                }
                buffer.bytes = expanded;
            }
            buffer.flags = flags;
        }
        if buffer.flags != flags
            || (buffer.bytes.len() != expected && !(video && buffer.bytes.is_empty()))
        {
            return Err(Error::InvalidCall);
        }
        if video {
            *slot = Some(self.reserve_vertices(flags, count)?);
        }
        if !buffer.bytes.is_empty() {
            self.commit_vertices(slot, buffer)?;
        }
        Ok(())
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
        let buffer = VertexBuffer::from_packed(0x101, bytes.clone()).unwrap();
        assert_eq!(
            buffer.vertices(Layout::PositionTextured).unwrap().next(),
            Some(Vertex::PositionUv {
                position: [-1.5, 0., 1.],
                uv: [0.5, 1.]
            })
        );
        let mut dev = crate::Device::new((8, 8), false, 1).unwrap();
        let mut restored = Some(buffer);
        dev.restore_vertices(&mut restored, 0x101, 1, false)
            .unwrap();
        assert_eq!(restored.unwrap().flags, TEX1);
        assert!(VertexBuffer::from_packed(0x101, bytes[..19].to_vec()).is_err());
        bytes[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(VertexBuffer::from_packed(0x101, bytes).is_err());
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
