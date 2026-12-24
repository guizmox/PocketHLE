//! Compact Framework bindings. Device state and geometry live in pocket-d3dm.
pub(crate) mod caps;
mod dispatch;
mod fog;
mod index;
mod light;
mod material;
mod mesh;
mod passes;
mod snapshot;
mod state;
mod surfaces;
mod text;
mod upload;
mod vertex;
use crate::metadata::{
    d3dm::{Member, MeshMember},
    Assembly,
};
use crate::vm::{Fault, Machine, Value};
use pocket_d3dm::{math, Cull, Device, Error, Primitive, Texture, MAX_STAGES};
use std::collections::{BTreeMap, HashMap};
pub(crate) use text::FontDescription;

#[derive(Default, Clone, Copy, serde::Serialize, serde::Deserialize)]
struct Parameters {
    width: u32,
    height: u32,
    format: i32,
    windowed: bool,
    swap: i32,
    auto_depth: bool,
    depth_format: i32,
}

// All references owned by the display share its lifetime.
#[derive(serde::Serialize, serde::Deserialize)]
struct Display {
    #[serde(skip)]
    stencil: [u32; 8],
    #[serde(skip)]
    stencil_mask: u8,
    #[serde(skip)]
    wide: BTreeMap<usize, Vec<u32>>,
    #[serde(skip)]
    passes: passes::Passes,
    #[serde(skip)]
    palette: upload::Palette,
    uploads: upload::Uploads,
    id: usize,
    control: usize,
    state: usize,
    transforms: usize,
    light_collection: usize,
    presentation: usize,
    copy_vsync: bool,
    #[serde(skip)]
    overlay: Option<pocket_kernel::gdi::Bitmap>,
    sprites: text::Sprites,
    fonts: BTreeMap<usize, pocket_kernel::gdi::Font>,
    alpha: state::Alpha,
    lights: [Option<light::Light>; pocket_d3dm::MAX_LIGHTS],
    texture_state: usize,
    stages: [usize; MAX_STAGES],
    meshes: mesh::Meshes,
    textures: HashMap<usize, Texture>,
    bound: [Option<usize>; MAX_STAGES],
    stream: Option<usize>,
    indices: Option<usize>,
    index_buffers: BTreeMap<usize, index::Buffer>,
    reset: Vec<Value>,
    device: Device,
}

const DEFAULT_STENCIL: [u32; 8] = [0, 1, 1, 1, 8, 0, u32::MAX, u32::MAX];
const TEXTURE_BYTES: usize = 64 * 1024 * 1024;
const MAX_TEXTURES: usize = 256;

impl Display {
    // Charge only the final resident set. The previous version stays live until
    // conversion succeeds. Raw replacements are bounded by the packed upload cap.
    fn reserve_texture(
        textures: &mut HashMap<usize, Texture>,
        replacement: Option<usize>,
        width: u32,
        height: u32,
    ) -> Result<(), Fault> {
        let old = replacement.and_then(|id| textures.get(&id));
        let resident =
            textures.values().map(Texture::bytes).sum::<usize>() - old.map_or(0, Texture::bytes);
        let cost = Texture::storage_bytes(width, height).map_err(fault)?;
        if cost > TEXTURE_BYTES - resident || (old.is_none() && textures.len() >= MAX_TEXTURES) {
            return Err(Fault::Budget);
        }
        if old.is_none() {
            textures.try_reserve(1).map_err(|_| Fault::Budget)?;
        }
        Ok(())
    }
    fn retire_texture(device: &mut Device, texture: Texture) {
        if device.release_texture(texture).is_err() {
            log::error!("D3DM texture belongs to another device");
        }
    }

    fn new(
        machine: &mut Machine,
        id: usize,
        control: usize,
        device: Device,
    ) -> Result<Self, Fault> {
        let mut stages = [0; MAX_STAGES];
        for id in &mut stages {
            *id = machine.service_identity()?;
        }
        Ok(Self {
            light_collection: machine.service_identity()?,
            presentation: machine.service_identity()?,
            copy_vsync: false,
            overlay: None,
            sprites: Default::default(),
            fonts: BTreeMap::new(),
            alpha: Default::default(),
            lights: [None; pocket_d3dm::MAX_LIGHTS],
            texture_state: machine.service_identity()?,
            stages,
            stencil: DEFAULT_STENCIL,
            stencil_mask: 0,
            wide: Default::default(),
            passes: Default::default(),
            palette: Default::default(),
            uploads: Default::default(),
            meshes: Default::default(),
            textures: HashMap::new(),
            bound: [None; MAX_STAGES],
            id,
            control,
            state: machine.service_identity()?,
            transforms: machine.service_identity()?,
            stream: None,
            indices: None,
            index_buffers: BTreeMap::new(),
            reset: Vec::new(),
            device,
        })
    }
    fn set_texture(&mut self, index: usize, bound: Option<usize>) -> Result<(), Fault> {
        if bound
            .is_some_and(|id| self.uploads.locked(id) || self.passes.surfaces.owner() == Some(id))
        {
            return Err(Fault::InvalidD3dmCall);
        }
        let texture = bound
            .map(|key| self.textures.get(&key).ok_or(Fault::InvalidD3dmCall))
            .transpose()?;
        self.device.bind_texture(index, texture).map_err(fault)?;
        self.bound[index] = bound;
        Ok(())
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Graphics {
    #[serde(skip)]
    samples: BTreeMap<usize, u32>,
    parameters: BTreeMap<usize, Parameters>,
    display: Option<Box<Display>>,
    #[serde(skip)]
    probed_renderer: Option<pocket_gles::RendererInfo>,
    buffers: BTreeMap<usize, vertex::Buffer>,
    // Immutable value copies use VM identities so the IL stack stays compact.
    materials: BTreeMap<usize, pocket_d3dm::Material>,
    matrices: BTreeMap<usize, math::Matrix>,
}

fn fault(error: Error) -> Fault {
    match error {
        Error::OutOfMemory | Error::WorkLimit => Fault::Budget,
        Error::InvalidCall => Fault::InvalidD3dmCall,
        Error::Unsupported => Fault::UnsupportedD3dmState,
        Error::Renderer => Fault::D3dmRenderer,
    }
}

fn subscribe(list: &mut Vec<Value>, handler: Value) -> Result<(), Fault> {
    if list.len() >= 1024 {
        return Err(Fault::Budget);
    }
    list.try_reserve(1).map_err(|_| Fault::Budget)?;
    list.push(handler);
    Ok(())
}

impl Graphics {
    pub fn renderer_info<'a>(
        &'a mut self,
        graphics: &'a crate::graphics::Graphics,
    ) -> &'a pocket_gles::RendererInfo {
        if let Some(display) = &self.display {
            return display.device.renderer_info();
        }
        // Never create a probe context over an existing managed EGL context.
        if let Some(info) = graphics.renderer_info() {
            return info;
        }
        self.probed_renderer.get_or_insert_with(|| {
            let (gpu, scale) = graphics.render_policy();
            pocket_d3dm::probe_renderer(gpu, scale)
        })
    }

    #[cfg(test)]
    pub fn gpu_active(&self) -> bool {
        self.display.as_ref().is_some_and(|d| d.device.gpu_active())
    }
    pub fn copy_vsync(&self) -> bool {
        self.display.as_ref().is_some_and(|d| d.copy_vsync)
    }
    pub fn reset_handlers(&self) -> Vec<Value> {
        self.display
            .as_ref()
            .map(|d| d.reset.clone())
            .unwrap_or_default()
    }
    pub fn has_device(&self) -> bool {
        self.display.is_some()
    }
    pub fn active(&self) -> bool {
        self.display.is_some()
            || !self.parameters.is_empty()
            || !self.matrices.is_empty()
            || !self.materials.is_empty()
    }
    pub fn frame(&self) -> Option<(u64, (u32, u32), &[u8])> {
        self.display.as_ref()?.device.frame()
    }
    pub fn trace(&self, id: usize, roots: &mut Vec<Value>) {
        let Some(d) = &self.display else { return };
        d.passes.surfaces.trace(id, d.id, roots);
        d.uploads.trace(id, d.id, roots);
        d.meshes.trace(id, d.id, roots);
        if id == d.id {
            roots.extend(
                [
                    d.control,
                    d.presentation,
                    d.state,
                    d.transforms,
                    d.light_collection,
                    d.texture_state,
                ]
                .map(Value::Reference),
            );
            roots.extend(d.lights.iter().flatten().map(|l| Value::Reference(l.id)));
            roots.extend(d.stages.map(Value::Reference));
            roots.extend(d.bound.iter().flatten().copied().map(Value::Reference));
            roots.extend(d.sprites.active.map(Value::Reference));
            roots.extend(d.indices.map(Value::Reference));
            roots.extend(d.stream.map(Value::Reference));
            roots.extend(d.reset.iter().copied());
        }
        if [d.state, d.transforms, d.light_collection, d.texture_state].contains(&id)
            || d.stages.contains(&id)
            || d.lights.iter().flatten().any(|l| l.id == id)
            || d.sprites.ids.contains(&id)
            || d.fonts.contains_key(&id)
            || d.textures.contains_key(&id)
        {
            roots.push(Value::Reference(d.id));
        }
        if let Some(b) = d.index_buffers.get(&id) {
            roots.push(Value::Reference(d.id));
            roots.extend(b.created.iter().copied());
        }
        if let Some(b) = self.buffers.get(&id) {
            roots.push(Value::Reference(d.id));
            b.trace(roots);
        }
    }

    pub fn sweep(&mut self, live: &[bool]) {
        self.samples.retain(|&id, _| live[id]);
        self.parameters.retain(|&id, _| live[id]);
        self.buffers.retain(|&id, _| live[id]);
        self.materials.retain(|&id, _| live[id]);
        self.matrices.retain(|&id, _| live[id]);
        if self.display.as_ref().is_some_and(|d| !live[d.id]) {
            self.display = None;
        } else if let Some(d) = self.display.as_mut() {
            d.passes.surfaces.sweep(&mut d.device, live);
            d.palette.sweep(live);
            d.uploads.sweep(live);
            d.meshes.sweep(live);
            d.wide.retain(|&id, _| live[id]);
            d.index_buffers.retain(|&id, _| live[id]);
            d.sprites.ids.retain(|&id| live[id]);
            d.fonts.retain(|&id, _| live[id]);
            for (_, texture) in d.textures.extract_if(|&id, _| !live[id]) {
                Display::retire_texture(&mut d.device, texture);
            }
        }
    }

    pub fn load_texture(
        &mut self,
        machine: &mut Machine,
        device: usize,
        data: &[u8],
    ) -> Result<Value, Fault> {
        let d = self.display(device)?;
        if d.textures.len() >= MAX_TEXTURES || data.len() > TEXTURE_BYTES {
            return Err(Fault::Budget);
        }
        // Account for the entire mip chain before expanding compressed pixels.
        let dds = data.starts_with(b"DDS ");
        let (width, height) = if dds {
            pocket_d3dm::dds_dimensions(data).map_err(fault)?
        } else {
            crate::graphics::image_dimensions(data).ok_or(Fault::InvalidD3dmCall)?
        };
        Display::reserve_texture(&mut d.textures, None, width, height)?;
        let id = machine.service_identity()?;
        let texture = if dds {
            d.device.upload_dds(data)
        } else {
            let image = crate::graphics::decode_image(data)
                .filter(|i| i.dimensions() == (width, height))
                .ok_or(Fault::InvalidD3dmCall)?;
            d.device.upload_rgba(width, height, image.into_raw())
        }
        .map_err(fault)?;
        d.textures.insert(id, texture);
        Ok(Value::Reference(id))
    }

    fn store_parameters(&mut self, id: usize, parameters: Parameters) -> Result<(), Fault> {
        if self.parameters.len() >= 1024 {
            return Err(Fault::Budget);
        }
        self.parameters.insert(id, parameters);
        Ok(())
    }

    fn display(&mut self, id: usize) -> Result<&mut Display, Fault> {
        self.display
            .as_deref_mut()
            .filter(|d| d.id == id)
            .ok_or(Fault::InvalidD3dmCall)
    }

    fn stage_index(&mut self, id: usize) -> Result<(&mut Device, usize), Fault> {
        let d = self.display.as_mut().ok_or(Fault::InvalidD3dmCall)?;
        let index = d
            .stages
            .iter()
            .position(|&stage| stage == id)
            .ok_or(Fault::InvalidD3dmCall)?;
        Ok((&mut d.device, index))
    }
    fn stage(&mut self, id: usize) -> Result<&mut pocket_d3dm::TextureStage, Fault> {
        let (device, index) = self.stage_index(id)?;
        Ok(&mut device.stages[index])
    }

    fn render_state(&mut self, id: usize) -> Result<&mut Device, Fault> {
        self.display
            .as_mut()
            .filter(|d| d.state == id)
            .map(|d| &mut d.device)
            .ok_or(Fault::InvalidD3dmCall)
    }

    pub fn create_font(
        &mut self,
        id: usize,
        device: usize,
        font: pocket_kernel::gdi::Font,
    ) -> Result<(), Fault> {
        let d = self.display(device)?;
        if d.fonts.len() >= 256 {
            return Err(Fault::Budget);
        }
        d.fonts.insert(id, font);
        Ok(())
    }

    pub fn with_element(
        &mut self,
        machine: &mut Machine,
        key: usize,
        index: usize,
        value: f32,
    ) -> Result<Value, Fault> {
        let mut m = *self.matrices.get(&key).ok_or(Fault::Reference)?;
        *m.get_mut(index).ok_or(Fault::InvalidD3dmCall)? = value;
        self.matrix(machine, m)
    }
    fn matrix(&mut self, machine: &mut Machine, m: math::Matrix) -> Result<Value, Fault> {
        if !m.iter().all(|v| v.is_finite()) {
            return Err(Fault::InvalidD3dmCall);
        }
        if self.matrices.len() >= 16384 {
            return Err(Fault::Budget);
        }
        let id = machine.service_identity()?;
        self.matrices.insert(id, m);
        Ok(Value::Reference(id))
    }

    pub fn call(
        &mut self,
        machine: &mut Machine,
        assembly: &Assembly<'_>,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        match member {
            Member::GetBackBuffer
            | Member::CreateColor
            | Member::CreateDepth
            | Member::SetTarget
            | Member::GetTarget
            | Member::GetDepth
            | Member::GetSurfaceLevel
            | Member::Mesh(..)
            | Member::VertexStreamLock
            | Member::Diffuse => {
                self.dispatch_surface_and_mesh(machine, assembly, member, args, graphics)
            }
            Member::Parameters
            | Member::SetWidth
            | Member::SetHeight
            | Member::MultiSample
            | Member::BackCount
            | Member::Interval
            | Member::PresentFlag
            | Member::BackFormat
            | Member::Width
            | Member::Height
            | Member::Windowed
            | Member::SwapEffect
            | Member::AutoDepth
            | Member::DepthFormat => self.dispatch_presentation(machine, member, args, graphics),
            Member::Device | Member::Reset | Member::ResetHandler => {
                self.dispatch_configure_device(machine, member, args, graphics)
            }
            Member::Adapters
            | Member::QueryCaps
            | Member::AdapterEnumerator
            | Member::ModeEnumerator
            | Member::CurrentMode
            | Member::SupportedModes
            | Member::DriverVersion
            | Member::ModeWidth
            | Member::ModeHeight
            | Member::ModeRefresh
            | Member::ModeFormat
            | Member::AdapterItem
            | Member::AdapterIndex
            | Member::AdapterInformation
            | Member::DeviceId
            | Member::VendorId
            | Member::Revision
            | Member::SubSystemId
            | Member::Identifier
            | Member::Caps
            | Member::GetParameters => self.dispatch_adapter(machine, member, args, graphics),
            Member::Buffer
            | Member::Disposed
            | Member::VertexData
            | Member::CreatedHandler
            | Member::Lock
            | Member::RawSize
            | Member::RawBuffer
            | Member::TextureLOD
            | Member::SetTextureLOD
            | Member::LevelCount
            | Member::PreLoad
            | Member::SetPalette
            | Member::GetPalette
            | Member::SetCurrentPalette
            | Member::GetCurrentPalette
            | Member::RawTexture
            | Member::TextureLock
            | Member::TextureUnlock
            | Member::Unlock
            | Member::RenderState
            | Member::Transform
            | Member::Cull
            | Member::FormatSize
            | Member::RangeField(..) => {
                self.dispatch_buffers(machine, assembly, member, args, graphics)
            }
            Member::MaterialField(..)
            | Member::SetMaterial
            | Member::Lights
            | Member::LightItem
            | Member::Light(..)
            | Member::Dither
            | Member::GetFog(..)
            | Member::SetFog(..)
            | Member::Specular
            | Member::GetSpecular
            | Member::LocalViewer
            | Member::GetLocalViewer
            | Member::Ambient
            | Member::Lighting
            | Member::DepthTest
            | Member::TexturePerspective => self.dispatch_lighting(machine, member, args, graphics),
            Member::TextureState
            | Member::TextureStage
            | Member::DepthWrite
            | Member::BlendEnable
            | Member::SourceBlend
            | Member::DestinationBlend
            | Member::AlphaTest
            | Member::ReferenceAlpha
            | Member::AlphaFunction
            | Member::GetBias
            | Member::SetBias
            | Member::GetMaxMip
            | Member::SetMaxMip
            | Member::GetStencil(..)
            | Member::SetStencil(..)
            | Member::GetStage(..)
            | Member::SetStage(..) => self.dispatch_pipeline(machine, member, args, graphics),
            Member::GetView
            | Member::Subtract
            | Member::GetTexture
            | Member::SetTexture
            | Member::Clear
            | Member::Begin
            | Member::Stream
            | Member::FillMode
            | Member::IndexBuffer
            | Member::IndexCreated
            | Member::IndexData
            | Member::Indices
            | Member::DrawIndexed => {
                self.dispatch_draw_resources(machine, assembly, member, args, graphics)
            }
            Member::Draw
            | Member::Sprite
            | Member::SpriteReset
            | Member::SpriteBegin
            | Member::SpriteEnd
            | Member::FontReset
            | Member::End
            | Member::Present => self.dispatch_scene(machine, member, args, graphics),
            Member::TransformSlot
            | Member::NegateVector
            | Member::TranslateVector
            | Member::Translation
            | Member::Identity
            | Member::Multiply
            | Member::Invert
            | Member::RotationX
            | Member::RotationZ
            | Member::RotationAxis
            | Member::RotationY
            | Member::LookAt
            | Member::Perspective
            | Member::World
            | Member::View
            | Member::Projection => self.dispatch_transforms(machine, member, args, graphics),
            _ => self.capability(machine, member, args, graphics),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_software_device_overrides_an_accelerated_probe() {
        let host = crate::graphics::Graphics::new((16, 16), (false, 1));
        let mut graphics = Graphics {
            probed_renderer: Some(pocket_gles::RendererInfo {
                name: "Test GPU".into(),
                acceleration: pocket_gles::Acceleration {
                    rasterization: true,
                    transform_and_light: true,
                },
            }),
            ..Graphics::default()
        };
        assert!(graphics.renderer_info(&host).acceleration.rasterization);
        let mut machine = Machine::new(32);
        let id = machine.service_identity().unwrap();
        let control = machine.service_identity().unwrap();
        let device = Device::new((16, 16), false, 1).unwrap();
        graphics.display = Some(Box::new(
            Display::new(&mut machine, id, control, device).unwrap(),
        ));
        assert_eq!(
            graphics.renderer_info(&host).acceleration,
            pocket_gles::Acceleration::default()
        );
    }

    #[test]
    fn only_reachable_textures_survive_collection() {
        let mut machine = Machine::new(32);
        let id = machine.service_identity().unwrap();
        let control = machine.service_identity().unwrap();
        let display = Display::new(
            &mut machine,
            id,
            control,
            Device::new((16, 16), false, 1).unwrap(),
        )
        .unwrap();
        let mut graphics = Graphics {
            display: Some(Box::new(display)),
            ..Graphics::default()
        };
        for bytes in [&[][..], b"BM"] {
            assert_eq!(
                graphics.load_texture(&mut machine, id, bytes),
                Err(Fault::InvalidD3dmCall)
            );
        }
        let mut bmp = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut bmp, image::ImageOutputFormat::Bmp)
            .unwrap();
        // The BMP header alone exceeds the mip budget, even without a payload.
        let mut oversized = bmp.get_ref().clone();
        oversized[18..22].copy_from_slice(&4096i32.to_le_bytes());
        oversized[22..26].copy_from_slice(&4096i32.to_le_bytes());
        assert_eq!(
            graphics.load_texture(&mut machine, id, &oversized),
            Err(Fault::Budget)
        );
        assert!(graphics.display(id).unwrap().textures.is_empty());
        let Value::Reference(key) = graphics
            .load_texture(&mut machine, id, bmp.get_ref())
            .unwrap()
        else {
            panic!()
        };
        graphics
            .display(id)
            .unwrap()
            .set_texture(3, Some(key))
            .unwrap();
        let mut roots = Vec::new();
        graphics.trace(id, &mut roots);
        assert!(roots.contains(&Value::Reference(key)));
        let mut live = vec![true; key + 1];
        graphics.display(id).unwrap().set_texture(3, None).unwrap();
        roots.clear();
        graphics.trace(id, &mut roots);
        assert!(!roots.contains(&Value::Reference(key)));
        live[key] = false;
        graphics.sweep(&live);
        graphics.sweep(&live);
        let d = graphics.display(id).unwrap();
        assert!(d.textures.is_empty());
        assert_eq!(d.set_texture(3, Some(key)), Err(Fault::InvalidD3dmCall));
    }
}

/// Mesh and upload locks charge once per four packed bytes. Reject invalid
/// spans and exhausted locks before charging or mutating the destination.
fn append_stream(
    machine: &mut Machine,
    array: Value,
    offset: i32,
    count: i32,
    bytes: &mut Vec<u8>,
    capacity: usize,
) -> Result<(), Fault> {
    let len = machine.bytes(array).ok_or(Fault::Reference)?.len();
    let span = crate::binary::range(offset, count, len)?;
    if span.len() > capacity.checked_sub(bytes.len()).ok_or(Fault::StreamIo)? {
        return Err(Fault::StreamIo);
    }
    machine.charge(span.len().div_ceil(4))?;
    bytes.extend_from_slice(&machine.bytes(array).ok_or(Fault::Reference)?[span]);
    Ok(())
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    #[test]
    fn rejected_writes_preserve_previous_bytes_and_exact_fits_succeed() {
        let mut machine = Machine::new(1000);
        let source = machine.byte_array(&[1, 2, 3, 4]).unwrap();
        let mut bytes = vec![9];
        for (offset, count, error) in [
            (-1, 1, Fault::InvalidRange),
            (3, 2, Fault::InvalidRange),
            (0, 4, Fault::StreamIo),
        ] {
            assert_eq!(
                append_stream(&mut machine, source, offset, count, &mut bytes, 4),
                Err(error)
            );
            assert_eq!(bytes, [9]);
        }
        append_stream(&mut machine, source, 1, 3, &mut bytes, 4).unwrap();
        assert_eq!(bytes, [9, 2, 3, 4]);
    }
}
