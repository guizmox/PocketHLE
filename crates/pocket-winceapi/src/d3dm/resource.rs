//! Guest lock storage stays in the original byte layout. Unlock converts
//! a complete buffer once, including any earlier partial writes.
use super::*;
mod process;
mod surface;
use pocket_d3dm::{Texture, VertexBuffer, MAX_VERTICES};

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Resource {
    pub levels: u32,
    pub locked_level: u32,
    data: u32,
    len: u32,
    pub usage: u32,
    pub format: u32,
    pub ty: u32,
    pub pool: u32,
    priority: u32,
    pub stride: u32,
    pub size: (u32, u32),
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
    let flags = if pos >= 2 {
        flags | pocket_d3dm::HOMOGENEOUS
    } else {
        flags
    };
    let stride = VertexBuffer::packed_stride(flags).map_err(status)?;
    Ok((flags, stride))
}
fn vertices(fvf: u32, mut bytes: Vec<u8>, (w, h): (u32, u32)) -> Result<VertexBuffer> {
    let (flags, stride) = vertex_layout(fvf)?;
    let rhw = fvf & 7 >= 2;
    let tex_start = stride as usize - (((flags >> 8) & 7) as usize) * 8;
    for row in bytes.chunks_exact_mut(stride as usize) {
        for (i, word) in row.chunks_exact_mut(4).enumerate() {
            let offset = i * 4;
            let fixed = if offset < 12 || rhw && offset == 12 {
                matches!(fvf & 7, 1 | 2)
            } else if offset >= tex_start {
                fvf & (1 << (24 + ((offset - tex_start) / 8) * 2)) != 0
            } else {
                fvf & 16 != 0 && offset < 24
            };
            if fixed {
                let bits = u32::from_le_bytes((*word).try_into().map_err(|_| INVALID)?);
                word.copy_from_slice(&state::fixed(bits).to_le_bytes());
            }
        }
        if rhw {
            let mut v = [0.; 4];
            for (p, word) in v.iter_mut().zip(row.chunks_exact(4)) {
                *p = f32::from_le_bytes(word.try_into().map_err(|_| INVALID)?);
            }
            let [x, y, z, inv] = v;
            // A partial buffer upload may leave untouched slots zero-initialized.
            if inv == 0. && row.iter().all(|b| *b == 0) {
                continue;
            }
            require(inv != 0. && inv.is_finite())?;
            let q = inv.recip();
            for (word, p) in row.chunks_exact_mut(4).zip([
                (2. * x / w as f32 - 1.) * q,
                (1. - 2. * y / h as f32) * q,
                z * q,
                q,
            ]) {
                word.copy_from_slice(&p.to_le_bytes());
            }
        }
    }
    VertexBuffer::from_packed(flags, bytes).map_err(status)
}
pub(super) fn rgba(format: u32, mut bytes: Vec<u8>) -> Result<Vec<u8>> {
    if format == 4 {
        let mut out = Vec::new();
        out.try_reserve_exact(bytes.len() * 2).map_err(|_| OOM)?;
        for pixel in bytes.chunks_exact(2) {
            let v = u16::from_le_bytes([pixel[0], pixel[1]]);
            out.extend_from_slice(&pocket_kernel::framebuffer::rgb565_to_rgba8888(v).to_le_bytes());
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
fn mip(size: (u32, u32), stride: u32, level: u32) -> (u32, u32, u32, u32) {
    let (mut w, mut h) = size;
    let mut offset = 0;
    for _ in 0..level {
        offset += w * h * stride;
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    (w, h, offset, w * h * stride)
}
impl Resource {
    pub fn level(&self, n: u32) -> Result<(u32, u32, u32, u32)> {
        require(n < self.levels)?;
        Ok(mip(self.size, self.stride, n))
    }
    fn read_bytes(&self, c: &mut CallCtx, offset: u32, len: u32) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len as usize).map_err(|_| OOM)?;
        bytes.resize(len as usize, 0);
        c.cpu
            .read_mem_into(self.data.checked_add(offset).ok_or(INVALID)?, &mut bytes)
            .map_err(|_| INVALID)?;
        Ok(bytes)
    }
    pub(super) fn decode_level(
        &self,
        c: &mut CallCtx,
        level: u32,
        palette: Option<&[u32]>,
    ) -> Result<Vec<u8>> {
        let (_, _, offset, len) = self.level(level)?;
        let bytes = self.read_bytes(c, offset, len)?;
        if self.format != 12 {
            return rgba(self.format, bytes);
        }
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(bytes.len() * 4).map_err(|_| OOM)?;
        for index in bytes {
            let rgb = palette.map_or(0, |p| p[index as usize]);
            pixels.extend_from_slice(&(rgb | 0xff000000).to_le_bytes());
        }
        Ok(pixels)
    }

    pub fn transformed(&self) -> bool {
        self.format & 7 >= 2
    }
    fn lock(&mut self, c: &mut CallCtx, p: u32, off: u32, flags: u32, level: u32) -> Result<()> {
        require(
            !self.locked
                && flags & !15 == 0
                && !(flags & 1 != 0 && (flags & 12 != 0 || self.usage & 128 != 0)),
        )?;
        let address = self.data.checked_add(off).ok_or(INVALID)?;
        if self.ty == 3 {
            write(c, p, &[self.level(level)?.0 * self.stride, address])?
        } else {
            write(c, p, &[address])?
        }
        self.locked_level = level;
        self.locked = true;
        self.readonly = flags & 1 != 0;
        Ok(())
    }
    fn upload(&mut self, c: &mut CallCtx, d: &mut Display, palette: Option<&[u32]>) -> Result<()> {
        if self.ty == 3 {
            if let Some(texture) = &self.texture {
                // A lock covers exactly one level. Keep the existing binding and other levels.
                let pixels = self.decode_level(c, self.locked_level, palette)?;
                return d
                    .device
                    .update_level(texture, self.locked_level, &pixels)
                    .map_err(status);
            }
            let chain = (0..self.levels)
                .map(|i| self.decode_level(c, i, palette))
                .collect::<Result<_>>()?;
            self.texture = Some(
                d.device
                    .upload_levels(self.size.0, self.size.1, chain)
                    .map_err(status)?,
            );
            return Ok(());
        }
        let bytes = self.read_bytes(c, 0, self.len)?;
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
            _ => return Err(INVALID),
        }
        Ok(())
    }
}
impl Session {
    // Both pools require guest-visible lock storage.
    pub(super) fn available_resource_bytes(&self) -> u32 {
        self.resources
            .values()
            .fold(32u32 << 20, |remaining, r| remaining.saturating_sub(r.len))
    }
    pub(super) fn create_resource(
        &mut self,
        c: &mut CallCtx,
        name: &str,
        a: [u32; 8],
    ) -> Result<u32> {
        let tex = name == "CreateTexture";
        let out = if tex { a[6] } else { a[4] };
        write(c, out, &[0])?;
        let mut levels = 1;
        let (kind, ty, format, usage, pool, stride, len, size) = if tex {
            if !matches!(a[4], 2..=4 | 12) || a[4] == 12 && a[3] & 1 != 0 {
                return Err(UNAVAILABLE);
            }
            require((1..=2048).contains(&a[0]) && (1..=2048).contains(&a[1]))?;
            let max = a[0].max(a[1]).ilog2() + 1;
            levels = if a[2] == 0 { max } else { a[2] };
            require(levels <= max)?;
            let bpp = pixel_size(a[4]);
            (
                Kind::Texture,
                3,
                a[4],
                a[3],
                a[5],
                bpp,
                mip((a[0], a[1]), bpp, levels).2,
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
        if pool > 1
            || (tex && usage & 1 != 0 && usage & 0x10 != 0)
            || usage & !(if tex { 0x39 } else { 0xb0 }) != 0
        {
            return Err(UNAVAILABLE);
        }
        if len > self.available_resource_bytes() {
            return Err(OOM);
        }
        let mut vertices = None;
        let mut indices = Default::default();
        if pool == 0 && !tex {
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
                levels,
                locked_level: 0,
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
        if tex && usage & 1 != 0 {
            let result = self.resources.get_mut(&id).ok_or(INVALID)?.upload(
                c,
                self.display.as_mut().ok_or(INVALID)?,
                self.extra.palette(),
            );
            if let Err(hr) = result {
                self.remove(c, id);
                write(c, out, &[0])?;
                return Err(hr);
            }
        }
        Ok(id)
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
            require(
                self.surfaces
                    .get(&self.targets.color)
                    .is_none_or(|(owner, _)| *owner != id),
            )?;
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
            "GetLevelCount" => return Ok(r.levels),
            "GetLOD" | "SetLOD" | "PreLoad" => {}
            "GetDesc" if r.ty == 6 => write(c, a[0], &[29, 6, r.usage, r.pool, r.len, r.format])?,
            "GetDesc" => write(c, a[0], &[r.format, 7, r.usage, r.pool, r.len])?,
            "GetLevelDesc" => {
                let (w, h, _, len) = r.level(a[0])?;
                write(c, a[1], &[r.format, 1, r.usage, r.pool, len, 0, w, h])?
            }
            "Lock" => {
                require(a[0] < r.len && a[1] <= r.len - a[0])?;
                r.lock(c, a[2], a[0], a[3], 0)?
            }
            "AddDirtyRect" => {
                require(r.pool == 1 && r.usage & 1 == 0)?;
                transfer::rect(c, a[0], r.size)?;
                self.extra.clean.remove(&id);
            }
            "LockRect" => {
                require(r.usage & 1 == 0)?;
                let (w, h, offset, _) = r.level(a[0])?;
                let [x, y, _, _] = transfer::rect(c, a[2], (w, h))?;
                r.lock(c, a[1], offset + (y * w + x) * r.stride, a[3], a[0])?;
                if a[3] & 3 == 0 {
                    self.extra.clean.remove(&id);
                }
            }
            "Unlock" | "UnlockRect" => {
                require(r.locked && r.dc.is_none() && a[0] == r.locked_level)?;
                r.locked = false;
                if !r.readonly && !self.extra.images.contains(&id) {
                    r.upload(c, d, self.extra.palette())?;
                }
            }
            _ => return Err(UNAVAILABLE),
        }
        Ok(0)
    }
}

impl Resource {
    pub(super) fn restore(&mut self, dev: &mut Device, id: u32, kind: Kind) -> Result<u32> {
        let head = (kind.methods().len() as u32 + 1) * 4;
        require(
            id.checked_add(head) == Some(self.data)
                && self.len > 0
                && self.len <= 32 << 20
                && self.pool <= 1
                && self.levels > 0
                && self.locked_level < self.levels,
        )?;
        require(self.dc.is_none() || self.locked && self.ty == 3)?;
        let video = self.pool == 0;
        match (kind, self.ty) {
            (Kind::Texture, 3) => {
                let (w, h) = self.size;
                require(
                    (1..=2048).contains(&w)
                        && (1..=2048).contains(&h)
                        && self.levels <= w.max(h).ilog2() + 1
                        && matches!(self.format, 2..=4 | 12)
                        && (self.format != 12 || self.usage & 1 == 0)
                        && self.stride == pixel_size(self.format),
                )?;
                require(mip(self.size, self.stride, self.levels).2 == self.len)?;
                if let Some(t) = self.texture.as_mut() {
                    dev.restore_texture(t, Some((self.size, self.levels)))
                        .map_err(status)?
                }
            }
            (Kind::Vertex, 6) => {
                let (flags, stride) = vertex_layout(self.format)?;
                require(
                    self.stride == stride
                        && self.len.is_multiple_of(stride)
                        && self.len / stride <= MAX_VERTICES as u32,
                )?;
                dev.restore_vertices(
                    &mut self.vertices,
                    flags,
                    (self.len / stride) as usize,
                    video,
                )
                .map_err(status)?;
            }
            (Kind::Index, 7) => {
                let count = self.len as usize / 2;
                require(
                    self.stride == 2
                        && self.format == 27
                        && self.len.is_multiple_of(2)
                        && (self.indices.indices().is_empty()
                            || self.indices.indices().len() == count),
                )?;
                if video {
                    let mut replacement = dev.reserve_indices(count).map_err(status)?;
                    if !self.indices.indices().is_empty() {
                        dev.commit_indices(&mut replacement, self.indices.indices().to_vec())
                            .map_err(status)?;
                    }
                    self.indices = replacement;
                }
            }
            _ => return Err(INVALID),
        }
        Ok(self.len)
    }
}

fn pixel_size(fmt: u32) -> u32 {
    match fmt {
        4 => 2,
        12 => 1,
        _ => 4,
    }
}
impl Resource {
    pub(super) fn write_level(
        &mut self,
        c: &mut CallCtx,
        d: &mut Display,
        n: u32,
        bytes: &[u8],
        image: bool,
    ) -> Result<()> {
        let (_, _, offset, len) = self.level(n)?;
        require(bytes.len() == len as usize && !self.locked)?;
        c.cpu
            .write_mem(self.data.checked_add(offset).ok_or(INVALID)?, bytes)
            .map_err(|_| INVALID)?;
        if image {
            return Ok(());
        }
        self.locked_level = n;
        self.upload(c, d, None)
    }
    pub(super) fn copy_levels(
        &self,
        c: &mut CallCtx,
        d: &mut Display,
        to: &mut Self,
        first: u32,
        palette: Option<&[u32]>,
    ) -> Result<()> {
        let offset = self.level(first)?.2;
        let bytes = self.read_bytes(c, offset, to.len)?;
        c.cpu.write_mem(to.data, &bytes).map_err(|_| INVALID)?;
        to.refresh(c, d, palette)
    }
    pub(super) fn refresh(
        &mut self,
        c: &mut CallCtx,
        d: &mut Display,
        palette: Option<&[u32]>,
    ) -> Result<()> {
        let levels = if self.texture.is_none() {
            1
        } else {
            self.levels
        };
        for n in 0..levels {
            self.locked_level = n;
            self.upload(c, d, palette)?;
        }
        Ok(())
    }
}
