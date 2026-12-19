//! D3DM lights are defined in world space and transformed by the view alone.
use super::{math, Device, Error};
use pocket_gles::matrix::transform;

pub const MAX_LIGHTS: usize = 8;

#[derive(serde::Serialize, serde::Deserialize, Default, Debug, Clone, Copy, PartialEq)]
pub struct Material {
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub sharpness: f32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Directional([f32; 3]),
    Point {
        position: [f32; 3],
        range: f32,
        attenuation: [f32; 3],
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub enabled: bool,
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    source: Source,
}
impl Default for Light {
    fn default() -> Self {
        Self {
            enabled: false,
            ambient: [0.; 4],
            diffuse: [1.; 4],
            specular: [0.; 4],
            source: Source::Directional([0., 0., 1.]),
        }
    }
}
impl Light {
    pub fn source(&self) -> Source {
        self.source
    }
    pub fn set_direction(&mut self, direction: [f32; 3]) -> Result<(), Error> {
        self.source = Source::Directional(math::unit(direction)?);
        Ok(())
    }

    pub fn set_point(
        &mut self,
        position: [f32; 3],
        range: f32,
        attenuation: [f32; 3],
    ) -> Result<(), Error> {
        if !position.into_iter().all(f32::is_finite)
            || !range.is_finite()
            || range < 0.
            || attenuation.iter().any(|k| !k.is_finite() || *k < 0.)
            || attenuation == [0.; 3]
        {
            return Err(Error::InvalidCall);
        }
        self.source = Source::Point {
            position,
            range,
            attenuation,
        };
        Ok(())
    }
}

pub fn rgba(argb: u32) -> [f32; 4] {
    let [a, r, g, b] = argb.to_be_bytes();
    [r, g, b, a].map(|v| f32::from(v) / 255.)
}

impl Device {
    fn viewer_direction(&self) -> [f32; 3] {
        // D3DM uses the object origin for camera-relative highlights. The
        // orthogonal viewer faces +Z, so the vector back to the eye is -Z.
        let orthogonal = [0., 0., -1.];
        if !self.local_viewer {
            return orthogonal;
        }
        let origin = transform(&self.world, [0., 0., 0., 1.]);
        let [x, y, z, _] = transform(&self.view, origin);
        math::unit([-x, -y, -z]).unwrap_or(orthogonal)
    }

    /// ProcessVertices and immediate draws use the same material and lights.
    pub fn vertex_lighting(&mut self) -> Result<&pocket_gles::lighting::LightingState, Error> {
        self.apply_lighting(false)?;
        Ok(&self.context.lighting)
    }

    pub(crate) fn apply_lighting(&mut self, textured: bool) -> Result<(), Error> {
        self.context.lighting.enabled = self.lighting;
        if !self.lighting {
            return Ok(());
        }
        let highlights = self.specular_enabled
            && self.lights.iter().any(|light| {
                light.enabled && (0..3).any(|i| light.specular[i] * self.material.specular[i] != 0.)
            });
        // D3DM adds specular after texturing. Modulating the highlight with
        // the base texture would change its color.
        if highlights && textured {
            return Err(Error::Unsupported);
        }
        let viewer = highlights.then(|| self.viewer_direction());
        let state = &mut self.context.lighting;
        state.viewer = viewer;
        state.shininess = self.material.sharpness;
        state.specular = if highlights {
            self.material.specular
        } else {
            [0.; 4]
        };
        state.model_ambient = rgba(self.ambient);
        state.ambient = self.material.ambient;
        state.diffuse = self.material.diffuse;
        for (light, target) in self.lights.iter().zip(&mut state.lights) {
            target.enabled = light.enabled;
            if light.enabled {
                target.ambient = light.ambient;
                target.diffuse = light.diffuse;
                target.specular = light.specular;
                match light.source {
                    // D3D specifies rays. GLES expects the vector toward the source.
                    Source::Directional([x, y, z]) => {
                        target.position = transform(&self.view, [-x, -y, -z, 0.]);
                        target.range = None;
                        target.attenuation = [1., 0., 0.];
                    }
                    Source::Point {
                        position: [x, y, z],
                        range,
                        attenuation,
                    } => {
                        target.position = transform(&self.view, [x, y, z, 1.]);
                        target.range = Some(range);
                        target.attenuation = attenuation;
                    }
                }
            }
        }
        Ok(())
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

    #[test]
    fn point_light_respects_distance_range_and_source_changes() {
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut d = Device::new((16, 16), gpu, 1).unwrap();
        assert_eq!(d.gpu_active(), gpu);
        d.cull = Cull::None;
        d.material.diffuse = rgba(0xffff0000);
        d.lights[0].enabled = true;
        // Each vertex is 1.25 units from the light after the world translation.
        // A view translation must move the source and the vertices together.
        d.world = math::translation([0., 0., 0.5]);
        d.view = math::translation([0., 0., 0.25]);
        let vertices = VertexBuffer::upload(
            Layout::PositionNormal,
            [[-0.75, 0., 0.], [0.75, 0., 0.], [0., 0.75, 0.]]
                .into_iter()
                .map(|position| {
                    Ok(Vertex::Normal {
                        position,
                        normal: [0., 0., -1.],
                    })
                }),
        )
        .unwrap();
        let draw = |d: &mut Device| {
            d.clear_target(0).unwrap();
            d.begin_scene().unwrap();
            d.draw(Primitive::TriangleList, &vertices, 0, 1).unwrap();
            d.end_scene().unwrap();
            d.present().unwrap();
            let pixels = d.frame().unwrap().2;
            let offset = 2 * (16 * 5 + 8);
            u16::from_le_bytes([pixels[offset], pixels[offset + 1]])
        };
        // cos(theta) = 0.8, denominator = 1 + 1 + 1.
        for (range, expected) in [(1.25, 8), (1.24, 0)] {
            d.lights[0]
                .set_point([0., 0., -0.5], range, [1., 0.8, 0.64])
                .unwrap();
            assert_eq!(draw(&mut d), expected << 11);
        }
        d.lights[0].set_direction([0., 0., 1.]).unwrap();
        assert_eq!(draw(&mut d), 0xf800);
    }

    #[test]
    fn ambient_and_highlights_follow_the_viewer_and_enable_state() {
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut d = Device::new((16, 16), gpu, 1).unwrap();
        assert_eq!(d.gpu_active(), gpu);
        assert!(!d.specular_enabled && d.local_viewer);
        d.cull = Cull::None;
        d.world = math::translation([0.5, 0., 0.375]);
        d.material.ambient = [0., 0., 1., 1.];
        d.material.specular = [1., 0., 0., 1.];
        d.material.sharpness = 4.;
        d.lights[0].enabled = true;
        d.lights[0].ambient = [0., 0., 1., 1.];
        d.lights[0].specular = [1.; 4];
        let vertices = VertexBuffer::upload(
            Layout::PositionNormal,
            [[-0.5, -0.5, 0.], [0.5, -0.5, 0.], [0., 0.5, 0.]]
                .into_iter()
                .map(|position| {
                    Ok(Vertex::Normal {
                        position,
                        normal: [0., 0., -1.],
                    })
                }),
        )
        .unwrap();
        let draw = |d: &mut Device| {
            d.clear_target(0).unwrap();
            d.begin_scene().unwrap();
            d.draw(Primitive::TriangleList, &vertices, 0, 1).unwrap();
            d.end_scene().unwrap();
            d.present().unwrap();
            let pixels = d.frame().unwrap().2;
            let offset = 2 * (16 * 8 + 12);
            u16::from_le_bytes([pixels[offset], pixels[offset + 1]])
        };
        assert_eq!(draw(&mut d), 0x001f);
        d.specular_enabled = true;
        // The local view vector is (-0.8, 0, -0.6). The fourth power of
        // the half-vector cosine is 0.64, or 20 in the five-bit red channel.
        assert_eq!(draw(&mut d), (20 << 11) | 31);
        d.local_viewer = false;
        assert_eq!(draw(&mut d), 0xf81f);
        d.specular_enabled = false;
        assert_eq!(draw(&mut d), 0x001f);
        d.lights[0].enabled = false;
        assert_eq!(draw(&mut d), 0);
    }
}
