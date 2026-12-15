//! Single-stage unlit texturing. Keep the guest binding stable across uploads.
use super::{Device, Error};
use pocket_gles::{
    GL_CLAMP_TO_EDGE, GL_LINEAR, GL_NEAREST, GL_REPEAT, GL_TEXTURE_2D, GL_TEXTURE_ENV_MODE,
    GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T,
};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct Sampler {
    pub linear_min: bool,
    pub linear_mag: bool,
    pub linear_mip: bool,
    pub clamp_u: bool,
    pub clamp_v: bool,
}

/// Single-level 2D DDS with explicit four-bit alpha. Reject cube maps,
/// volume textures and truncated blocks before allocating the output.
pub fn decode_dds(data: &[u8]) -> Result<(u32, u32, Vec<u8>), Error> {
    let header = data.get(..128).ok_or(Error::InvalidCall)?;
    let word = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    if &header[..4] != b"DDS "
        || word(4) != 124
        || word(76) != 32
        || word(108) & 0x1000 == 0
        || word(8) & 0x1007 != 0x1007
    {
        return Err(Error::InvalidCall);
    }
    if word(80) & 4 == 0
        || &header[84..88] != b"DXT3"
        || word(112) != 0
        || word(24) > 1
        || word(28) > 1
    {
        return Err(Error::Unsupported);
    }
    let (w, h) = (word(16), word(12));
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
        return Err(Error::InvalidCall);
    }
    let rgba = pocket_gles::texture::decode_compressed_to_rgba(
        &data[128..],
        w,
        h,
        pocket_gles::GL_COMPRESSED_RGBA_S3TC_DXT3_EXT,
    )
    .ok_or(Error::InvalidCall)?;
    Ok((w, h, rgba))
}

pub struct Texture {
    name: u32,
    bytes: usize,
}

impl Texture {
    /// Reserve the full mip chain even if filtering is enabled after upload.
    pub fn storage_bytes(mut width: u32, mut height: u32) -> Result<usize, Error> {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err(Error::InvalidCall);
        }
        let mut bytes = 0;
        loop {
            bytes += (width * height * 4) as usize;
            if width == 1 && height == 1 {
                return Ok(bytes);
            }
            width = (width / 2).max(1);
            height = (height / 2).max(1);
        }
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Device {
    pub fn upload_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<Texture, Error> {
        let bytes = Texture::storage_bytes(width, height)?;
        if (width * height * 4) as usize != rgba.len() {
            return Err(Error::InvalidCall);
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(rgba.len())
            .map_err(|_| Error::OutOfMemory)?;
        pixels.extend_from_slice(rgba);
        // Use the renderer's decoded storage directly. D3DM resources may have
        // non-power-of-two dimensions that a guest ES 1.x upload must reject.
        let ctx = &mut self.context;
        let name = *ctx.gen_textures(1).first().ok_or(Error::OutOfMemory)?;
        ctx.textures
            .entry(name)
            .or_default()
            .set_level(0, width, height, pixels);
        Ok(Texture { name, bytes })
    }
    pub fn bind_texture(&mut self, texture: Option<&Texture>) -> Result<(), Error> {
        let name = texture.map_or(0, |t| t.name);
        if name == self.bound_texture {
            return Ok(());
        }
        self.context.bind_texture(GL_TEXTURE_2D, name);
        self.context.set_capability(GL_TEXTURE_2D, name != 0);
        self.apply_sampler(name);
        self.check()?;
        self.bound_texture = name;
        Ok(())
    }
    pub fn sampler(&self) -> Sampler {
        self.sampler
    }
    pub fn set_sampler(&mut self, sampler: Sampler) -> Result<(), Error> {
        self.sampler = sampler;
        self.apply_sampler(self.bound_texture);
        self.check()
    }
    fn apply_sampler(&mut self, name: u32) {
        if name == 0 {
            return;
        }
        let s = self.sampler;
        let ctx = &mut self.context;
        let min = match (s.linear_min, s.linear_mip) {
            (false, false) => GL_NEAREST,
            (true, false) => GL_LINEAR,
            (false, true) => pocket_gles::GL_NEAREST_MIPMAP_LINEAR,
            (true, true) => pocket_gles::GL_LINEAR_MIPMAP_LINEAR,
        };
        if s.linear_mip {
            if let Some(texture) = ctx.textures.get_mut(&name).filter(|t| !t.generate_mipmap) {
                texture.generate_mipmap = true;
                texture.regenerate_mipmaps();
            }
        }
        for (param, value) in [
            (GL_TEXTURE_MIN_FILTER, min),
            (
                GL_TEXTURE_MAG_FILTER,
                if s.linear_mag { GL_LINEAR } else { GL_NEAREST },
            ),
            (
                GL_TEXTURE_WRAP_S,
                if s.clamp_u {
                    GL_CLAMP_TO_EDGE
                } else {
                    GL_REPEAT
                },
            ),
            (
                GL_TEXTURE_WRAP_T,
                if s.clamp_v {
                    GL_CLAMP_TO_EDGE
                } else {
                    GL_REPEAT
                },
            ),
        ] {
            ctx.tex_parameter(GL_TEXTURE_2D, param, value);
        }
    }

    pub fn select_texture_alpha(&mut self, texture: bool) -> Result<(), Error> {
        const COMBINE_ALPHA: u32 = 0x8572;
        const SOURCE0_ALPHA: u32 = 0x8588;
        const PREVIOUS: u32 = 0x8578;
        let ctx = &mut self.context;
        ctx.tex_env(COMBINE_ALPHA, pocket_gles::GL_REPLACE);
        ctx.tex_env(SOURCE0_ALPHA, if texture { 0x1702 } else { PREVIOUS });
        ctx.tex_env(GL_TEXTURE_ENV_MODE, pocket_gles::GL_COMBINE);
        self.check()
    }

    pub fn release_texture(&mut self, texture: Texture) {
        if self.bound_texture == texture.name {
            self.bound_texture = 0;
            self.context.set_capability(GL_TEXTURE_2D, false);
        }
        self.context.delete_textures(&[texture.name]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cull, Layout, Primitive, Vertex, VertexBuffer};

    #[test]
    fn dds_validates_layout_and_preserves_explicit_alpha() {
        let mut data = [0u8; 144];
        data[..4].copy_from_slice(b"DDS ");
        for (offset, word) in [
            (4, 124u32),
            (8, 0x1007),
            (12, 4),
            (16, 4),
            (76, 32),
            (80, 4),
            (108, 0x1000),
        ] {
            data[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        data[84..88].copy_from_slice(b"DXT3");
        data[128] = 0xf0;
        data[136..138].copy_from_slice(&0xf800u16.to_le_bytes());
        let (w, h, rgba) = decode_dds(&data).unwrap();
        assert_eq!((w, h), (4, 4));
        assert_eq!(&rgba[..8], &[255, 0, 0, 0, 255, 0, 0, 255]);
        assert!(decode_dds(&data[..143]).is_err());
        for (offset, value) in [(17, 17), (28, 2), (87, b'1'), (113, 2), (109, 0)] {
            let mut invalid = data;
            invalid[offset] = value;
            assert!(decode_dds(&invalid).is_err());
        }
    }

    #[test]
    fn alpha_rejection_blending_and_depth_writes_are_independent() {
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut d = Device::new((16, 16), gpu, 1).unwrap();
        assert_eq!(d.gpu_active(), gpu);
        d.cull = Cull::None;
        d.lighting = false;
        d.enable_depth_surface();
        d.select_texture_alpha(true).unwrap();
        d.set_alpha_test(true, 8, 7).unwrap();
        d.set_blend(true, 5, 6).unwrap();
        let rejected = d.upload_rgba(3, 2, &[255, 0, 0, 7].repeat(6)).unwrap();
        let translucent = d.upload_rgba(3, 2, &[255, 0, 0, 128].repeat(6)).unwrap();
        let opaque = d.upload_rgba(1, 1, &[0, 255, 0, 255]).unwrap();
        assert_eq!(translucent.bytes(), 28);
        for write in [true, false] {
            d.clear(Some(0xff0000ff), Some(1.)).unwrap();
            d.begin_scene().unwrap();
            d.bind_texture(Some(&rejected)).unwrap();
            d.draw(Primitive::TriangleStrip, &strip(0.25), 0, 2)
                .unwrap();
            d.set_depth_write(write);
            d.bind_texture(Some(&translucent)).unwrap();
            d.draw(Primitive::TriangleStrip, &strip(0.5), 0, 2).unwrap();
            d.set_depth_write(true);
            d.bind_texture(Some(&opaque)).unwrap();
            d.draw(Primitive::TriangleStrip, &strip(0.75), 0, 2)
                .unwrap();
            for pixel in corners(&mut d) {
                if write {
                    assert!((15..=16).contains(&(pixel >> 11)));
                    assert!((15..=16).contains(&(pixel & 31)));
                    assert_eq!(pixel & 0x07e0, 0);
                } else {
                    assert_eq!(pixel, 0x07e0);
                }
            }
        }
    }

    fn strip(z: f32) -> VertexBuffer {
        VertexBuffer::upload(
            Layout::PositionNormalTextured,
            [[0., 1.], [0., 0.], [1., 1.], [1., 0.]]
                .into_iter()
                .map(|[u, v]| {
                    Ok(Vertex::Textured {
                        position: [2. * u - 1., 1. - 2. * v, z],
                        normal: [0., 0., -1.],
                        uv: [u, v],
                    })
                }),
        )
        .unwrap()
    }

    fn corners(d: &mut Device) -> [u16; 4] {
        d.end_scene().unwrap();
        d.present().unwrap();
        let pixels = d.frame().unwrap().2;
        [(2, 2), (13, 2), (2, 13), (13, 13)].map(|(x, y)| {
            let i = 2 * (16 * y + x);
            u16::from_le_bytes([pixels[i], pixels[i + 1]])
        })
    }

    #[test]
    fn strip_preserves_uv_orientation_and_depth_across_texture_changes() {
        let mut d = Device::new((16, 16), false, 1).unwrap();
        d.cull = Cull::None;
        d.lighting = false;
        d.enable_depth_surface();
        d.clear(Some(0), Some(1.)).unwrap();
        let tex = d
            .upload_rgba(
                2,
                2,
                &[
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
                ],
            )
            .unwrap();
        d.bind_texture(Some(&tex)).unwrap();
        let white = d.upload_rgba(1, 1, &[255; 4]).unwrap();
        d.begin_scene().unwrap();
        d.draw(Primitive::TriangleStrip, &strip(0.3), 0, 2).unwrap();
        d.bind_texture(Some(&white)).unwrap();
        d.draw(Primitive::TriangleStrip, &strip(0.7), 0, 2).unwrap();
        assert_eq!(corners(&mut d), [0xf800, 0x07e0, 0x001f, 0xffe0]);
        d.clear(None, Some(1.)).unwrap();
        d.begin_scene().unwrap();
        d.draw(Primitive::TriangleStrip, &strip(0.7), 0, 2).unwrap();
        assert_eq!(corners(&mut d), [0xffff; 4]);
    }

    #[test]
    fn invalid_texture_depth_and_strip_inputs_are_rejected() {
        let mut d = Device::new((16, 16), false, 1).unwrap();
        assert!(d.upload_rgba(2, 2, &[0; 15]).is_err());
        assert!(d.upload_rgba(u32::MAX, 1, &[]).is_err());
        assert!(d.set_depth_test(true).is_err());
        assert!(d.clear(None, Some(1.)).is_err());
        d.enable_depth_surface();
        assert!(d.clear(Some(0), Some(f32::NAN)).is_err());
        d.begin_scene().unwrap();
        d.lighting = false;
        let v = strip(0.5);
        for n in [0, 3, u32::MAX] {
            assert_eq!(
                d.draw(Primitive::TriangleStrip, &v, 0, n),
                Err(Error::InvalidCall)
            );
        }
    }
}
