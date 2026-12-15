//! D3DM stores light directions in world space, independently of object transforms.
use super::{math, Device, Error};
use pocket_gles::matrix::transform;

pub const MAX_LIGHTS: usize = 8;

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Material {
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub sharpness: f32,
}

#[derive(Clone, Copy)]
pub struct DirectionalLight {
    pub enabled: bool,
    pub diffuse: u32,
    direction: [f32; 3],
}
impl Default for DirectionalLight {
    fn default() -> Self {
        Self {
            enabled: false,
            diffuse: 0xffffffff,
            direction: [0., 0., 1.],
        }
    }
}
impl DirectionalLight {
    pub fn set_direction(&mut self, direction: [f32; 3]) -> Result<(), Error> {
        self.direction = math::unit(direction)?;
        Ok(())
    }
}

pub fn rgba(argb: u32) -> [f32; 4] {
    let [a, r, g, b] = argb.to_be_bytes();
    [r, g, b, a].map(|v| f32::from(v) / 255.)
}

impl Device {
    pub(crate) fn apply_lighting(&mut self) {
        let state = &mut self.context.lighting;
        state.enabled = self.lighting;
        if !self.lighting {
            return;
        }
        state.model_ambient = rgba(self.ambient);
        state.ambient = self.material.ambient;
        state.diffuse = self.material.diffuse;
        for (light, target) in self.lights.iter().zip(&mut state.lights) {
            target.enabled = light.enabled;
            if light.enabled {
                target.diffuse = rgba(light.diffuse);
                // D3D specifies the ray direction. GLES uses the vector toward the source.
                let [x, y, z] = light.direction;
                target.position = transform(&self.view, [-x, -y, -z, 0.]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cull, Layout, Primitive, Vertex, VertexBuffer};
    #[test]
    fn directional_light_tracks_world_normals_and_keeps_ambient_in_shadow() {
        let mut d = Device::new((16, 16), false, 1).unwrap();
        d.cull = Cull::None;
        d.material = Material {
            ambient: rgba(0xffffffff),
            diffuse: rgba(0xffff0000),
            ..Material::default()
        };
        d.ambient = 0xff0000ff;
        d.lights[0].enabled = true;
        d.lights[0].set_direction([0., 0., 3.]).unwrap();
        assert!(d.lights[0].set_direction([0.; 3]).is_err());
        let b = VertexBuffer::upload(
            Layout::PositionNormal,
            [[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]]
                .into_iter()
                .map(|position| {
                    Ok(Vertex::Normal {
                        position,
                        normal: [0., 0., -1.],
                    })
                }),
        )
        .unwrap();
        for (world, view, expected) in [
            (0., 0., 0xf81f),
            (0., 0.3, 0xf81f),
            (std::f32::consts::PI, 0., 0x001f),
        ] {
            d.world = math::rotation_y(world);
            d.view = math::rotation_y(view);
            d.view[14] = 0.5;
            d.clear_target(0).unwrap();
            d.begin_scene().unwrap();
            d.draw(Primitive::TriangleList, &b, 0, 1).unwrap();
            d.end_scene().unwrap();
            d.present().unwrap();
            let p = d.frame().unwrap().2;
            assert_eq!(u16::from_le_bytes([p[272], p[273]]), expected);
        }
    }
}
