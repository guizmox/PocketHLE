//! Compact Framework bindings. Device state and geometry live in pocket-d3dm.
pub(crate) mod caps;
mod fog;
mod index;
mod light;
mod material;
mod mesh;
mod state;
mod text;
mod upload;
use crate::metadata::{
    d3dm::{Member, MeshMember},
    Assembly,
};
use crate::vm::{Fault, Machine, Value};
use pocket_d3dm::{
    math, Cull, Device, Error, Layout, Primitive, Texture, Vertex, VertexBuffer, MAX_STAGES,
    MAX_VERTICES,
};
use std::collections::{BTreeMap, HashMap};
pub(crate) use text::FontDescription;

#[derive(Default, Clone, Copy)]
struct Parameters {
    width: u32,
    height: u32,
    format: i32,
    windowed: bool,
    swap: i32,
    auto_depth: bool,
    depth_format: i32,
}

struct Buffer {
    layout: Layout,
    count: usize,
    data: Option<VertexBuffer>,
    locked: Option<Value>,
    created: Vec<Value>,
}

impl Buffer {
    fn lock(&mut self, machine: &mut Machine) -> Result<Value, Fault> {
        if self.locked.is_some() {
            return Err(Fault::InvalidD3dmCall);
        }
        let values = machine.service_array(self.count, Value::Vertex(self.layout, [0; 8]))?;
        if let Some(data) = &self.data {
            for (dst, v) in machine
                .array_mut(values)
                .ok_or(Fault::Reference)?
                .iter_mut()
                .zip(data.vertices(self.layout).map_err(fault)?)
            {
                let fields = match v {
                    Vertex::PositionUv {
                        position: [x, y, z],
                        uv: [u, v],
                    } => [x, y, z, u, v, 0., 0., 0.].map(f32::to_bits),
                    Vertex::ColoredUv { position, uv, argb } => {
                        let [x, y, z] = position.map(f32::to_bits);
                        [x, y, z, argb, uv[0].to_bits(), uv[1].to_bits(), 0, 0]
                    }
                    Vertex::Colored { position, argb } => {
                        let [x, y, z] = position.map(f32::to_bits);
                        [x, y, z, argb, 0, 0, 0, 0]
                    }
                    Vertex::NormalColored {
                        position,
                        normal,
                        argb,
                    } => {
                        let [x, y, z] = position.map(f32::to_bits);
                        let [nx, ny, nz] = normal.map(f32::to_bits);
                        [x, y, z, nx, ny, nz, argb, 0]
                    }
                    Vertex::Normal {
                        position: [x, y, z],
                        normal: [nx, ny, nz],
                    } => [x, y, z, nx, ny, nz, 0., 0.].map(f32::to_bits),
                    Vertex::Textured {
                        position: [x, y, z],
                        normal: [nx, ny, nz],
                        uv: [u, v],
                    } => [x, y, z, nx, ny, nz, u, v].map(f32::to_bits),
                };
                *dst = Value::Vertex(self.layout, fields);
            }
        }
        self.locked = Some(values);
        Ok(values)
    }

    fn unlock(&mut self, machine: &Machine) -> Result<(), Fault> {
        // Commit only a fully validated upload. Failed writes leave the lock intact.
        let array = machine
            .array(self.locked.ok_or(Fault::InvalidD3dmCall)?)
            .ok_or(Fault::Reference)?;
        self.upload(array)?;
        self.locked = None;
        Ok(())
    }

    fn upload(&mut self, array: &[Value]) -> Result<(), Fault> {
        if array.len() != self.count {
            return Err(Fault::InvalidD3dmCall);
        }
        let vertices = array.iter().map(|&value| {
            let Value::Vertex(layout, [x, y, z, a, b, c, u, v]) = value else {
                return Err(Error::InvalidCall);
            };
            let position = [x, y, z].map(f32::from_bits);
            Ok(match layout {
                Layout::PositionTextured => Vertex::PositionUv {
                    position,
                    uv: [a, b].map(f32::from_bits),
                },
                Layout::PositionColoredTextured => Vertex::ColoredUv {
                    position,
                    argb: a,
                    uv: [b, c].map(f32::from_bits),
                },
                Layout::PositionColored => Vertex::Colored { position, argb: a },
                Layout::PositionNormalColored => Vertex::NormalColored {
                    position,
                    normal: [a, b, c].map(f32::from_bits),
                    argb: u,
                },
                Layout::PositionNormal => Vertex::Normal {
                    position,
                    normal: [a, b, c].map(f32::from_bits),
                },
                Layout::PositionNormalTextured => Vertex::Textured {
                    position,
                    normal: [a, b, c].map(f32::from_bits),
                    uv: [u, v].map(f32::from_bits),
                },
            })
        });
        self.data = Some(VertexBuffer::upload(self.layout, vertices).map_err(fault)?);

        Ok(())
    }
}

// All references owned by the display share its lifetime.
struct Display {
    uploads: upload::Uploads,
    id: usize,
    control: usize,
    state: usize,
    transforms: usize,
    light_collection: usize,
    presentation: usize,
    copy_vsync: bool,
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
    fn vertex_data<'a>(
        stream: Option<usize>,
        uploads: &'a upload::Uploads,
        buffers: &'a BTreeMap<usize, Buffer>,
    ) -> Result<&'a VertexBuffer, Fault> {
        let key = stream.ok_or(Fault::InvalidD3dmCall)?;
        if let Some(data) = uploads.vertex(key) {
            return Ok(data);
        }
        buffers
            .get(&key)
            .filter(|b| b.locked.is_none())
            .and_then(|b| b.data.as_ref())
            .ok_or(Fault::InvalidD3dmCall)
    }

    fn set_texture(&mut self, index: usize, bound: Option<usize>) -> Result<(), Fault> {
        if bound.is_some_and(|id| self.uploads.locked(id)) {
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

#[derive(Default)]
pub(crate) struct Graphics {
    parameters: BTreeMap<usize, Parameters>,
    display: Option<Box<Display>>,
    probed_renderer: Option<String>,
    buffers: BTreeMap<usize, Buffer>,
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
    pub fn adapter_description(&mut self, graphics: &crate::graphics::Graphics) -> &str {
        if let Some(display) = &self.display {
            return display.device.renderer_name();
        }
        self.probed_renderer.get_or_insert_with(|| {
            if let Some(name) = graphics.renderer_name() {
                return name.to_owned();
            }
            let (gpu, scale) = graphics.render_policy();
            pocket_d3dm::probe_renderer_name(gpu, scale)
        })
    }

    #[cfg(test)]
    pub fn gpu_active(&self) -> bool {
        self.display.as_ref().is_some_and(|d| d.device.gpu_active())
    }
    pub fn copy_vsync(&self) -> bool {
        self.display.as_ref().is_some_and(|d| d.copy_vsync)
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
            roots.extend(b.locked);
            roots.extend(b.created.iter().copied());
        }
    }

    pub fn sweep(&mut self, live: &[bool]) {
        self.parameters.retain(|&id, _| live[id]);
        self.buffers.retain(|&id, _| live[id]);
        self.materials.retain(|&id, _| live[id]);
        self.matrices.retain(|&id, _| live[id]);
        if self.display.as_ref().is_some_and(|d| !live[d.id]) {
            self.display = None;
        } else if let Some(d) = self.display.as_mut() {
            d.uploads.sweep(live);
            d.meshes.sweep(live);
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
        let image = if data.starts_with(b"DDS ") {
            let (w, h, pixels) = pocket_d3dm::decode_dds(data).map_err(fault)?;
            image::RgbaImage::from_raw(w, h, pixels)
        } else {
            crate::graphics::decode_image(data)
        }
        .ok_or(Fault::InvalidD3dmCall)?;
        Display::reserve_texture(&mut d.textures, None, image.width(), image.height())?;
        let id = machine.service_identity()?;
        let texture = d
            .device
            .upload_rgba(image.width(), image.height(), image.into_raw())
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

    fn stage(&mut self, id: usize) -> Result<&mut pocket_d3dm::TextureStage, Fault> {
        let d = self.display.as_mut().ok_or(Fault::InvalidD3dmCall)?;
        let index = d
            .stages
            .iter()
            .position(|&stage| stage == id)
            .ok_or(Fault::InvalidD3dmCall)?;
        Ok(&mut d.device.stages[index])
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
        size: (u32, u32),
        gpu: (bool, u8),
    ) -> Result<Option<Value>, Fault> {
        use Value::{Delegate, Float, Int, Reference as Ref, Vector3};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
                return d
                    .meshes
                    .call(machine, d.id, &mut d.device, MeshMember::LockVertices, args);
            }
            (Member::Mesh(method), _) => {
                let d = self.display.as_mut().ok_or(invalid)?;
                return d.meshes.call(machine, d.id, &mut d.device, method, args);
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
            (Member::BackCount, [Ref(id), Int(0 | 1)])
            | (Member::Interval | Member::MultiSample | Member::PresentFlag, [Ref(id), Int(0)]) => {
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
            (Member::Device, [Ref(id), Int(0), Int(0), Ref(control), Int(0), Ref(p)]) => {
                let p = self.parameters.get(p).ok_or(invalid)?;
                const DISCARD: i32 = 1;
                const COPY_VSYNC: i32 = 4;
                if self.display.is_some()
                    || (!p.windowed && (p.width == 0 || p.height == 0 || p.format != 4))
                    || !matches!(p.swap, DISCARD | COPY_VSYNC)
                {
                    return Err(Fault::UnsupportedD3dmState);
                }
                if p.auto_depth && p.depth_format != 24 {
                    return Err(Fault::UnsupportedD3dmState);
                }
                let size = (
                    if p.width == 0 { size.0 } else { p.width },
                    if p.height == 0 { size.1 } else { p.height },
                );
                let mut device = Device::new(size, gpu.0, gpu.1).map_err(fault)?;
                if p.auto_depth {
                    device.enable_depth_surface();
                }
                let mut display = Display::new(machine, *id, *control, device)?;
                display.copy_vsync = p.swap == COPY_VSYNC;
                // PresentationParameters is a managed object in its own right.
                // Keep resolved dimensions readable even after device collection.
                self.store_parameters(
                    display.presentation,
                    Parameters {
                        width: size.0,
                        height: size.1,
                        format: 4,
                        ..*p
                    },
                )?;
                self.display = Some(Box::new(display));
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
                Member::Buffer,
                [Ref(id), Value::ManagedType(ty), Int(count), Ref(device), Int(0 | 128), Value::VertexFormat(layout), Int(1)],
            ) => {
                self.display(*device)?;
                if assembly.vertex_layout(*ty) != Some(*layout) {
                    return Err(Fault::UnsupportedD3dmState);
                }
                let count = usize::try_from(*count).map_err(|_| Fault::InvalidD3dmCall)?;
                if !(1..=MAX_VERTICES).contains(&count) {
                    return Err(invalid);
                }
                if self.buffers.len() >= 256
                    || self.buffers.values().map(|b| b.count).sum::<usize>() + count
                        > 4 * MAX_VERTICES
                {
                    return Err(Fault::Budget);
                }
                self.buffers.insert(
                    *id,
                    Buffer {
                        layout: *layout,
                        count,
                        data: None,
                        locked: None,
                        created: Vec::new(),
                    },
                );
            }
            (Member::Disposed, [Ref(id)]) if self.buffers.contains_key(id) => {
                return Ok(Some(Int(0)))
            }
            (Member::VertexData, [Ref(id), array, Int(0), Int(0)]) => {
                let buffer = self
                    .buffers
                    .get_mut(id)
                    .filter(|b| b.locked.is_none())
                    .ok_or(invalid)?;
                machine.charge(buffer.count)?;
                buffer.upload(machine.array(*array).ok_or(Fault::InvalidD3dmCall)?)?;
            }
            (Member::CreatedHandler, [Ref(id), handler @ Delegate { .. }]) => subscribe(
                &mut self.buffers.get_mut(id).ok_or(invalid)?.created,
                *handler,
            )?,
            (Member::Lock, [Ref(id), Int(0), Int(0)]) => {
                return self
                    .buffers
                    .get_mut(id)
                    .ok_or(invalid)?
                    .lock(machine)
                    .map(Some)
            }
            (
                Member::RawSize
                | Member::RawBuffer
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
                    buffer.unlock(machine)?;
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
            (Member::Clear, [Ref(id), Int(flags @ 1..=3), Int(argb), Float(z), Int(_)]) => {
                self.display(*id)?
                    .device
                    .clear(
                        (flags & 1 != 0).then_some(*argb as u32),
                        (flags & 2 != 0).then_some(f32::from_bits(*z)),
                    )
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
                d.device
                    .draw(primitive, b, *first as u32, *count as u32)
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
                let value = property.read(machine.read_address(*addr).ok_or(invalid)?)?;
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
    fn lock_rejects_reentry_and_preserves_committed_data() {
        let mut machine = Machine::new(32);
        let mut buffer = Buffer {
            layout: Layout::PositionColored,
            count: 1,
            data: None,
            locked: None,
            created: Vec::new(),
        };
        assert_eq!(buffer.unlock(&machine), Err(Fault::InvalidD3dmCall));
        let array = buffer.lock(&mut machine).unwrap();
        assert_eq!(buffer.lock(&mut machine), Err(Fault::InvalidD3dmCall));
        let vertex = Value::Vertex(
            Layout::PositionColored,
            [1f32.to_bits(), 0, 0, 0x78123456, 0, 0, 0, 0],
        );
        machine.array_mut(array).unwrap()[0] = vertex;
        buffer.unlock(&machine).unwrap();
        machine.array_mut(array).unwrap()[0] = Value::Null;
        let next = buffer.lock(&mut machine).unwrap();
        assert_eq!(machine.array(next).unwrap(), &[vertex]);
        machine.array_mut(next).unwrap()[0] = Value::Null;
        assert_eq!(buffer.unlock(&machine), Err(Fault::InvalidD3dmCall));
        assert_eq!(buffer.locked, Some(next));
        assert!(matches!(
            buffer
                .data
                .unwrap()
                .vertices(Layout::PositionColored)
                .unwrap()
                .next(),
            Some(Vertex::Colored {
                argb: 0x78123456,
                ..
            })
        ));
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
