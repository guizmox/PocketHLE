//! Device API handlers. Preserve the single-argument capability fallback
//! for signatures not claimed by a specialized handler.
use super::*;
impl Graphics {
    pub(super) fn capability(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::Int;
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
    }
    pub(super) fn dispatch_surface_and_mesh(
        &mut self,
        machine: &mut Machine,
        assembly: &Assembly<'_>,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::Reference as Ref;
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
            _ => self.capability(machine, member, args, graphics),
        }
    }

    pub(super) fn dispatch_presentation(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
            _ => return self.capability(machine, member, args, graphics),
        }
        Ok(None)
    }

    pub(super) fn dispatch_configure_device(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Delegate, Int, Reference as Ref};
        let invalid = Fault::InvalidD3dmCall;
        let size = graphics.display_size();
        match (member, args) {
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
            _ => return self.capability(machine, member, args, graphics),
        }
        Ok(None)
    }

    pub(super) fn dispatch_adapter(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        let invalid = Fault::InvalidD3dmCall;
        let size = graphics.display_size();
        match (member, args) {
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
            _ => self.capability(machine, member, args, graphics),
        }
    }

    pub(super) fn dispatch_buffers(
        &mut self,
        machine: &mut Machine,
        assembly: &Assembly<'_>,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
            _ => return self.capability(machine, member, args, graphics),
        }
        Ok(None)
    }

    pub(super) fn dispatch_lighting(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
            _ => return self.capability(machine, member, args, graphics),
        }
        Ok(None)
    }

    pub(super) fn dispatch_pipeline(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Float, Int, Reference as Ref};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
            _ => return self.capability(machine, member, args, graphics),
        }
        Ok(None)
    }

    pub(super) fn dispatch_draw_resources(
        &mut self,
        machine: &mut Machine,
        assembly: &Assembly<'_>,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Float, Int, Reference as Ref, Vector3};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
            _ => return self.capability(machine, member, args, graphics),
        }
        Ok(None)
    }

    pub(super) fn dispatch_scene(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Int, Reference as Ref};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
            _ => return self.capability(machine, member, args, graphics),
        }
        Ok(None)
    }

    pub(super) fn dispatch_transforms(
        &mut self,
        machine: &mut Machine,
        member: Member,
        args: &[Value],
        graphics: &crate::graphics::Graphics,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Float, Int, Reference as Ref, Vector3};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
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
            _ => return self.capability(machine, member, args, graphics),
        }
        Ok(None)
    }
}
