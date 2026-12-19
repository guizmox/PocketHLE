//! Compact Framework bindings. Device state and geometry live in pocket-d3dm.
pub(crate) mod caps;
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
        let size = graphics.display_size();
        use Value::{Delegate, Float, Int, Reference as Ref, Vector3};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
            (
                Member::GetBackBuffer
                | Member::CreateColor
                | Member::CreateDepth
                | Member::SetTarget
                | Member::GetTarget
                | Member::GetDepth
                | Member::GetSurfaceLevel,
                _,
            ) => {
                return self
                    .display
                    .as_mut()
                    .ok_or(invalid)?
                    .surface_call(machine, member, args);
            }
            (Member::Mesh(method @ (MeshMember::VertexArray | MeshMember::IndexArray)), _) => {
                let d = self.display.as_mut().ok_or(invalid)?;
                return d
                    .meshes
                    .lock_array(machine, assembly, method, args)
                    .map(Some);
            }
            (Member::VertexStreamLock, [Ref(id), ..]) => {
                let d = self.display.as_mut().ok_or(invalid)?;
                if d.uploads.contains(*id) {
                    return d.upload_call(machine, member, args);
                }
                return d.meshes.call(
                    machine,
                    d.id,
                    &mut d.device,
                    &mut d.passes,
                    MeshMember::LockVertices,
                    args,
                );
            }
            (Member::Mesh(method), _) => {
                let d = self.display.as_mut().ok_or(invalid)?;
                return d
                    .meshes
                    .call(machine, d.id, &mut d.device, &mut d.passes, method, args);
            }
            (Member::Diffuse, [address]) => {
                let Some(Value::Material(key)) = machine.read_address(*address) else {
                    return Err(invalid);
                };
                return Ok(Some(material::to_argb(self.material(key)?.diffuse)));
            }
            (Member::Parameters, [Ref(id)]) => {
                self.store_parameters(*id, Parameters::default())?;
            }
            (Member::SetWidth | Member::SetHeight, [Ref(id), Int(n)]) if (0..=2048).contains(n) => {
                let p = self.parameters.get_mut(id).ok_or(invalid)?;
                if member == Member::SetWidth {
                    p.width = *n as u32
                } else {
                    p.height = *n as u32
                }
            }
            (Member::MultiSample, [Ref(id), Int(n @ (0 | 2 | 4))]) => {
                self.parameters.get(id).ok_or(invalid)?;
                self.samples.insert(*id, *n as u32);
            }
            (Member::BackCount, [Ref(id), Int(0 | 1)])
            | (Member::Interval | Member::PresentFlag, [Ref(id), Int(0)]) => {
                self.parameters.get(id).ok_or(invalid)?;
            }
            (Member::BackFormat, [Ref(id), Int(format @ (0 | 4))]) => {
                self.parameters.get_mut(id).ok_or(invalid)?.format = *format
            }
            (Member::Width | Member::Height, [Ref(id)]) => {
                let p = self.parameters.get(id).ok_or(invalid)?;
                return Ok(Some(Int(if member == Member::Width {
                    p.width
                } else {
                    p.height
                } as i32)));
            }
            (Member::Windowed, [Ref(id), Int(v)]) => {
                self.parameters.get_mut(id).ok_or(invalid)?.windowed = *v != 0
            }
            (Member::SwapEffect, [Ref(id), Int(v)]) => {
                self.parameters.get_mut(id).ok_or(invalid)?.swap = *v
            }
            (Member::AutoDepth, [Ref(id), Int(v)]) => {
                self.parameters.get_mut(id).ok_or(invalid)?.auto_depth = *v != 0
            }
            (Member::DepthFormat, [Ref(id), Int(v)]) => {
                self.parameters.get_mut(id).ok_or(invalid)?.depth_format = *v
            }
            (Member::Device, [Ref(id), Int(0), Int(0), Ref(_), Int(0), Ref(p)])
            | (Member::Reset, [Ref(id), Ref(p)]) => {
                let reset = member == Member::Reset;
                if reset != self.display.is_some() {
                    return Err(invalid);
                }
                let samples = self.samples.get(p).copied().unwrap_or(0);
                let p = *self.parameters.get(p).ok_or(Fault::InvalidD3dmCall)?;
                const DISCARD: i32 = 1;
                const COPY_VSYNC: i32 = 4;
                if (!p.windowed && (p.width == 0 || p.height == 0 || p.format != 4))
                    || samples != 0 && p.swap != DISCARD
                    || !matches!(p.swap, DISCARD | COPY_VSYNC)
                {
                    return Err(Fault::UnsupportedD3dmState);
                }
                if p.auto_depth && pocket_d3dm::format::depth_bytes(p.depth_format as u32).is_none()
                {
                    return Err(Fault::UnsupportedD3dmState);
                }
                let size = (
                    if p.width == 0 { size.0 } else { p.width },
                    if p.height == 0 { size.1 } else { p.height },
                );
                let gpu = graphics.render_policy();
                let mut device = Device::new(size, gpu.0, gpu.1).map_err(fault)?;
                if p.auto_depth {
                    device.enable_depth_surface();
                }
                let mask = if p.auto_depth {
                    pocket_d3dm::format::stencil_mask(p.depth_format as u32)
                } else {
                    0
                };
                if mask != 0 {
                    device.enable_stencil().map_err(fault)?
                }
                let passes =
                    passes::Passes::new(size, samples, p.auto_depth, mask).map_err(fault)?;
                let resolved = Parameters {
                    width: size.0,
                    height: size.1,
                    format: 4,
                    ..p
                };
                if reset {
                    let d = self
                        .display
                        .as_mut()
                        .filter(|d| d.id == *id)
                        .ok_or(Fault::InvalidD3dmCall)?;
                    if d.device.in_scene()
                        || d.device.overlay_active()
                        || d.sprites.active.is_some()
                        || d.passes.busy()
                        || d.passes.surfaces.allocated()
                        || d.uploads.busy()
                        || d.uploads.has_video()
                        || d.meshes.busy()
                        || d.index_buffers.values().any(|b| b.video)
                        || self.buffers.values().any(|b| b.video || b.busy())
                    {
                        return Err(Fault::InvalidD3dmCall);
                    }
                    // Commit only after every survivor has a replacement in the new context.
                    let mut textures = HashMap::new();
                    textures
                        .try_reserve(d.textures.len())
                        .map_err(|_| Fault::Budget)?;
                    for (&key, t) in &d.textures {
                        textures.insert(key, d.device.copy_texture(t, &mut device).map_err(fault)?);
                    }
                    *self
                        .parameters
                        .get_mut(&d.presentation)
                        .ok_or(Fault::InvalidD3dmCall)? = resolved;
                    d.textures = textures;
                    d.device = device;
                    d.overlay = None;
                    d.bound = [None; MAX_STAGES];
                    d.stream = None;
                    d.indices = None;
                    d.alpha = Default::default();
                    d.lights = [None; pocket_d3dm::MAX_LIGHTS];
                    d.stencil = DEFAULT_STENCIL;
                } else {
                    let Ref(control) = args[3] else {
                        return Err(Fault::InvalidD3dmCall);
                    };
                    let display = Display::new(machine, *id, control, device)?;
                    self.store_parameters(display.presentation, resolved)?;
                    self.display = Some(Box::new(display));
                }
                let display = self.display.as_mut().ok_or(Fault::InvalidD3dmCall)?;
                display.stencil_mask = mask;
                display.passes = passes;
                display.copy_vsync = p.swap == COPY_VSYNC;
                self.samples.insert(display.presentation, samples);
                self.probed_renderer = None;
            }
            (Member::ResetHandler, [Ref(id), handler @ Delegate { .. }]) => {
                subscribe(&mut self.display(*id)?.reset, *handler)?
            }
            (Member::Adapters, []) => return Ok(Some(Value::AdapterList)),
            (Member::QueryCaps, [Int(0), Int(0)]) => return Ok(Some(Value::DeviceCaps)),
            (Member::AdapterEnumerator, [Value::AdapterList])
            | (Member::ModeEnumerator, [Value::DisplayModes]) => {
                let item = if member == Member::AdapterEnumerator {
                    Value::Adapter
                } else {
                    Value::DisplayMode
                };
                let list = Ref(machine.service_identity()?);
                machine.array_list(".ctor", &[list])?;
                machine.array_list("Add", &[list, item])?;
                return machine.array_list("GetEnumerator", &[list]);
            }
            (Member::CurrentMode, [Value::Adapter]) => return Ok(Some(Value::DisplayMode)),
            (Member::SupportedModes, [Value::Adapter]) => return Ok(Some(Value::DisplayModes)),
            (Member::DriverVersion, [address])
                if machine.read_address(*address) == Some(Value::AdapterDetails) =>
            {
                return Ok(Some(Value::DriverVersion))
            }
            (
                Member::ModeWidth | Member::ModeHeight | Member::ModeRefresh | Member::ModeFormat,
                [address],
            ) if machine.read_address(*address) == Some(Value::DisplayMode) => {
                return Ok(Some(match member {
                    Member::ModeWidth => Int(size.0 as i32),
                    Member::ModeHeight => Int(size.1 as i32),
                    // The virtual display has no fixed host refresh rate.
                    Member::ModeRefresh => Int(0),
                    _ => Value::DisplayFormat,
                }));
            }
            (Member::AdapterItem, [Value::AdapterList, Int(index)]) => {
                if *index != 0 {
                    return Err(invalid);
                }
                return Ok(Some(Value::Adapter));
            }
            (Member::AdapterIndex, [Value::Adapter]) => return Ok(Some(Int(0))),
            (Member::AdapterInformation, [Value::Adapter]) => {
                return Ok(Some(Value::AdapterDetails))
            }
            // The virtual adapter has a stable identity and no PCI vendor or device.
            (
                Member::DeviceId | Member::VendorId | Member::Revision | Member::SubSystemId,
                [address],
            ) if machine.read_address(*address) == Some(Value::AdapterDetails) => {
                return Ok(Some(Int(0)))
            }
            (Member::Identifier, [address])
                if machine.read_address(*address) == Some(Value::AdapterDetails) =>
            {
                return Ok(Some(Value::Guid(
                    0x9edf17c6_1913_4c65_b1b0_249b7998d822u128.to_be_bytes(),
                )))
            }
            (Member::Caps, [Ref(id)]) => {
                self.display(*id)?;
                return Ok(Some(Value::DeviceCaps));
            }
            (Member::GetParameters, [Ref(id)]) => {
                return Ok(Some(Ref(self.display(*id)?.presentation)))
            }
            (
                Member::Buffer
                | Member::Disposed
                | Member::VertexData
                | Member::CreatedHandler
                | Member::Lock,
                _,
            ) => return self.vertex_call(machine, assembly, member, args),
            (
                Member::RawSize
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
                | Member::TextureUnlock,
                _,
            ) => {
                return self
                    .display
                    .as_mut()
                    .ok_or(invalid)?
                    .upload_call(machine, member, args)
            }
            (Member::Unlock, [Ref(id)]) => {
                if let Some(buffer) = self.buffers.get_mut(id) {
                    buffer.unlock(machine, &mut self.display.as_mut().ok_or(invalid)?.device)?;
                } else {
                    let d = self.display.as_mut().ok_or(invalid)?;
                    if d.uploads.contains(*id) {
                        return d.upload_call(machine, member, args);
                    }
                    d.meshes.unlock_vertices(machine, *id)?;
                }
            }
            (Member::RenderState | Member::Transform, [Ref(id)]) => {
                let display = self.display(*id)?;
                return Ok(Some(Ref(if member == Member::RenderState {
                    display.state
                } else {
                    display.transforms
                })));
            }
            (Member::Cull, [Ref(id), Int(mode)]) => {
                self.render_state(*id)?.cull = match mode {
                    1 => Cull::None,
                    2 => Cull::Clockwise,
                    3 => Cull::CounterClockwise,
                    _ => return Err(invalid),
                }
            }
            (Member::FormatSize, [value]) => {
                let flags = match value {
                    Int(n) => *n as u32,
                    Value::VertexFormat(layout) => layout.flags(),
                    _ => return Err(invalid),
                };
                return Ok(Some(Int(
                    pocket_d3dm::format_size(flags).map_err(fault)? as i32
                )));
            }
            (Member::RangeField(index), [addr, Int(v)]) => {
                let Some(Value::AttributeRange(mut fields)) = machine.read_address(*addr) else {
                    return Err(invalid);
                };
                *fields.get_mut(index).ok_or(invalid)? = *v;
                machine.write_address(*addr, Value::AttributeRange(fields))?;
            }
            (Member::MaterialField(field), [address, value]) => {
                self.set_material_field(machine, *address, field, *value)?
            }
            (Member::SetMaterial, [Ref(id), Value::Material(key)]) => {
                let material = self.material(*key)?;
                self.display(*id)?.device.material = material;
            }
            (Member::Lights, [Ref(id)]) => {
                return Ok(Some(Ref(self.display(*id)?.light_collection)))
            }
            (Member::LightItem, [Ref(id), Int(index)]) => {
                let d = self
                    .display
                    .as_mut()
                    .filter(|d| d.light_collection == *id)
                    .ok_or(invalid)?;
                let slot = d
                    .lights
                    .get_mut(*index as usize)
                    .ok_or(Fault::InvalidD3dmCall)?;
                if let Some(light) = slot {
                    return Ok(Some(Ref(light.id)));
                }
                let key = machine.service_identity()?;
                *slot = Some(light::Light::new(key));
                return Ok(Some(Ref(key)));
            }
            (Member::Light(method), _) => return self.light_call(method, args),
            (Member::Dither, [Ref(id), Int(value)]) => self
                .render_state(*id)?
                .set_dither(*value != 0)
                .map_err(fault)?,
            (Member::GetFog(property), [Ref(id)]) => {
                return Ok(Some(fog::get(&self.render_state(*id)?.fog, property)))
            }
            (Member::SetFog(property), [Ref(id), value]) => {
                fog::set(&mut self.render_state(*id)?.fog, property, *value)?
            }
            (Member::Specular, [Ref(id), Int(v)]) => {
                self.render_state(*id)?.specular_enabled = *v != 0
            }
            (Member::GetSpecular, [Ref(id)]) => {
                return Ok(Some(Int(self.render_state(*id)?.specular_enabled as i32)))
            }
            (Member::LocalViewer, [Ref(id), Int(v)]) => {
                self.render_state(*id)?.local_viewer = *v != 0
            }
            (Member::GetLocalViewer, [Ref(id)]) => {
                return Ok(Some(Int(self.render_state(*id)?.local_viewer as i32)))
            }
            (Member::Ambient, [Ref(id), Int(color)]) => {
                self.render_state(*id)?.ambient = *color as u32
            }
            (Member::Lighting, [Ref(id), Int(v)]) => self.render_state(*id)?.lighting = *v != 0,
            (Member::DepthTest, [Ref(id), Int(v)]) => self
                .render_state(*id)?
                .set_depth_test(*v != 0)
                .map_err(fault)?,
            // Perspective-correct interpolation is intrinsic to the renderer.
            (Member::TexturePerspective, [Ref(id), Int(1)]) => {
                self.render_state(*id)?;
            }
            (Member::TextureState, [Ref(id)]) => {
                return Ok(Some(Ref(self.display(*id)?.texture_state)))
            }
            (Member::TextureStage, [Ref(id), Int(index)]) => {
                let d = self
                    .display
                    .as_ref()
                    .filter(|d| d.texture_state == *id)
                    .ok_or(invalid)?;
                return Ok(Some(Ref(*d
                    .stages
                    .get(*index as usize)
                    .ok_or(Fault::InvalidD3dmCall)?)));
            }
            (Member::DepthWrite, [Ref(id), Int(v)]) => {
                self.render_state(*id)?.set_depth_write(*v != 0)
            }
            (
                Member::BlendEnable
                | Member::SourceBlend
                | Member::DestinationBlend
                | Member::AlphaTest
                | Member::ReferenceAlpha
                | Member::AlphaFunction,
                [Ref(id), Int(v)],
            ) => {
                let d = self
                    .display
                    .as_mut()
                    .filter(|d| d.state == *id)
                    .ok_or(invalid)?;
                d.alpha.set(&mut d.device, member, *v)?;
            }
            (Member::GetBias, [Ref(id)]) => {
                let (d, i) = self.stage_index(*id)?;
                return Ok(Some(Float(d.stage_bias(i, None).map_err(fault)?.to_bits())));
            }
            (Member::SetBias, [Ref(id), Float(bits)]) => {
                let (d, i) = self.stage_index(*id)?;
                d.stage_bias(i, Some(f32::from_bits(*bits)))
                    .map_err(fault)?;
            }
            (Member::GetMaxMip, [Ref(id)]) => {
                let (d, i) = self.stage_index(*id)?;
                return Ok(Some(Int(d.max_mip[i] as i32)));
            }
            (Member::SetMaxMip, [Ref(id), Int(n)]) if *n >= 0 => {
                let (d, i) = self.stage_index(*id)?;
                d.max_mip[i] = *n as u32;
            }
            (Member::GetStencil(key), [Ref(id)]) => {
                let d = self
                    .display
                    .as_ref()
                    .filter(|d| d.state == *id)
                    .ok_or(invalid)?;
                return Ok(Some(Int(
                    *d.stencil.get(key).ok_or(Fault::InvalidD3dmCall)? as i32,
                )));
            }
            (Member::SetStencil(key), [Ref(id), Int(v)]) => {
                let d = self
                    .display
                    .as_mut()
                    .filter(|d| d.state == *id)
                    .ok_or(invalid)?;
                let mut state = d.stencil;
                *state.get_mut(key).ok_or(Fault::InvalidD3dmCall)? = *v as u32;
                if d.passes.surfaces.active() {
                    d.passes.surfaces.set_test(state)
                } else {
                    d.device.apply_stencil(state, d.stencil_mask)
                }
                .map_err(fault)?;
                d.stencil = state;
            }
            (Member::GetStage(property), [Ref(id)]) => {
                return Ok(Some(Int(state::get(self.stage(*id)?, property))))
            }
            (Member::SetStage(property), [Ref(id), Int(v)]) => {
                state::set(self.stage(*id)?, property, *v)?;
            }
            (Member::GetView, [Ref(id)]) => {
                let m = self
                    .display
                    .as_ref()
                    .filter(|d| d.transforms == *id)
                    .ok_or(invalid)?
                    .device
                    .view;
                return self.matrix(machine, m).map(Some);
            }
            (Member::Subtract, [Vector3(a), Vector3(b)]) => {
                return Ok(Some(Vector3(std::array::from_fn(|i| {
                    (f32::from_bits(a[i]) - f32::from_bits(b[i])).to_bits()
                }))))
            }
            (Member::GetTexture, [Ref(id), Int(index)]) => {
                let key = self
                    .display(*id)?
                    .bound
                    .get(*index as usize)
                    .ok_or(invalid)?;
                return Ok(Some(key.map_or(Value::Null, Ref)));
            }
            (Member::SetTexture, [Ref(id), Int(index), value]) => {
                let d = self.display(*id)?;
                let bound = match value {
                    Ref(key) => Some(*key),
                    Value::Null => None,
                    _ => return Err(invalid),
                };
                d.set_texture(*index as usize, bound)?;
            }
            (Member::Clear, [Ref(id), Int(flags @ 1..=7), Int(argb), Float(z), Int(s)]) => {
                let d = self.display(*id)?;
                let mask = d.passes.surfaces.mask(d.stencil_mask);
                d.passes
                    .run(&mut d.device, |dev| {
                        dev.clear_attachments(
                            (flags & 1 != 0).then_some(*argb as u32),
                            (flags & 2 != 0).then_some(f32::from_bits(*z)),
                            (flags & 4 != 0).then_some(*s as u8 & mask),
                        )
                    })
                    .map_err(fault)?;
            }
            (Member::Begin, [Ref(id)]) => self.display(*id)?.device.begin_scene().map_err(fault)?,
            (Member::Stream, [Ref(id), Int(0), Ref(buffer), Int(0)]) => {
                if !self.buffers.contains_key(buffer)
                    && self.display(*id)?.uploads.vertex(*buffer).is_none()
                {
                    return Err(invalid);
                }
                self.display(*id)?.stream = Some(*buffer);
            }
            (Member::FillMode, [Ref(id), Int(3)]) => {
                self.render_state(*id)?;
            }
            (
                Member::IndexBuffer
                | Member::IndexCreated
                | Member::IndexData
                | Member::Indices
                | Member::DrawIndexed,
                _,
            ) => {
                self.index_call(machine, assembly, member, args)?;
            }
            (Member::Draw, [Ref(id), Int(kind), Int(first), Int(count)]) => {
                let primitive = Primitive::try_from(*kind).map_err(fault)?;
                let d = self
                    .display
                    .as_mut()
                    .filter(|d| d.id == *id)
                    .ok_or(Fault::InvalidD3dmCall)?;
                let b = Display::vertex_data(d.stream, &d.uploads, &self.buffers)?;
                d.passes
                    .run(&mut d.device, |dev| {
                        dev.draw(primitive, b, *first as u32, *count as u32)
                    })
                    .map_err(fault)?;
            }
            (Member::Sprite, [Ref(id), Ref(device)]) => {
                self.display(*device)?.sprites.create(*id)?
            }
            (
                Member::SpriteReset | Member::SpriteBegin | Member::SpriteEnd | Member::FontReset,
                _,
            ) => {
                self.display
                    .as_mut()
                    .ok_or(invalid)?
                    .text_event(member, args)?;
            }
            (Member::End, [Ref(id)]) => {
                let d = self.display(*id)?;
                if d.sprites.active.is_some() {
                    return Err(invalid);
                }
                d.device.end_scene().map_err(fault)?;
                d.passes
                    .surfaces
                    .flush(&mut d.device, &d.textures)
                    .map_err(fault)?;
            }
            (Member::Present, [Ref(id)]) => self.display(*id)?.present()?,
            (Member::TransformSlot, [Ref(id), Int(slot), Ref(key)]) => {
                let m = *self.matrices.get(key).ok_or(Fault::Reference)?;
                let device = &mut self.display(*id)?.device;
                match slot {
                    0 => device.world = m,
                    1 => device.view = m,
                    2 => device.projection = m,
                    _ => return Err(invalid),
                }
            }
            (Member::NegateVector, [Vector3(v)]) => {
                return Ok(Some(Vector3(v.map(|n| n ^ 0x80000000))))
            }
            (Member::TranslateVector, [Vector3(v)]) => {
                return self
                    .matrix(machine, math::translation(v.map(f32::from_bits)))
                    .map(Some)
            }
            (Member::Translation, [Float(x), Float(y), Float(z)]) => {
                return self
                    .matrix(machine, math::translation([*x, *y, *z].map(f32::from_bits)))
                    .map(Some)
            }
            (Member::Identity, []) => return self.matrix(machine, math::IDENTITY).map(Some),
            (Member::Multiply, [Ref(a), Ref(b)]) => {
                let left = self.matrices.get(a).ok_or(Fault::Reference)?;
                let right = self.matrices.get(b).ok_or(Fault::Reference)?;
                let m = math::multiply(left, right);
                return self.matrix(machine, m).map(Some);
            }
            (Member::Invert, [Ref(key)]) => {
                let source = *self.matrices.get(key).ok_or(Fault::Reference)?;
                return self
                    .matrix(machine, math::inverse(source).map_err(fault)?)
                    .map(Some);
            }
            (Member::RotationX | Member::RotationZ, [Float(a)]) => {
                let axis = if member == Member::RotationX {
                    [1., 0., 0.]
                } else {
                    [0., 0., 1.]
                };
                return self
                    .matrix(
                        machine,
                        math::rotation_axis(axis, f32::from_bits(*a)).map_err(fault)?,
                    )
                    .map(Some);
            }
            (Member::RotationAxis, [Vector3(axis), Float(a)]) => {
                let m = math::rotation_axis(axis.map(f32::from_bits), f32::from_bits(*a))
                    .map_err(fault)?;
                return self.matrix(machine, m).map(Some);
            }
            (Member::RotationY, [Float(a)]) => {
                return self
                    .matrix(machine, math::rotation_y(f32::from_bits(*a)))
                    .map(Some)
            }
            (Member::LookAt, [Vector3(eye), Vector3(target), Vector3(up)]) => {
                let m = math::look_at_lh(
                    eye.map(f32::from_bits),
                    target.map(f32::from_bits),
                    up.map(f32::from_bits),
                )
                .map_err(fault)?;
                return self.matrix(machine, m).map(Some);
            }
            (Member::Perspective, [Float(f), Float(a), Float(n), Float(z)]) => {
                let [f, a, n, z] = [*f, *a, *n, *z].map(f32::from_bits);
                return self
                    .matrix(
                        machine,
                        math::perspective_fov_lh(f, a, n, z).map_err(fault)?,
                    )
                    .map(Some);
            }
            (Member::World | Member::View | Member::Projection, [Ref(id), Ref(matrix)]) => {
                let m = *self.matrices.get(matrix).ok_or(Fault::Reference)?;
                let device = &mut self
                    .display
                    .as_mut()
                    .filter(|d| d.transforms == *id)
                    .ok_or(invalid)?
                    .device;
                match member {
                    Member::World => device.world = m,
                    Member::View => device.view = m,
                    _ => device.projection = m,
                }
            }
            (getter, [addr]) => {
                let property = caps::property(getter).ok_or(Fault::UnsupportedD3dmState)?;
                let value = property.read(machine.read_address(*addr).ok_or(invalid)?, || {
                    self.renderer_info(graphics).acceleration
                })?;
                return Ok(Some(match value {
                    Value::Boolean(flag) => Int(i32::from(flag)),
                    other => other,
                }));
            }
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        Ok(None)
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
