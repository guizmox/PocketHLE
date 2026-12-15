//! Single-stage unlit texturing. Keep the guest binding stable across uploads.
use super::{Device, Error};
use pocket_gles::{
    GL_MODULATE, GL_NEAREST, GL_RGBA, GL_TEXTURE_2D, GL_TEXTURE_ENV_MODE, GL_TEXTURE_MAG_FILTER,
    GL_TEXTURE_MIN_FILTER, GL_UNSIGNED_BYTE,
};

pub struct Texture {
    name: u32,
    bytes: usize,
}

impl Texture {
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Device {
    pub fn upload_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<Texture, Error> {
        if !(1..=4096).contains(&width)
            || !(1..=4096).contains(&height)
            || (width as usize)
                .checked_mul(height as usize)
                .and_then(|n| n.checked_mul(4))
                != Some(rgba.len())
        {
            return Err(Error::InvalidCall);
        }
        let ctx = &mut self.context;
        let previous = self.bound_texture;
        let name = *ctx.gen_textures(1).first().ok_or(Error::OutOfMemory)?;
        ctx.bind_texture(GL_TEXTURE_2D, name);
        ctx.tex_image_2d(
            GL_TEXTURE_2D,
            0,
            width,
            height,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            rgba,
        );
        for param in [GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER] {
            ctx.tex_parameter(GL_TEXTURE_2D, param, GL_NEAREST);
        }
        ctx.bind_texture(GL_TEXTURE_2D, previous);
        if let Err(e) = self.check() {
            self.context.delete_textures(&[name]);
            return Err(e);
        }
        Ok(Texture {
            name,
            bytes: rgba.len(),
        })
    }
    pub fn bind_texture(&mut self, texture: Option<&Texture>) -> Result<(), Error> {
        let name = texture.map_or(0, |t| t.name);
        if name == self.bound_texture {
            return Ok(());
        }
        self.context.bind_texture(GL_TEXTURE_2D, name);
        self.context.set_capability(GL_TEXTURE_2D, name != 0);
        self.context.tex_env(GL_TEXTURE_ENV_MODE, GL_MODULATE);
        self.check()?;
        self.bound_texture = name;
        Ok(())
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
