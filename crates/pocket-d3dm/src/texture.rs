//! Texture resources and sampling. Keep the guest binding stable across uploads.
use super::{Device, Error};
use pocket_gles::{
    GL_CLAMP_TO_EDGE, GL_LINEAR, GL_NEAREST, GL_REPEAT, GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER,
    GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T,
};

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, Copy, PartialEq, Eq)]
pub struct Sampler {
    pub linear_min: bool,
    pub linear_mag: bool,
    pub linear_mip: bool,
    pub point_mip: bool,
    pub clamp_u: bool,
    pub clamp_v: bool,
}

/// 2D DDS with a DXT1–5 mip chain. Reject cube maps,
/// volume textures and truncated blocks before allocating the output.
pub fn dds_dimensions(data: &[u8]) -> Result<(u32, u32), Error> {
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
        || &header[84..87] != b"DXT"
        || !(b'1'..=b'5').contains(&header[87])
        || word(112) != 0
        || word(24) > 1
    {
        return Err(Error::Unsupported);
    }
    let (w, h) = (word(16), word(12));
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
        return Err(Error::InvalidCall);
    }
    let count = word(28).max(1);
    let bytes = crate::format::bytes(u32::from(header[87] - b'1') + 16, (w, h), count)?;
    if data.len() - 128 < bytes as usize {
        return Err(Error::InvalidCall);
    }
    Ok((w, h))
}

fn dds_level(data: &[u8], size: (u32, u32), n: u32) -> Result<Vec<u8>, Error> {
    let fmt = u32::from(data[87] - b'1') + 16;
    let l = crate::format::level(fmt, size, n)?;
    let start = 128 + l.offset as usize;
    crate::format::decode(
        fmt,
        (l.width, l.height),
        data[start..start + l.len as usize].to_vec(),
        None,
    )
}
pub fn decode_dds(data: &[u8]) -> Result<(u32, u32, Vec<u8>), Error> {
    let size = dds_dimensions(data)?;
    Ok((size.0, size.1, dds_level(data, size, 0)?))
}

impl Device {
    pub fn upload_dds(&mut self, data: &[u8]) -> Result<Texture, Error> {
        let size = dds_dimensions(data)?;
        let count = u32::from_le_bytes(data[28..32].try_into().unwrap()).max(1);
        let levels = (0..count)
            .map(|i| dds_level(data, size, i))
            .collect::<Result<_, _>>()?;
        self.upload_levels(size.0, size.1, levels)
    }
    pub fn texture_levels(&self, t: &Texture) -> Result<u32, Error> {
        self.texture_lod(t)?;
        Ok(self.context.textures[&t.name].mipmaps.len() as u32 + 1)
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct Texture {
    // GLES names are local to the creating context and can be reused after teardown.
    #[serde(skip)]
    pub(super) owner: std::sync::Arc<()>,
    pub(super) name: u32,
    bytes: usize,
}

impl Texture {
    /// Reserve the full mip chain even if filtering is enabled after upload.
    pub fn storage_bytes(width: u32, height: u32) -> Result<usize, Error> {
        Ok(crate::format::bytes(2, (width, height), 0)? as usize)
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Device {
    pub fn preload_texture(&mut self, t: &Texture) -> Result<(), Error> {
        if !self.owns_texture(t) {
            return Err(Error::InvalidCall);
        }
        self.context
            .preload_texture(t.name)
            .map_err(|_| Error::Renderer)
    }
    pub fn texture_lod(&self, t: &Texture) -> Result<u32, Error> {
        if !self.owns_texture(t) {
            return Err(Error::InvalidCall);
        }
        self.context
            .textures
            .get(&t.name)
            .map(|i| i.base_level)
            .ok_or(Error::InvalidCall)
    }
    pub fn set_texture_lod(&mut self, t: &Texture, lod: u32) -> Result<u32, Error> {
        let old = self.texture_lod(t)?;
        let image = self
            .context
            .textures
            .get_mut(&t.name)
            .ok_or(Error::InvalidCall)?;
        let new = lod.min(image.max_level).min(image.mipmaps.len() as u32);
        if new != old {
            image.base_level = new;
            image.revision = image.revision.wrapping_add(1);
        }
        Ok(old)
    }
    pub(super) fn owns_texture(&self, texture: &Texture) -> bool {
        std::sync::Arc::ptr_eq(&texture.owner, &self.texture_owner)
    }

    /// Transfer decoded pixels without retaining another copy during replacement.
    pub fn upload_rgba(
        &mut self,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    ) -> Result<Texture, Error> {
        let bytes = Texture::storage_bytes(width, height)?;
        if (width * height * 4) as usize != pixels.len() {
            return Err(Error::InvalidCall);
        }
        // Use the renderer's decoded storage directly. D3DM resources may have
        // non-power-of-two dimensions that a guest ES 1.x upload must reject.
        let ctx = &mut self.context;
        let name = *ctx.gen_textures(1).first().ok_or(Error::OutOfMemory)?;
        ctx.textures
            .entry(name)
            .or_default()
            .set_level(0, width, height, pixels);
        Ok(Texture {
            owner: self.texture_owner.clone(),
            name,
            bytes,
        })
    }
    pub fn bind_texture(&mut self, index: usize, texture: Option<&Texture>) -> Result<(), Error> {
        if texture.is_some_and(|t| !self.owns_texture(t)) {
            return Err(Error::InvalidCall);
        }
        let name = self.bound.get_mut(index).ok_or(Error::InvalidCall)?;
        *name = texture.map_or(0, |t| t.name);
        Ok(())
    }

    pub(crate) fn apply_sampler(&mut self, name: u32, s: Sampler) {
        let ctx = &mut self.context;
        let min = if s.point_mip {
            if s.linear_min {
                pocket_gles::GL_LINEAR_MIPMAP_NEAREST
            } else {
                pocket_gles::GL_NEAREST_MIPMAP_NEAREST
            }
        } else {
            match (s.linear_min, s.linear_mip) {
                (false, false) => GL_NEAREST,
                (true, false) => GL_LINEAR,
                (false, true) => pocket_gles::GL_NEAREST_MIPMAP_LINEAR,
                (true, true) => pocket_gles::GL_LINEAR_MIPMAP_LINEAR,
            }
        };
        if s.linear_mip || s.point_mip {
            if let Some(texture) = ctx
                .textures
                .get_mut(&name)
                .filter(|t| !t.generate_mipmap && t.mipmaps.is_empty() && t.max_level != 0)
            {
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

    /// Return a foreign texture intact so its owner can still release it.
    pub fn release_texture(&mut self, texture: Texture) -> Result<(), Texture> {
        if !self.owns_texture(&texture) {
            return Err(texture);
        }
        for name in &mut self.bound {
            if *name == texture.name {
                *name = 0;
            }
        }
        self.context.delete_textures(&[texture.name]);
        Ok(())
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
        for (offset, value) in [(17, 17), (28, 2), (87, b'6'), (113, 2), (109, 0)] {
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
        d.set_alpha_test(true, 8, 7).unwrap();
        d.set_blend(true, 5, 6).unwrap();
        let rejected = d.upload_rgba(3, 2, [255, 0, 0, 7].repeat(6)).unwrap();
        let translucent = d.upload_rgba(3, 2, [255, 0, 0, 128].repeat(6)).unwrap();
        let opaque = d.upload_rgba(1, 1, vec![0, 255, 0, 255]).unwrap();
        assert_eq!(translucent.bytes(), 28);
        for write in [true, false] {
            d.clear(Some(0xff0000ff), Some(1.)).unwrap();
            d.begin_scene().unwrap();
            d.bind_texture(0, Some(&rejected)).unwrap();
            d.draw(Primitive::TriangleStrip, &strip(0.25), 0, 2)
                .unwrap();
            d.set_depth_write(write);
            d.bind_texture(0, Some(&translucent)).unwrap();
            d.draw(Primitive::TriangleStrip, &strip(0.5), 0, 2).unwrap();
            d.set_depth_write(true);
            d.bind_texture(0, Some(&opaque)).unwrap();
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
    #[ignore = "requires a working EGL context"]
    fn lost_gpu_requires_full_clear_and_preserves_bound_texture() {
        let probe = crate::probe_renderer(true, 1);
        let mut d = Device::new((16, 16), true, 1).unwrap();
        assert!(d.gpu_active());
        assert_eq!(d.renderer_name(), probe.name);
        assert_eq!(d.renderer_info().acceleration, probe.acceleration);
        d.cull = Cull::None;
        d.lighting = false;
        d.enable_depth_surface();
        let red = d.upload_rgba(1, 1, vec![255, 0, 0, 255]).unwrap();
        d.bind_texture(0, Some(&red)).unwrap();
        d.clear(Some(0xff00ff00), Some(1.)).unwrap();
        d.present().unwrap();
        let previous = d.frame().unwrap().2.to_vec();

        d.context.release_gpu();
        assert_eq!(
            d.renderer_info().acceleration,
            pocket_gles::Acceleration::default()
        );
        assert_eq!(d.clear_target(0), Err(Error::Renderer));
        assert_eq!(d.clear(None, Some(1.)), Err(Error::Renderer));
        assert_eq!(d.present(), Err(Error::Renderer));
        assert_eq!(d.frame().unwrap(), (1, (16, 16), previous.as_slice()));

        d.clear(Some(0), Some(1.)).unwrap();
        assert!(!d.context.gpu_requested());
        assert_eq!(d.renderer_name(), crate::probe_renderer_name(false, 1));
        assert_eq!(
            d.renderer_info().acceleration,
            pocket_gles::Acceleration::default()
        );
        d.begin_scene().unwrap();
        d.draw(Primitive::TriangleStrip, &strip(0.5), 0, 2).unwrap();
        assert_eq!(corners(&mut d), [0xf800; 4]);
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
                vec![
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
                ],
            )
            .unwrap();
        d.bind_texture(0, Some(&tex)).unwrap();
        let white = d.upload_rgba(1, 1, vec![255; 4]).unwrap();
        d.begin_scene().unwrap();
        d.draw(Primitive::TriangleStrip, &strip(0.3), 0, 2).unwrap();
        d.bind_texture(0, Some(&white)).unwrap();
        d.draw(Primitive::TriangleStrip, &strip(0.7), 0, 2).unwrap();
        assert_eq!(corners(&mut d), [0xf800, 0x07e0, 0x001f, 0xffe0]);
        d.clear(None, Some(1.)).unwrap();
        d.begin_scene().unwrap();
        d.draw(Primitive::TriangleStrip, &strip(0.7), 0, 2).unwrap();
        assert_eq!(corners(&mut d), [0xffff; 4]);
    }

    #[test]
    fn reset_keeps_implicit_and_explicit_mip_chains_distinct() {
        let mut src = Device::new((8, 8), false, 1).unwrap();
        let mut dst = Device::new((8, 8), false, 1).unwrap();
        let implicit = src.upload_rgba(4, 4, vec![255; 64]).unwrap();
        let explicit = src.upload_levels(4, 4, vec![vec![255; 64]]).unwrap();
        for (original, count) in [(&implicit, 3), (&explicit, 1)] {
            let copy = src.copy_texture(original, &mut dst).unwrap();
            dst.bind_texture(0, Some(&copy)).unwrap();
            dst.stages[0].sampler.point_mip = true;
            dst.max_mip[0] = 9;
            dst.apply_stages(1);
            assert_eq!(dst.texture_levels(&copy), Ok(count));
            dst.set_texture_lod(&copy, 1).unwrap();
            dst.apply_stages(1);
            assert_eq!(
                dst.context.textures[&copy.name].min_lod,
                count.saturating_sub(2) as f32
            );
        }
    }

    #[test]
    fn invalid_texture_depth_and_strip_inputs_are_rejected() {
        let mut d = Device::new((16, 16), false, 1).unwrap();
        assert!(d.upload_rgba(2, 2, vec![0; 15]).is_err());
        assert!(d.upload_rgba(u32::MAX, 1, vec![]).is_err());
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
    #[test]
    fn foreign_texture_cannot_alias_a_local_name() {
        let mut a = Device::new((8, 8), false, 1).unwrap();
        let mut b = Device::new((8, 8), false, 1).unwrap();
        let x = a.upload_rgba(1, 1, vec![255, 0, 0, 255]).unwrap();
        let y = b.upload_rgba(1, 1, vec![0, 255, 0, 255]).unwrap();
        assert_eq!(x.name, y.name);
        b.bind_texture(0, Some(&y)).unwrap();
        assert_eq!(b.bind_texture(0, Some(&x)), Err(Error::InvalidCall));
        let x = b.release_texture(x).unwrap_err();
        assert!(b.context.textures.contains_key(&y.name));
        assert_eq!(b.bound[0], y.name);
        a.release_texture(x).unwrap();
        drop(b);
        let mut c = Device::new((8, 8), false, 1).unwrap();
        assert_eq!(c.bind_texture(0, Some(&y)), Err(Error::InvalidCall));
    }

    #[test]
    fn alpha_comparisons_select_the_expected_pixels() {
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut d = Device::new((16, 16), gpu, 1).unwrap();
        assert_eq!(d.gpu_active(), gpu);
        d.cull = Cull::None;
        d.lighting = false;
        let vertices = strip(0.5);
        // Alpha below, equal to and above the reference.
        for (alpha, reference, passes) in [
            (0, 128, [false, true, false, true, false, true, false, true]),
            (
                255,
                255,
                [false, false, true, true, false, false, true, true],
            ),
            (
                255,
                128,
                [false, false, false, false, true, true, true, true],
            ),
        ] {
            let tex = d.upload_rgba(1, 1, vec![255, 0, 0, alpha]).unwrap();
            d.bind_texture(0, Some(&tex)).unwrap();
            for (index, pass) in passes.into_iter().enumerate() {
                d.set_alpha_test(true, reference, index as u32 + 1).unwrap();
                d.clear(Some(0xff0000ff), None).unwrap();
                d.begin_scene().unwrap();
                d.draw(Primitive::TriangleStrip, &vertices, 0, 2).unwrap();
                assert_eq!(
                    corners(&mut d),
                    [if pass { 0xf800 } else { 0x001f }; 4],
                    "alpha {alpha}, reference {reference}, comparison {}",
                    index + 1
                );
            }
            d.release_texture(tex).unwrap();
        }
    }
}
