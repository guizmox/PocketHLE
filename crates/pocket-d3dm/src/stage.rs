//! Translate the active prefix of D3DM texture stages to GLES combiners.
use crate::{Device, Error, Sampler};
use pocket_gles::{
    raster::{Combine, TexEnvMode},
    GL_ADD, GL_MODULATE, GL_REPLACE, GL_TEXTURE, GL_TEXTURE_2D,
};

pub const MAX_STAGES: usize = 4;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Disable = 1,
    SelectArg1,
    SelectArg2,
    Modulate,
    Modulate2X,
    Modulate4X,
    Add,
    AddSigned,
    AddSigned2X,
    Subtract,
}

impl TryFrom<i32> for Operation {
    type Error = Error;
    fn try_from(value: i32) -> Result<Self, Error> {
        use Operation::*;
        match value {
            1 => Ok(Disable),
            2 => Ok(SelectArg1),
            3 => Ok(SelectArg2),
            4 => Ok(Modulate),
            5 => Ok(Modulate2X),
            6 => Ok(Modulate4X),
            7 => Ok(Add),
            8 => Ok(AddSigned),
            9 => Ok(AddSigned2X),
            10 => Ok(Subtract),
            _ => Err(Error::Unsupported),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Argument {
    Diffuse = 0,
    Current = 1,
    Texture = 2,
}

impl TryFrom<i32> for Argument {
    type Error = Error;
    fn try_from(value: i32) -> Result<Self, Error> {
        match value {
            0 => Ok(Self::Diffuse),
            1 => Ok(Self::Current),
            2 => Ok(Self::Texture),
            _ => Err(Error::Unsupported),
        }
    }
}

impl Argument {
    fn source(self) -> u32 {
        match self {
            Self::Diffuse => 0x8577, // GL_PRIMARY_COLOR
            Self::Current => 0x8578, // GL_PREVIOUS
            Self::Texture => GL_TEXTURE,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
pub struct Channel {
    pub operation: Operation,
    pub first: Argument,
    pub second: Argument,
}

impl Channel {
    fn new(operation: Operation) -> Self {
        Self {
            operation,
            first: Argument::Texture,
            second: Argument::Current,
        }
    }

    fn configure(self, sources: &mut [u32; 3], scale: &mut u32) -> u32 {
        use Operation::*;
        const ADD_SIGNED: u32 = 0x8574;
        const SUBTRACT: u32 = 0x84e7;
        sources[0] = self.first.source();
        sources[1] = self.second.source();
        *scale = match self.operation {
            Modulate2X | AddSigned2X => 2,
            Modulate4X => 4,
            _ => 1,
        };
        match self.operation {
            Disable => {
                // Disabled alpha leaves the incoming alpha unchanged.
                sources[0] = Argument::Current.source();
                GL_REPLACE
            }
            SelectArg1 => GL_REPLACE,
            SelectArg2 => {
                sources.swap(0, 1);
                GL_REPLACE
            }
            Modulate | Modulate2X | Modulate4X => GL_MODULATE,
            Add => GL_ADD,
            AddSigned | AddSigned2X => ADD_SIGNED,
            Subtract => SUBTRACT,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
pub struct TextureStage {
    pub sampler: Sampler,
    pub coordinate: usize,
    pub color: Channel,
    pub alpha: Channel,
}

impl TextureStage {
    pub(crate) fn new(index: usize) -> Self {
        use Operation::*;
        Self {
            sampler: Sampler::default(),
            coordinate: index,
            color: Channel::new(if index == 0 { Modulate } else { Disable }),
            alpha: Channel::new(if index == 0 { SelectArg1 } else { Disable }),
        }
    }

    fn environment(self) -> TexEnvMode {
        let mut c = Combine::default();
        c.rgb = self.color.configure(&mut c.rgb_sources, &mut c.rgb_scale);
        c.alpha = self
            .alpha
            .configure(&mut c.alpha_sources, &mut c.alpha_scale);
        TexEnvMode::Combine(c)
    }
}

impl Device {
    pub fn stage_bias(&mut self, index: usize, value: Option<f32>) -> Result<f32, Error> {
        let unit = self
            .context
            .texture_units
            .get_mut(index)
            .filter(|_| index < MAX_STAGES)
            .ok_or(Error::InvalidCall)?;
        if let Some(bias) = value {
            if !bias.is_finite() {
                return Err(Error::InvalidCall);
            }
            unit.lod_bias = bias.clamp(-4., 4.);
        }
        Ok(unit.lod_bias)
    }
    pub fn active_stages(&self) -> Result<usize, Error> {
        let count = self
            .stages
            .iter()
            .zip(self.bound)
            .take_while(|(s, name)| *name != 0 && s.color.operation != Operation::Disable)
            .count();
        // GLES 1.x stores sampling parameters on the texture object.
        // Never let one stage silently change another stage's sampler.
        for (index, stage) in self.stages[..count].iter().enumerate() {
            if self.bound[..index].iter().enumerate().any(|(i, name)| {
                *name == self.bound[index]
                    && (self.stages[i].sampler != stage.sampler
                        || self.max_mip[i] != self.max_mip[index])
            }) {
                return Err(Error::Unsupported);
            }
        }
        Ok(count)
    }

    pub(crate) fn apply_stages(&mut self, count: usize) {
        for index in 0..MAX_STAGES {
            let stage = self.stages[index];
            self.context.set_active_texture(index as u32);
            self.context.set_capability(GL_TEXTURE_2D, index < count);
            if index < count {
                self.context.bind_texture(GL_TEXTURE_2D, self.bound[index]);
                self.apply_sampler(self.bound[index], stage.sampler);
                if let Some(t) = self.context.textures.get_mut(&self.bound[index]) {
                    t.min_lod = self.max_mip[index]
                        .min(t.mipmaps.len() as u32)
                        .saturating_sub(t.base_level) as f32;
                }
                self.context.texture_units[index].tex_env = stage.environment();
            }
        }
        self.context.set_active_texture(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AttributeRange, Cull, Mesh};

    #[test]
    fn raw_buffers_validate_uv_sets_and_keep_diffuse_separate_from_current() {
        use crate::{Primitive, VertexBuffer};
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut d = Device::new((16, 16), gpu, 1).unwrap();
        d.lighting = false;
        d.cull = Cull::None;
        let base = d.upload_rgba(1, 1, vec![255, 0, 0, 255]).unwrap();
        let overlay = d
            .upload_rgba(2, 1, vec![0, 255, 0, 255, 0, 0, 255, 255])
            .unwrap();
        d.bind_texture(0, Some(&base)).unwrap();
        d.bind_texture(1, Some(&overlay)).unwrap();
        d.stages[0].color.operation = Operation::SelectArg1;
        d.stages[1].color.operation = Operation::Add;
        let mut data = Vec::new();
        for [x, y] in [[-1f32, -1.], [1., -1.], [0., 1.]] {
            data.extend([x, y, 0.5].map(f32::to_le_bytes).concat());
            data.extend(0xff00ff00u32.to_le_bytes());
            data.extend([0.25f32, 0.5, 0.75, 0.5].map(f32::to_le_bytes).concat());
        }
        let buffer = VertexBuffer::from_packed(0x240, data).unwrap();
        d.stages[1].coordinate = 2;
        d.begin_scene().unwrap();
        assert_eq!(
            d.draw(Primitive::TriangleList, &buffer, 0, 1),
            Err(Error::Unsupported)
        );
        d.end_scene().unwrap();
        d.stages[1].coordinate = 1;
        for (argument, expected) in [(Argument::Current, 0xf81f), (Argument::Diffuse, 0x07ff)] {
            d.stages[1].color.second = argument;
            d.clear_target(0).unwrap();
            d.begin_scene().unwrap();
            d.draw(Primitive::TriangleList, &buffer, 0, 1).unwrap();
            d.end_scene().unwrap();
            d.present().unwrap();
            assert_eq!(d.gpu_active(), gpu);
            let pixels = d.frame().unwrap().2;
            assert_eq!(u16::from_le_bytes([pixels[272], pixels[273]]), expected);
        }
    }

    #[test]
    #[ignore = "requires desktop GL"]
    fn sample_resident_target() {
        resident_target()
    }
    #[cfg(unix)]
    #[test]
    #[ignore = "requires ES 3"]
    fn sample_resident_target_es() {
        let host = pocket_gles::gpu::ProgrammableHost::new_programmable().unwrap();
        pocket_gles::gpu::with_shared_context_source(Some(host.shared_source()), resident_target);
    }
    fn resident_target() {
        let mut d = Device::new((16, 16), true, 1).unwrap();
        assert!(d.accelerated_targets());
        d.cull = Cull::None;
        d.lighting = false;
        let mut t = pocket_gles::raster::RenderTarget::new(8, 8);
        t.depth.clear();
        let texture = d.upload_levels(8, 8, vec![vec![0; 256]]).unwrap();
        let keys = pocket_gles::gpu::AttachmentKeys {
            color: 1,
            depth: 0,
            texture: Some((texture.context_name(), 0)),
        };
        let mesh = quad();
        for (color, expected) in [(0xffff0000, 0xf800), (0xff00ff00, 0x07e0)] {
            d.bind_texture(0, None).unwrap();
            d.with_target(keys, &mut t, |d| d.clear_target(color))
                .unwrap()
                .unwrap();
            let mut mirror = [0; 256];
            d.read_level(&texture, 0, &mut mirror).unwrap();
            assert_eq!(mirror, [0; 256]);
            d.bind_texture(0, Some(&texture)).unwrap();
            d.clear_target(0).unwrap();
            d.begin_scene().unwrap();
            d.draw_subset(&mesh, 0).unwrap();
            d.end_scene().unwrap();
            d.present().unwrap();
            let pixels = d.frame().unwrap().2;
            assert_eq!(u16::from_le_bytes([pixels[272], pixels[273]]), expected);
        }
        d.capture_attachments().unwrap();
        d.use_software_targets().unwrap();
        assert!(!d.accelerated_targets());
        let mut mirror = [0; 256];
        d.read_level(&texture, 0, &mut mirror).unwrap();
        assert_eq!(&mirror[..4], &[0, 255, 0, 255]);
    }

    fn quad() -> Mesh {
        let mut mesh = Mesh::new(2, 4, 0, 0x400).unwrap();
        let mut data = Vec::new();
        for [x, y] in [[-1f32, -1.], [1., -1.], [-1., 1.], [1., 1.]] {
            for v in [x, y, 0.5, 0.25, 0.5, 0.75, 0.5, 0.25, 0.5, 0.75, 0.5] {
                data.extend(v.to_le_bytes());
            }
        }
        mesh.set_vertices(data).unwrap();
        mesh.set_indices(&[0, 0, 2, 0, 1, 0, 1, 0, 2, 0, 3, 0])
            .unwrap();
        mesh.set_attributes([Ok(0), Ok(0)].into_iter()).unwrap();
        mesh.set_ranges(std::iter::once(Ok(AttributeRange {
            id: 0,
            first_face: 0,
            faces: 2,
            first_vertex: 0,
            vertices: 4,
        })))
        .unwrap();
        mesh
    }

    #[test]
    fn four_stages_route_uv_and_stop_at_first_disabled_or_unbound_stage() {
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut d = Device::new((16, 16), gpu, 1).unwrap();
        d.lighting = false;
        d.cull = Cull::None;
        let mesh = quad();
        let red = d.upload_rgba(1, 1, vec![255, 0, 0, 255]).unwrap();
        let green = d
            .upload_rgba(2, 1, vec![0, 0, 0, 255, 0, 255, 0, 0])
            .unwrap();
        let blue = d.upload_rgba(1, 1, vec![0, 0, 255, 255]).unwrap();
        for (i, tex) in [&red, &green, &blue, &red].into_iter().enumerate() {
            d.bind_texture(i, Some(tex)).unwrap();
        }
        let draw = |d: &mut Device| {
            d.clear_target(0).unwrap();
            d.begin_scene().unwrap();
            d.draw_subset(&mesh, 0).unwrap();
            d.end_scene().unwrap();
            d.present().unwrap();
            assert_eq!(d.gpu_active(), gpu);
            let pixels = d.frame().unwrap().2;
            u16::from_le_bytes([pixels[272], pixels[273]])
        };
        assert_eq!(draw(&mut d), 0xf800);
        d.stages[1].color.operation = Operation::Add;
        assert_eq!(draw(&mut d), 0xffe0);
        d.stages[1].coordinate = 0;
        assert_eq!(draw(&mut d), 0xf800);
        d.stages[1].coordinate = 1;
        d.stages[2].color.operation = Operation::Add;
        assert_eq!(draw(&mut d), 0xffff);
        d.stages[3].color = Channel {
            operation: Operation::Subtract,
            first: Argument::Current,
            second: Argument::Texture,
        };
        assert_eq!(draw(&mut d), 0x07ff);
        d.stages[1].color.operation = Operation::Disable;
        assert_eq!(draw(&mut d), 0xf800);
        d.stages[1].color.operation = Operation::Add;
        d.set_alpha_test(true, 128, 5).unwrap();
        d.stages[1].alpha.operation = Operation::SelectArg1;
        assert_eq!(draw(&mut d), 0);
        d.stages[1].alpha.operation = Operation::SelectArg2;
        assert_eq!(draw(&mut d), 0x07ff);
        d.bind_texture(2, None).unwrap();
        assert_eq!(draw(&mut d), 0xffe0);
        d.bind_texture(2, Some(&blue)).unwrap();
        d.stages[3].sampler.clamp_u = true;
        assert_eq!(d.active_stages(), Err(Error::Unsupported));
        d.stages[3].sampler.clamp_u = false;
        assert_eq!(draw(&mut d), 0x07ff);
        assert!(d.release_texture(red).is_ok());
        assert_eq!(d.active_stages(), Ok(0));
        assert_eq!(d.bound[3], 0);
    }
}
