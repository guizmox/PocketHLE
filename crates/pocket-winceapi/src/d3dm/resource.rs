//! Guest lock storage stays in the original byte layout. Unlock converts
//! a complete buffer once, including any earlier partial writes.
use super::*;
mod surface;
use pocket_d3dm::{Texture, VertexBuffer, MAX_VERTICES};

pub(super) struct Resource {
    data: u32,
    len: u32,
    usage: u32,
    format: u32,
    ty: u32,
    pool: u32,
    priority: u32,
    pub stride: u32,
    size: (u32, u32),
    pub locked: bool,
    readonly: bool,
    dc: Option<(u32, u32)>,
    pub vertices: Option<VertexBuffer>,
    pub indices: pocket_gles::context::IndexBuffer,
    pub texture: Option<Texture>,
}

fn vertex_layout(fvf: u32) -> Result<(u32, u32)> {
    let pos = fvf & 7;
    let normal = fvf & 56;
    let sets = (fvf >> 8) & 7;
    if pos > 3
        || !matches!(normal, 0 | 8 | 16)
        || (pos >= 2 && normal != 0)
        || sets > MAX_STAGES as u32
    {
        return Err(UNAVAILABLE);
    }
    let mut allowed = 0x77f;
    for n in 0..sets {
        allowed |= 1 << (24 + 2 * n);
    }
    if fvf & !allowed != 0 {
        return Err(UNAVAILABLE);
    }
    let flags = (fvf & 0x740) | if normal != 0 { 8 } else { 0 };
    let stride = VertexBuffer::packed_stride(flags).map_err(status)? + if pos >= 2 { 4 } else { 0 };
    Ok((flags, stride))
}
fn vertices(fvf: u32, mut bytes: Vec<u8>, (w, h): (u32, u32)) -> Result<VertexBuffer> {
    let (flags, stride) = vertex_layout(fvf)?;
    let rhw = fvf & 7 >= 2;
    let mut dst = 0;
    for row in (0..bytes.len()).step_by(stride as usize) {
        let tex_start = stride as usize - ((flags >> 8) as usize) * 8;
        for offset in (0..stride as usize).step_by(4) {
            let from = row + offset;
            let raw = u32::from_le_bytes(bytes[from..from + 4].try_into().unwrap());
            let is_fixed = if offset < 12 || rhw && offset == 12 {
                matches!(fvf & 7, 1 | 2)
            } else if offset >= tex_start {
                fvf & (1 << (24 + ((offset - tex_start) / 8) * 2)) != 0
            } else {
                fvf & 16 != 0 && offset < 24
            };
            let value = if is_fixed {
                state::fixed(raw)
            } else {
                f32::from_bits(raw)
            };
            let bits = match (rhw, offset) {
                (true, 0) => (2. * value / w as f32 - 1.).to_bits(),
                (true, 4) => (1. - 2. * value / h as f32).to_bits(),
                (true, 12) => {
                    if value != 1. {
                        return Err(UNAVAILABLE);
                    }
                    continue;
                }
                _ if is_fixed => value.to_bits(),
                _ => raw,
            };
            bytes[dst..dst + 4].copy_from_slice(&bits.to_le_bytes());
            dst += 4;
        }
    }
    bytes.truncate(dst);
    VertexBuffer::from_packed(flags, bytes).map_err(status)
}
fn rgba(format: u32, mut bytes: Vec<u8>) -> Result<Vec<u8>> {
    if format == 4 {
        let mut out = Vec::new();
        out.try_reserve_exact(bytes.len() * 2).map_err(|_| OOM)?;
        for pixel in bytes.chunks_exact(2) {
            let v = u16::from_le_bytes([pixel[0], pixel[1]]);
            let (r, g, b) = ((v >> 11) as u8, ((v >> 5) & 63) as u8, (v & 31) as u8);
            out.extend_from_slice(&[r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2, 255]);
        }
        return Ok(out);
    }
    for pixel in bytes.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        if format == 3 {
            pixel[3] = 255;
        }
    }
    Ok(bytes)
}
impl Resource {
    pub fn transformed(&self) -> bool {
        self.format & 7 >= 2
    }
    fn lock(&mut self, c: &mut CallCtx, p: u32, off: u32, flags: u32) -> Result<()> {
        require(
            !self.locked
                && flags & !15 == 0
                && !(flags & 1 != 0 && (flags & 12 != 0 || self.usage & 128 != 0)),
        )?;
        let address = self.data.checked_add(off).ok_or(INVALID)?;
        if self.ty == 3 {
            write(c, p, &[self.size.0 * self.stride, address])?
        } else {
            write(c, p, &[address])?
        }
        self.locked = true;
        self.readonly = flags & 1 != 0;
        Ok(())
    }
    fn upload(&mut self, c: &mut CallCtx, d: &mut Display, id: u32) -> Result<()> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(self.len as usize)
            .map_err(|_| OOM)?;
        bytes.resize(self.len as usize, 0);
        c.cpu
            .read_mem_into(self.data, &mut bytes)
            .map_err(|_| INVALID)?;
        match self.ty {
            6 => {
                let data = vertices(self.format, bytes, d.device.size())?;
                d.device
                    .commit_vertices(&mut self.vertices, data)
                    .map_err(status)?;
            }
            7 => {
                let mut indices = Vec::new();
                indices
                    .try_reserve_exact(bytes.len() / 2)
                    .map_err(|_| OOM)?;
                indices.extend(
                    bytes
                        .chunks_exact(2)
                        .map(|p| u16::from_le_bytes([p[0], p[1]])),
                );
                d.device
                    .commit_indices(&mut self.indices, indices)
                    .map_err(status)?;
            }
            _ => {
                let texture = d
                    .device
                    .upload_rgba(self.size.0, self.size.1, rgba(self.format, bytes)?)
                    .map_err(status)?;
                if let Some(old) = self.texture.replace(texture) {
                    let _ = d.device.release_texture(old);
                }
                for (stage, &bound) in d.textures.iter().enumerate() {
                    if bound == id {
                        d.device
                            .bind_texture(stage, self.texture.as_ref())
                            .map_err(status)?;
                    }
                }
            }
        }
        Ok(())
    }
}
impl Session {
    pub(super) fn create_resource(
        &mut self,
        c: &mut CallCtx,
        name: &str,
        a: [u32; 8],
    ) -> Result<()> {
        let tex = name == "CreateTexture";
        let out = if tex { a[6] } else { a[4] };
        write(c, out, &[0])?;
        let (kind, ty, format, usage, pool, stride, len, size) = if tex {
            if a[2] != 1 || !matches!(a[4], 2..=4) {
                return Err(UNAVAILABLE);
            }
            require((1..=2048).contains(&a[0]) && (1..=2048).contains(&a[1]))?;
            let bpp = if a[4] == 4 { 2 } else { 4 };
            (
                Kind::Texture,
                3,
                a[4],
                a[3],
                a[5],
                bpp,
                a[0] * a[1] * bpp,
                (a[0], a[1]),
            )
        } else {
            let (kind, ty, stride) = if name == "CreateVertexBuffer" {
                let stride = vertex_layout(a[2])?.1;
                require(a[0] / stride <= MAX_VERTICES as u32)?;
                (Kind::Vertex, 6, stride)
            } else {
                if a[2] != 27 {
                    return Err(UNAVAILABLE);
                }
                (Kind::Index, 7, 2)
            };
            require(a[0] != 0 && a[0].is_multiple_of(stride))?;
            (kind, ty, a[2], a[1], a[3], stride, a[0], (0, 0))
        };
        if pool > 1 || (tex && pool == 0) || usage & !(if tex { 0x38 } else { 0xb0 }) != 0 {
            return Err(UNAVAILABLE);
        }
        // Bound both guest shadow memory and derived renderer allocations.
        if self
            .resources
            .values()
            .map(|r| u64::from(r.len))
            .sum::<u64>()
            + u64::from(len)
            > 32 << 20
        {
            return Err(OOM);
        }
        let mut vertices = None;
        let mut indices = Default::default();
        if pool == 0 {
            let dev = &mut self.display.as_mut().ok_or(INVALID)?.device;
            if !dev.gpu_active() {
                return Err(UNAVAILABLE);
            }
            let count = (len / stride) as usize;
            if kind == Kind::Vertex {
                vertices = Some(
                    dev.reserve_vertices(vertex_layout(format)?.0, count)
                        .map_err(status)?,
                );
            } else {
                indices = dev.reserve_indices(count).map_err(status)?;
            }
        }
        let id = self.publish(c, kind, len, out)?;
        let data = id + (kind.methods().len() as u32 + 1) * 4;
        self.resources.insert(
            id,
            Resource {
                data,
                len,
                format,
                ty,
                usage,
                priority: 0,
                stride,
                size,
                locked: false,
                readonly: false,
                dc: None,
                vertices,
                indices,
                pool,
                texture: None,
            },
        );
        Ok(())
    }
    pub(super) fn bind(&mut self, c: &mut CallCtx, name: &str, a: [u32; 8]) -> Result<()> {
        let d = self.display.as_mut().ok_or(INVALID)?;
        let (slot, id, ty) = match name {
            "SetStreamSource" => {
                require(a[0] == 0)?;
                (&mut d.stream, a[1], 6)
            }
            "SetIndices" => (&mut d.indices, a[0], 7),
            _ => (d.textures.get_mut(a[0] as usize).ok_or(INVALID)?, a[1], 3),
        };
        let r = self.resources.get(&id);
        if id != 0 {
            let r = r.ok_or(INVALID)?;
            require(r.ty == ty && (ty != 6 || a[2] == r.stride))?;
        }
        if ty == 3 {
            let texture = r.map(|r| r.texture.as_ref().ok_or(INVALID)).transpose()?;
            d.device
                .bind_texture(a[0] as usize, texture)
                .map_err(status)?;
        }
        let old = std::mem::replace(slot, id);
        if old != id {
            self.collect(c, old)
        }
        Ok(())
    }
    pub(super) fn resource_call(
        &mut self,
        c: &mut CallCtx,
        id: u32,
        name: &str,
        a: [u32; 8],
    ) -> Result<u32> {
        let d = self.display.as_mut().ok_or(INVALID)?;
        let r = self.resources.get_mut(&id).ok_or(INVALID)?;
        match name {
            "GetDevice" => {
                let dev = d.id;
                return self.return_ref(c, a[0], dev);
            }
            "GetType" => return Ok(r.ty),
            "SetPriority" => return Ok(std::mem::replace(&mut r.priority, a[0])),
            "GetPriority" => return Ok(r.priority),
            "GetLevelCount" => return Ok(1),
            "GetLOD" | "SetLOD" | "PreLoad" => {}
            "GetDesc" if r.ty == 6 => write(c, a[0], &[29, 6, r.usage, r.pool, r.len, r.format])?,
            "GetDesc" => write(c, a[0], &[r.format, 7, r.usage, r.pool, r.len])?,
            "GetLevelDesc" if a[0] == 0 => write(
                c,
                a[1],
                &[r.format, 3, r.usage, r.pool, r.len, 0, r.size.0, r.size.1],
            )?,
            "Lock" => {
                require(a[0] < r.len && a[1] <= r.len - a[0])?;
                r.lock(c, a[2], a[0], a[3])?
            }
            "LockRect" if a[0] == 0 => {
                let (w, h) = r.size;
                let [x, y, right, bottom] = if a[2] == 0 {
                    [0, 0, w, h]
                } else {
                    read(c, a[2])?
                };
                require(x < right && right <= w && y < bottom && bottom <= h)?;
                r.lock(c, a[1], (y * w + x) * r.stride, a[3])?
            }
            "Unlock" | "UnlockRect" => {
                require(r.locked && r.dc.is_none() && a[0] == 0)?;
                r.locked = false;
                if !r.readonly {
                    r.upload(c, d, id)?;
                }
            }
            _ => return Err(UNAVAILABLE),
        }
        Ok(0)
    }
}
