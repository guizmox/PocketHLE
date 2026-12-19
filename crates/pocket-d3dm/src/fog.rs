//! D3DM chooses one fog stage per draw. Table fog takes precedence.
use super::{rgba, Error};
use pocket_gles::raster::{FogMode as Curve, FogSource, PipelineState};

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FogMode {
    #[default]
    None = 0,
    Exp = 1,
    Exp2 = 2,
    Linear = 3,
}

impl TryFrom<i32> for FogMode {
    type Error = Error;
    fn try_from(value: i32) -> Result<Self, Error> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::Exp),
            2 => Ok(Self::Exp2),
            3 => Ok(Self::Linear),
            _ => Err(Error::InvalidCall),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Fog {
    pub enabled: bool,
    pub range: bool,
    pub color: u32,
    pub vertex: FogMode,
    pub table: FogMode,
    pub start: f32,
    pub end: f32,
    pub density: f32,
}

impl Default for Fog {
    fn default() -> Self {
        Self {
            enabled: false,
            range: false,
            color: 0,
            vertex: FogMode::None,
            table: FogMode::None,
            start: 0.,
            end: 1.,
            density: 1.,
        }
    }
}

impl Fog {
    pub fn validate(self) -> Result<(), Error> {
        if !self.start.is_finite() || !self.end.is_finite() || !(0.0..=1.0).contains(&self.density)
        {
            return Err(Error::InvalidCall);
        }
        Ok(())
    }

    pub(super) fn apply(self, state: &mut PipelineState) -> Result<(), Error> {
        self.validate()?;
        let (mode, source) = if self.table != FogMode::None {
            (self.table, FogSource::WindowDepth)
        } else if self.range {
            (self.vertex, FogSource::VertexRange)
        } else {
            (self.vertex, FogSource::VertexDepth)
        };
        state.fog = self.enabled && mode != FogMode::None;
        state.fog_source = if state.fog {
            source
        } else {
            FogSource::EyeDepth
        };
        state.fog_mode = match mode {
            FogMode::None => return Ok(()),
            FogMode::Exp => Curve::Exp,
            FogMode::Exp2 => Curve::Exp2,
            FogMode::Linear => Curve::Linear,
        };
        state.fog_color = rgba(self.color);
        state.fog_start = self.start;
        state.fog_end = self.end;
        state.fog_density = self.density;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cull, Device, Layout, Primitive, Vertex, VertexBuffer};

    #[test]
    fn fog_uses_vertex_distance_or_projected_pixel_depth() {
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut d = Device::new((17, 17), gpu, 1).unwrap();
        d.lighting = false;
        d.cull = Cull::None;
        // At the center, half the weight comes from each depth (0 and 1).
        // Projection halves Z, so the center's window depth is 0.25.
        d.projection[10] = 0.5;
        let vertices = VertexBuffer::upload(
            Layout::PositionColored,
            [[-1., -1., 0.], [1., -1., 0.], [0., 1., 1.]]
                .into_iter()
                .map(|position| {
                    Ok(Vertex::Colored {
                        position,
                        argb: 0x80ff0000,
                    })
                }),
        )
        .unwrap();
        let check = |d: &mut Device, visibility: f32, alpha: f32| {
            d.clear_target(0).unwrap();
            d.begin_scene().unwrap();
            d.draw(Primitive::TriangleList, &vertices, 0, 1).unwrap();
            d.end_scene().unwrap();
            d.present().unwrap();
            assert_eq!(d.gpu_active(), gpu);
            let pixels = d.frame().unwrap().2;
            let i = 2 * (8 * 17 + 8);
            let pixel = u16::from_le_bytes([pixels[i], pixels[i + 1]]);
            for (channel, expected) in [(pixel >> 11, visibility), (pixel & 31, 1. - visibility)] {
                assert!(
                    (channel as f32 - 31. * alpha * expected).abs() <= 1.1,
                    "{:?}: {pixel:04x}",
                    d.fog
                );
            }
        };
        d.fog.color = 0x000000ff;
        d.fog.enabled = true;
        check(&mut d, 1., 1.);
        d.fog.vertex = FogMode::Exp2;
        check(&mut d, (1. + (-1f32).exp()) / 2., 1.);
        d.fog.vertex = FogMode::Linear;
        check(&mut d, 0.5, 1.);
        d.fog.range = true;
        check(&mut d, 0., 1.);
        d.fog.table = FogMode::Linear;
        check(&mut d, 0.75, 1.);
        d.fog.table = FogMode::Exp;
        d.fog.density = 0.5;
        check(&mut d, (-0.125f32).exp(), 1.);
        d.fog.table = FogMode::None;
        d.set_blend(true, 5, 6).unwrap();
        check(&mut d, 0., 0.5);
        d.fog.enabled = false;
        check(&mut d, 1., 0.5);
    }
}
