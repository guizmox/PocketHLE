//! D3DMPRESENT_PARAMETERS, adapter queries and the single display device.
use super::*;
use pocket_d3dm::{IndexedDraw, Primitive, MAX_LIGHTS};

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Display {
    pub auto_format: u32,
    pub id: u32,
    pub factory: u32,
    pub device: Device,
    pub stream: u32,
    pub indices: u32,
    pub textures: [u32; MAX_STAGES],
    pub states: Vec<u32>,
    creation: [u32; 4],
}
// The primary display and additional swap chains use the same presentation ABI.
pub(super) fn presentation_params(
    c: &mut CallCtx,
    params: u32,
    (w, h): (u32, u32),
) -> Result<[u32; 11]> {
    let mut pp = read::<11>(c, params)?;
    for (value, expected) in [(0, w), (1, h), (2, 4)] {
        if pp[value] == 0 && pp[6] != 0 {
            pp[value] = expected;
        }
        if pp[value] != expected {
            return Err(UNAVAILABLE);
        }
    }
    if pp[3] > 1
        || !targets::samples::supported(pp[4])
        || pp[4] != 0 && pp[5] != 1
        || !(1..=4).contains(&pp[5])
        || pp[7] != 0 && !matches!(pp[8], 21..=26)
        || pp[9] != 0
        || pp[10] > 1
    {
        return Err(UNAVAILABLE);
    }
    pp[3] = 1;
    Ok(pp)
}
impl Display {
    fn prepare(c: &mut CallCtx, params: u32, creation: [u32; 4]) -> Result<(Self, [u32; 11])> {
        let size = (c.kernel.framebuffer.width, c.kernel.framebuffer.height);
        let pp = presentation_params(c, params, size)?;
        if creation[3] != 0 {
            return Err(UNAVAILABLE);
        }
        let (gpu, scale) = crate::gles::renderer_policy();
        let mut device = Device::new(size, gpu, scale).map_err(status)?;
        if pp[7] != 0 {
            device.enable_depth_surface();
            if pocket_d3dm::format::stencil_mask(pp[8]) != 0 {
                device.enable_stencil().map_err(status)?;
            }
        }

        let mut states = vec![0; 50];
        for (k, v) in [
            (48, u32::from(pp[7] != 0)),
            (2, 1),
            (5, 2),
            (6, 1),
            (7, 3),
            (8, 4),
            (10, 8),
            (23, 1),
            (24, 1),
            (25, 1),
            (26, 8),
            (28, u32::MAX),
            (29, u32::MAX),
            (37, 1),
            (41, 1),
        ] {
            states[k] = v;
        }
        // Offscreen depth buffers can be bound even without automatic depth.
        device.set_depth_comparison(states[8]).map_err(status)?;
        Ok((
            Display {
                auto_format: if pp[7] != 0 { pp[8] } else { 0 },
                id: 0,
                factory: 0,
                device,
                stream: 0,
                indices: 0,
                textures: [0; MAX_STAGES],
                states,
                creation,
            },
            pp,
        ))
    }

    pub fn bound(&self, id: u32) -> bool {
        self.stream == id || self.indices == id || self.textures.contains(&id)
    }
    fn present(&mut self, c: &mut CallCtx, region: Option<Region>) -> Result<()> {
        let fb = &mut c.kernel.framebuffer;
        require(self.device.size() == (fb.width, fb.height))?;
        self.device.present().map_err(status)?;
        let (_, _, pixels) = self.device.frame().ok_or(INVALID)?;
        present_pixels(c, pixels, region)
    }
}
pub(super) struct Region {
    source: [u32; 4],
    dest: [u32; 4],
}
impl Region {
    pub fn read(c: &mut CallCtx, a: [u32; 8], copy: bool) -> Result<Option<Self>> {
        if a[2] != 0 || a[3] != 0 {
            return Err(UNAVAILABLE);
        }
        if a[0] == 0 && a[1] == 0 {
            return Ok(None);
        }
        require(copy)?;
        let size = (c.kernel.framebuffer.width, c.kernel.framebuffer.height);
        Ok(Some(Self {
            source: transfer::rect(c, a[0], size)?,
            dest: transfer::rect(c, a[1], size)?,
        }))
    }
}
pub(super) fn present_pixels(c: &mut CallCtx, pixels: &[u8], region: Option<Region>) -> Result<()> {
    let fb = &mut c.kernel.framebuffer;
    let width = fb.width;
    require(pixels.len() == (width * fb.height * 2) as usize)?;
    if region.is_some() {
        fb.cpu().map_err(|_| INVALID)?;
    }
    pocket_kernel::framebuffer::gapi_memory::discard(c.cpu)?;
    fb.overwrite_rgb565(|dst, _| {
        if let Some(Region {
            source: [x, y, w, h],
            dest: [dx, dy, dw, dh],
        }) = region
        {
            for row in 0..dh {
                let from = (y + row * h / dh) * width + x;
                let to = (dy + row) * width + dx;
                for col in 0..dw {
                    let i = ((from + col * w / dw) * 2) as usize;
                    let j = ((to + col) * 2) as usize;
                    dst[j..j + 2].copy_from_slice(&pixels[i..i + 2]);
                }
            }
        } else {
            dst.copy_from_slice(pixels);
        }
        None
    });
    fb.observe_ips();
    Ok(())
}
fn adapter(display: Option<&Display>) -> pocket_gles::RendererInfo {
    if let Some(d) = display {
        return d.device.renderer_info().clone();
    }
    let (gpu, scale) = crate::gles::renderer_policy();
    pocket_d3dm::probe_renderer(gpu, scale)
}
pub(super) fn identifier(
    c: &mut CallCtx,
    p: u32,
    description: &str,
    vendor_id: u32,
    device_id: u32,
) -> Result<()> {
    // Two 512-WCHAR arrays, LARGE_INTEGER, four IDs and a GUID.
    let mut info = [0u8; 2088];
    require(p != 0 && p.checked_add(info.len() as u32).is_some())?;
    for (start, text) in [(0, "d3dm.dll"), (1024, description)] {
        for (dst, ch) in info[start..]
            .chunks_exact_mut(2)
            .zip(text.encode_utf16().take(511))
        {
            dst.copy_from_slice(&ch.to_le_bytes());
        }
    }
    // DriverVersion is a little-endian LARGE_INTEGER with four version words
    // (major, minor, patch, revision from most to least significant).
    let version = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
        "0",
    ];
    for (dst, part) in info[2048..2056].rchunks_exact_mut(2).zip(version) {
        let word = part.parse::<u16>().map_err(|_| INVALID)?;
        dst.copy_from_slice(&word.to_le_bytes());
    }
    info[2056..2060].copy_from_slice(&vendor_id.to_le_bytes());
    info[2060..2064].copy_from_slice(&device_id.to_le_bytes());
    c.cpu
        .check_guest_access(p, info.len() as u32, pocket_cpu::Prot::WRITE)?;
    c.cpu.write_mem(p, &info).map_err(Into::into)
}
fn caps(c: &mut CallCtx, p: u32, hw: pocket_gles::Acceleration) -> Result<()> {
    // D3DMCAPS is 39 DWORDs including DeviceType and AdapterOrdinal.
    // System vertex/index buffers, lockable system textures.
    let mut words = [0; 39];
    words[2] = 1;
    words[3] = 0x1000_0004; // native float and texture
    words[4] = 0x0004_5555; // includes D3DMSURFCAPS_MANAGEDPOOL
    if hw.rasterization {
        words[3] |= 0x80000;
        words[4] |= 0x280;
    }
    if hw.transform_and_light {
        words[3] |= 0x10000;
    }
    words[6] = 0x2000; // D3DMPRASTERCAPS_MIPMAPLODBIAS
    words[14] = 0x03030300; // point and linear min/mag/mip
    words[16] = 0x15; // independent wrap/clamp
    words[5] = 0x67; // culling, alpha blend and alpha comparison
    words[7] = 0xff;
    words[8] = 0x3ff;
    words[9] = 0x3ff;
    words[11] = 0xff;
    words[12] = 0x4008; // Gouraud color and alpha
    words[13] = 0x4004; // texture alpha
    words[18] = 2048;
    words[19] = 2048;
    words[22] = 1;
    words[29] = 0xff;
    words[30] = 0xff;
    words[31] = 0x3fe;
    words[32] = MAX_STAGES as u32;
    words[33] = MAX_STAGES as u32;
    words[34] = 0x18;
    words[35] = MAX_LIGHTS as u32;
    words[36] = 21845;
    words[37] = 65535;
    words[38] = 1;
    write(c, p, &words)
}
fn mode(c: &mut CallCtx, p: u32) -> Result<()> {
    write(
        c,
        p,
        &[
            c.kernel.framebuffer.width,
            c.kernel.framebuffer.height,
            60,
            4,
        ],
    )
}
impl Session {
    pub(super) fn factory(
        &mut self,
        c: &mut CallCtx,
        id: u32,
        name: &str,
        a: [u32; 8],
    ) -> Result<u32> {
        match name {
            "GetAdapterCount" => return Ok(1),
            "GetAdapterModeCount" => return Ok(u32::from(a[0] == 0)),
            "RegisterSoftwareDevice" => return Err(UNAVAILABLE),
            _ => require(a[0] == 0)?,
        }
        match name {
            "GetAdapterIdentifier" if a[1] == 0 => {
                if let Some(gpu) = crate::gles::profile_adapter() {
                    identifier(c, a[2], gpu.name, gpu.vendor_id, gpu.device_id)?
                } else {
                    identifier(c, a[2], &adapter(self.display.as_ref()).name, 0, 0)?
                }
            }
            "GetAdapterDisplayMode" => mode(c, a[1])?,
            "EnumAdapterModes" if a[1] == 0 => mode(c, a[2])?,
            "GetDeviceCaps" if a[1] == 0 => {
                caps(c, a[2], adapter(self.display.as_ref()).acceleration)?
            }
            "CheckProfile" if a[1..3] == [0, 0] => {}
            "CheckDeviceFormatConversion"
                if a[1] == 0
                    && pocket_d3dm::format::packed(a[2])
                    && pocket_d3dm::format::packed(a[3]) => {}
            "CheckDeviceType"
                if a[1] == 0 && a[2] == 4 && (a[3] == 4 || a[3] == 0 && a[4] != 0) => {}
            "CheckDeviceMultiSampleType"
                if a[1] == 0
                    && matches!(a[2], 2..=4 | 21..=26)
                    && targets::samples::supported(a[4]) => {}
            "CheckDepthStencilMatch"
                if a[1..3] == [0, 4] && matches!(a[3], 2..=4) && matches!(a[4], 21..=26) => {}
            "CheckDeviceFormat"
                if a[1..3] == [0, 4]
                    && matches!((a[3], a[4], a[5]), (1, 1, 2..=4) | (0, 2, 21..=26)) => {}
            "CheckDeviceFormat"
                if a[1..3] == [0, 4]
                    && a[4] == 3
                    && pocket_d3dm::format::texture_usage(a[5], a[3], 0) => {}
            "CheckDeviceFormat"
                if a[1..4] == [0, 4, 0] && a[4] == 1 && pocket_d3dm::format::packed(a[5]) => {}
            "CheckDeviceFormat"
                if a[1..4] == [0, 4, 0] && matches!((a[4], a[5]), (6, 29) | (7, 27 | 28)) => {}
            "CreateDevice" => {
                write(c, a[5], &[0])?;
                require(a[1] == 0 && self.display.is_none())?;
                let (mut fresh, pp) = Display::prepare(c, a[4], [a[0], a[1], a[2], a[3]])?;
                let targets = targets::Targets::for_display(&fresh, pp[4])?;
                write(c, a[4], &pp)?;
                self.add_ref(id)?;
                let ptr = match self.publish(c, Kind::Device, 0, a[5]) {
                    Ok(p) => p,
                    Err(e) => {
                        self.release(c, id);
                        return Err(e);
                    }
                };
                fresh.factory = id;
                fresh.id = ptr;
                self.extra.swap_effect(ptr, pp[5]);
                self.targets = targets;
                self.display = Some(fresh);
            }
            _ => return Err(UNAVAILABLE),
        }
        Ok(0)
    }

    pub(super) fn device_call(&mut self, c: &mut CallCtx, name: &str, a: [u32; 8]) -> Result<u32> {
        let d = self.display.as_mut().ok_or(INVALID)?;
        let dev = &mut d.device;
        match name {
            "CreateImageSurface" | "CopyRects" | "StretchRect" | "GetFrontBuffer" | "ColorFill"
            | "UpdateTexture" => return self.transfer(c, name, a),
            "CreateAdditionalSwapChain" => return self.create_chain(c, a),
            "ProcessVertices" => return self.process_vertices(c, a),
            "ValidateDevice" => {
                dev.active_stages().map_err(status)?;
                write(c, a[0], &[1])?;
            }
            "GetViewport" => write(c, a[0], &self.targets.viewport(dev))?,
            "SetViewport" => {
                let v = read(c, a[0])?;
                require(self.targets.valid_viewport(dev, v))?;
                self.targets.viewport = Some(v);
            }
            "GetInfo" => {
                // Windows CE release middleware has no debug driver blocks.
                require(
                    !dev.in_scene() && a[1] != 0 && a[2] != 0 && a[1].checked_add(a[2]).is_some(),
                )?;
                c.cpu
                    .check_guest_access(a[1], a[2], pocket_cpu::Prot::WRITE)?;
                return Ok(1); // S_FALSE, output remains untouched.
            }
            "ResourceManagerDiscardBytes" => {
                let mut names = Vec::new();
                let mut bytes = 0;
                for (&id, r) in &self.resources {
                    if r.usage & 1 == 0 && !d.bound(id) && !r.locked {
                        if let Some(t) = &r.texture {
                            names.push(t.context_name());
                            bytes += t.bytes();
                            if a[0] != 0 && bytes >= a[0] as usize {
                                break;
                            }
                        }
                    }
                }
                d.device.discard_cached_textures(&names);
            }
            "SetClipStatus"
            | "GetClipStatus"
            | "SetPaletteEntries"
            | "GetPaletteEntries"
            | "SetCurrentTexturePalette"
            | "GetCurrentTexturePalette" => return self.extra_call(c, name, a),
            "Reset" => return self.reset(c, a[0]),
            "CreateRenderTarget"
            | "CreateDepthStencilSurface"
            | "GetRenderTarget"
            | "GetBackBuffer"
            | "GetDepthStencilSurface"
            | "SetRenderTarget" => return self.target_call(c, name, a),
            "TestCooperativeLevel" => {}
            "GetAvailablePoolMem" => {
                return Ok(if a[0] <= 2 {
                    self.available_resource_bytes()
                } else {
                    0
                })
            }
            "GetDirect3D" => {
                let id = d.factory;
                return self.return_ref(c, a[0], id);
            }
            "GetDeviceCaps" => caps(c, a[0], dev.renderer_info().acceleration)?,
            "GetDisplayMode" => mode(c, a[0])?,
            "GetCreationParameters" => write(c, a[0], &d.creation)?,
            "BeginScene" => dev.begin_scene().map_err(status)?,
            "EndScene" => dev.end_scene().map_err(status)?,
            "Present" => {
                let region = Region::read(c, a, self.extra.copy_swap.contains(&d.id))?;
                if self.targets.samples.count(0) != 0 {
                    require(!dev.in_scene())?;
                    let pixels = self.targets.samples.resolve(dev, 0)?;
                    transfer::present_rgba(c, &pixels, region)?;
                } else {
                    d.present(c, region)?;
                }
            }
            "Clear" => {
                require((1..=7).contains(&a[2]) && a[0] <= 4096 && (a[0] == 0) == (a[1] == 0))?;
                let size = self
                    .targets
                    .colors
                    .get(&self.targets.color)
                    .map_or(dev.size(), |t| (t.target.width, t.target.height));
                let mut areas = Vec::new();
                let mut budget = 16_777_216u32;
                for n in 0..a[0] {
                    let rect = transfer::rect(c, a[1].checked_add(n * 16).ok_or(INVALID)?, size)?;
                    budget = budget.checked_sub(rect[2] * rect[3]).ok_or(OOM)?;
                    areas.push(rect);
                }
                let color = (a[2] & 1 != 0).then_some(a[3]);
                let depth = (a[2] & 2 != 0).then(|| f32::from_bits(a[4]));
                let stencil = (a[2] & 4 != 0).then_some(a[5] as u8 & self.targets.stencil_mask());
                self.targets.with_attachments(dev, |dev| {
                    if areas.is_empty() {
                        return dev.clear_attachments(color, depth, stencil).map_err(status);
                    }
                    for &area in &areas {
                        dev.clear_region(color, depth, stencil, Some(area))
                            .map_err(status)?
                    }
                    Ok(())
                })?;
            }
            "CreateVertexBuffer" | "CreateIndexBuffer" | "CreateTexture" => {
                self.create_resource(c, name, a)?;
            }
            "SetStreamSource" | "SetIndices" | "SetTexture" => self.bind(c, name, a)?,
            "GetStreamSource" | "GetIndices" | "GetTexture" => {
                let (p, id) = match name {
                    "GetStreamSource" => {
                        require(a[0] == 0)?;
                        write(
                            c,
                            a[2],
                            &[self.resources.get(&d.stream).map_or(0, |r| r.stride)],
                        )?;
                        (a[1], d.stream)
                    }
                    "GetIndices" => (a[0], d.indices),
                    _ => (a[1], *d.textures.get(a[0] as usize).ok_or(INVALID)?),
                };
                return self.return_ref(c, p, id);
            }
            "DrawPrimitive" | "DrawIndexedPrimitive" => {
                let prim = Primitive::try_from(a[0] as i32).map_err(status)?;
                let vb = self.resources.get(&d.stream).ok_or(INVALID)?;
                require(
                    !vb.locked
                        && d.textures
                            .iter()
                            .filter(|&&id| id != 0)
                            .all(|id| self.resources.get(id).is_some_and(|r| !r.locked)),
                )?;
                let buffer = vb.vertices.as_ref().ok_or(INVALID)?;
                let wide = if name == "DrawIndexedPrimitive" {
                    self.resources
                        .get(&d.indices)
                        .filter(|ib| ib.format == 28)
                        .map(|ib| {
                            ib.wide_indices(c, a[4], prim.element_count(a[5]).map_err(status)?)
                        })
                        .transpose()?
                } else {
                    None
                };
                let draw = |dev: &mut Device| -> Result<()> {
                    if name == "DrawPrimitive" {
                        dev.draw(prim, buffer, a[1], a[2]).map_err(status)?
                    } else {
                        let ib = self.resources.get(&d.indices).ok_or(INVALID)?;
                        require(!ib.locked)?;
                        let mut range = IndexedDraw {
                            primitive: prim,
                            base_vertex: a[1] as i32,
                            vertices: a[2]..a[2].checked_add(a[3]).ok_or(INVALID)?,
                            start_index: a[4],
                            primitive_count: a[5],
                        };
                        if let Some(data) = &wide {
                            range.start_index = 0;
                            dev.draw_indexed(buffer, data, range)
                        } else {
                            dev.draw_index_buffer(buffer, &ib.indices, range)
                        }
                        .map_err(status)?;
                    }
                    Ok(())
                };
                if vb.transformed() {
                    let saved = (dev.view, dev.world, dev.projection, dev.lighting);
                    dev.view = pocket_gles::IDENTITY;
                    dev.world = pocket_gles::IDENTITY;
                    dev.projection = pocket_gles::IDENTITY;
                    // XYZRHW positions were normalized against the display at upload.
                    // Preserve pixel coordinates on smaller or larger targets.
                    if let Some(rt) = self.targets.colors.get(&self.targets.color) {
                        let (w, h) = dev.size();
                        let x = w as f32 / rt.target.width as f32;
                        let y = h as f32 / rt.target.height as f32;
                        dev.projection[0] = x;
                        dev.projection[5] = y;
                        dev.projection[12] = x - 1.;
                        dev.projection[13] = 1. - y;
                    }
                    dev.lighting = false;
                    let result = self.targets.render(dev, &d.states, vb.transformed(), draw);
                    (dev.view, dev.world, dev.projection, dev.lighting) = saved;
                    result?;
                } else {
                    self.targets
                        .render(dev, &d.states, vb.transformed(), draw)?
                }
            }
            _ => d.state(c, name, a)?,
        }
        Ok(0)
    }
}
impl Session {
    fn reset(&mut self, c: &mut CallCtx, params: u32) -> Result<u32> {
        let old = self.display.as_ref().ok_or(INVALID)?;
        require(
            !old.device.in_scene()
                && !self
                    .objects
                    .values()
                    .any(|o| o.kind == Kind::Surface && o.refs > 0)
                && self
                    .resources
                    .iter()
                    .all(|(id, r)| !r.locked && (r.pool != 0 || self.objects[id].refs == 0)),
        )?;
        let (mut next, pp) = Display::prepare(c, params, old.creation)?;
        let targets = targets::Targets::for_display(&next, pp[4])?;
        self.capture_targets().map_err(|_| INVALID)?;
        let old = self.display.as_ref().ok_or(INVALID)?;
        next.id = old.id;
        next.factory = old.factory;
        let mut replacements = Vec::new();
        for (&id, r) in &self.resources {
            if r.texture.is_some() && self.objects[&id].refs > 0 {
                let texture = old
                    .device
                    .copy_texture(r.texture.as_ref().ok_or(INVALID)?, &mut next.device)
                    .map_err(status)?;
                replacements.push((id, texture));
            }
        }
        write(c, params, &pp)?;
        for (id, texture) in replacements {
            self.resources.get_mut(&id).ok_or(INVALID)?.texture = Some(texture);
        }
        self.extra.swap_effect(next.id, pp[5]);
        self.display = Some(next);
        self.targets = targets;
        self.extra.reset();
        let dead: Vec<_> = self
            .objects
            .iter()
            .filter_map(|(&id, o)| (o.refs == 0 && o.kind != Kind::Device).then_some(id))
            .collect();
        for id in dead {
            self.collect(c, id)
        }
        Ok(0)
    }
}
