//! D3DMPRESENT_PARAMETERS, adapter queries and the single display device.
use super::*;
use pocket_d3dm::{IndexedDraw, Primitive, MAX_LIGHTS};

pub(super) struct Display {
    pub id: u32,
    pub factory: u32,
    pub device: Device,
    pub stream: u32,
    pub indices: u32,
    pub textures: [u32; MAX_STAGES],
    pub states: [u32; 64],
    creation: [u32; 4],
}
impl Display {
    pub fn bound(&self, id: u32) -> bool {
        self.stream == id || self.indices == id || self.textures.contains(&id)
    }
    fn present(&mut self, c: &mut CallCtx) -> Result<()> {
        let fb = &mut c.kernel.framebuffer;
        require(self.device.size() == (fb.width, fb.height))?;
        self.device.present().map_err(status)?;
        let (_, _, pixels) = self.device.frame().ok_or(INVALID)?;
        pocket_kernel::framebuffer::gapi_memory::discard(c.cpu).map_err(|_| INVALID)?;
        fb.overwrite_rgb565(|dst, _| {
            dst.copy_from_slice(pixels);
            None
        });
        fb.observe_ips();
        Ok(())
    }
}
fn adapter(display: Option<&Display>) -> pocket_gles::RendererInfo {
    if let Some(d) = display {
        return d.device.renderer_info().clone();
    }
    let (gpu, scale) = crate::gles::renderer_policy();
    pocket_d3dm::probe_renderer(gpu, scale)
}
fn identifier(c: &mut CallCtx, p: u32, description: &str) -> Result<()> {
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
    c.cpu
        .check_guest_access(p, info.len() as u32, pocket_cpu::Prot::WRITE)
        .map_err(|_| INVALID)?;
    c.cpu.write_mem(p, &info).map_err(|_| INVALID)
}
fn caps(c: &mut CallCtx, p: u32, hw: pocket_gles::Acceleration) -> Result<()> {
    // D3DMCAPS is 39 DWORDs including DeviceType and AdapterOrdinal.
    // System vertex/index buffers, single-level lockable system textures.
    let mut words = [0; 39];
    words[2] = 1;
    words[3] = 0x1000_0004; // native float and texture
    words[4] = 0x0004_0550;
    if hw.rasterization {
        words[3] |= 0x80000;
        words[4] |= 0x280;
    }
    if hw.transform_and_light {
        words[3] |= 0x10000;
    }
    words[14] = 0x03000300; // point and linear min/mag
    words[16] = 0x15; // independent wrap/clamp
    words[5] = 0x67; // culling, alpha blend and alpha comparison
    words[7] = 8; // less or equal
    words[8] = 0x3ff;
    words[9] = 0x3ff;
    words[11] = 0xff;
    words[12] = 0x4008; // Gouraud color and alpha
    words[13] = 4; // texture alpha
    words[18] = 2048;
    words[19] = 2048;
    words[22] = 1;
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
                identifier(c, a[2], &adapter(self.display.as_ref()).name)?
            }
            "GetAdapterDisplayMode" => mode(c, a[1])?,
            "EnumAdapterModes" if a[1] == 0 => mode(c, a[2])?,
            "GetDeviceCaps" if a[1] == 0 => {
                caps(c, a[2], adapter(self.display.as_ref()).acceleration)?
            }
            "CheckDeviceType"
                if a[1] == 0 && a[2] == 4 && (a[3] == 4 || a[3] == 0 && a[4] != 0) => {}
            "CheckDeviceMultiSampleType" if a[1] == 0 && a[2] == 4 && a[4] == 0 => {}
            "CheckDepthStencilMatch" if a[1..5] == [0, 4, 4, 24] => {}
            "CheckDeviceFormat"
                if a[1..4] == [0, 4, 0]
                    && matches!((a[4], a[5]), (3, 2..=4) | (6, 29) | (7, 27)) => {}
            "CreateDevice" => {
                write(c, a[5], &[0])?;
                require(a[1] == 0 && self.display.is_none())?;
                let mut pp = read::<11>(c, a[4])?;
                let size = (c.kernel.framebuffer.width, c.kernel.framebuffer.height);
                if pp[6] != 0 {
                    if pp[0] == 0 {
                        pp[0] = size.0
                    }
                    if pp[1] == 0 {
                        pp[1] = size.1
                    }
                    if pp[2] == 0 {
                        pp[2] = 4
                    }
                }
                if (pp[0], pp[1]) != size
                    || pp[2] != 4
                    || pp[3] > 1
                    || pp[4] != 0
                    || !(1..=4).contains(&pp[5])
                    || pp[7] != 0 && pp[8] != 24
                    || pp[9] != 0
                    || pp[10] > 1
                    || a[3] != 0
                {
                    return Err(UNAVAILABLE);
                }
                pp[3] = 1;
                let (gpu, scale) = crate::gles::renderer_policy();
                let mut device = Device::new(size, gpu, scale).map_err(status)?;
                if pp[7] != 0 {
                    device.enable_depth_surface();
                }
                write(c, a[4], &pp)?;
                self.add_ref(id)?;
                let ptr = match self.publish(c, Kind::Device, 0, a[5]) {
                    Ok(p) => p,
                    Err(e) => {
                        self.release(c, id);
                        return Err(e);
                    }
                };
                let mut states = [0; 64];
                for (k, v) in [
                    (48, u32::from(pp[7] != 0)),
                    (2, 1),
                    (5, 2),
                    (6, 1),
                    (7, 3),
                    (8, 4),
                    (10, 8),
                    (37, 1),
                    (41, 1),
                ] {
                    states[k] = v;
                }
                self.display = Some(Display {
                    id: ptr,
                    factory: id,
                    device,
                    stream: 0,
                    indices: 0,
                    textures: [0; MAX_STAGES],
                    states,
                    creation: [a[0], a[1], a[2], a[3]],
                });
            }
            _ => return Err(UNAVAILABLE),
        }
        Ok(0)
    }

    pub(super) fn device_call(&mut self, c: &mut CallCtx, name: &str, a: [u32; 8]) -> Result<u32> {
        let d = self.display.as_mut().ok_or(INVALID)?;
        let dev = &mut d.device;
        match name {
            "TestCooperativeLevel" => {}
            "GetAvailablePoolMem" => return Ok(0),
            "GetDirect3D" => {
                let id = d.factory;
                return self.return_ref(c, a[0], id);
            }
            "GetDeviceCaps" => caps(c, a[0], dev.renderer_info().acceleration)?,
            "GetDisplayMode" => mode(c, a[0])?,
            "GetCreationParameters" => write(c, a[0], &d.creation)?,
            "BeginScene" => dev.begin_scene().map_err(status)?,
            "EndScene" => dev.end_scene().map_err(status)?,
            "Present" => d.present(c)?,
            "Clear" => {
                if a[0] != 0 || a[1] != 0 || !(1..=3).contains(&a[2]) {
                    return Err(UNAVAILABLE);
                }
                dev.clear(
                    (a[2] & 1 != 0).then_some(a[3]),
                    (a[2] & 2 != 0).then(|| f32::from_bits(a[4])),
                )
                .map_err(status)?;
            }
            "CreateVertexBuffer" | "CreateIndexBuffer" | "CreateTexture" => {
                self.create_resource(c, name, a)?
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
                let draw = |dev: &mut Device| -> Result<()> {
                    if name == "DrawPrimitive" {
                        dev.draw(prim, buffer, a[1], a[2]).map_err(status)?
                    } else {
                        let ib = self.resources.get(&d.indices).ok_or(INVALID)?;
                        require(!ib.locked)?;
                        dev.draw_index_buffer(
                            buffer,
                            &ib.indices,
                            IndexedDraw {
                                primitive: prim,
                                base_vertex: a[1] as i32,
                                vertices: a[2]..a[2].checked_add(a[3]).ok_or(INVALID)?,
                                start_index: a[4],
                                primitive_count: a[5],
                            },
                        )
                        .map_err(status)?;
                    }
                    Ok(())
                };
                if vb.transformed() {
                    let saved = (dev.view, dev.world, dev.projection, dev.lighting);
                    dev.view = pocket_gles::IDENTITY;
                    dev.world = pocket_gles::IDENTITY;
                    dev.projection = pocket_gles::IDENTITY;
                    dev.lighting = false;
                    let result = draw(dev);
                    (dev.view, dev.world, dev.projection, dev.lighting) = saved;
                    result?;
                } else {
                    draw(dev)?
                }
            }
            _ => d.state(c, name, a)?,
        }
        Ok(0)
    }
}
