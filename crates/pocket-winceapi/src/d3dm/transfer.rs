//! CPU-visible surface transfers. Resolve GPU data only at a read/write boundary.
//! Stage the complete destination so a bad trailing RECT cannot partially commit.
use super::*;
use image::{imageops, GenericImage, GenericImageView, RgbaImage};
use pocket_kernel::framebuffer::pack_rgb565;

pub(super) fn rect(c: &mut CallCtx, p: u32, (w, h): (u32, u32)) -> Result<[u32; 4]> {
    let [x, y, r, b] = if p == 0 { [0, 0, w, h] } else { read(c, p)? };
    require(x < r && r <= w && y < b && b <= h)?;
    Ok([x, y, r - x, b - y])
}
pub(super) fn present_rgba(
    c: &mut CallCtx,
    pixels: &[u8],
    region: Option<device::Region>,
) -> Result<()> {
    let mut packed = Vec::new();
    packed
        .try_reserve_exact(pixels.len() / 2)
        .map_err(|_| OOM)?;
    for pixel in pixels.chunks_exact(4) {
        packed.extend_from_slice(&pack_rgb565(pixel[0], pixel[1], pixel[2]).to_le_bytes());
    }
    device::present_pixels(c, &packed, region)
}
fn pack(img: &RgbaImage, fmt: u32) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(if fmt == 4 { img.len() / 2 } else { img.len() })
        .map_err(|_| OOM)?;
    for pixel in img.pixels() {
        let [r, g, b, a] = pixel.0;
        if fmt == 4 {
            bytes.extend_from_slice(&pack_rgb565(r, g, b).to_le_bytes())
        } else {
            bytes.extend_from_slice(&[b, g, r, if fmt == 3 { 255 } else { a }])
        }
    }
    Ok(bytes)
}
fn copy_rects(c: &mut CallCtx, a: [u32; 8], src: &RgbaImage, dst: &mut RgbaImage) -> Result<()> {
    require(a[2] <= 4096 && (a[2] == 0) == (a[1] == 0))?;
    let mut budget = 16_777_216u32;
    for i in 0..a[2].max(1) {
        let [x, y, w, h] = rect(
            c,
            a[1].checked_add(i * 16).ok_or(INVALID)?,
            src.dimensions(),
        )?;
        let [dx, dy] = if a[4] == 0 {
            [x, y]
        } else {
            read(c, a[4].checked_add(i * 8).ok_or(INVALID)?)?
        };
        require(dx <= dst.width().saturating_sub(w) && dy <= dst.height().saturating_sub(h))?;
        budget = budget.checked_sub(w * h).ok_or(OOM)?;
        dst.copy_from(&*src.view(x, y, w, h), dx, dy)
            .map_err(|_| INVALID)?;
    }
    Ok(())
}
impl Session {
    fn image(&mut self, c: &mut CallCtx, id: u32) -> Result<(u32, RgbaImage)> {
        require(id != 0)?;
        let dev = &mut self.display.as_mut().ok_or(INVALID)?.device;
        let key = if id == self.targets.back { 0 } else { id };
        let (w, h, fmt, bytes) = if self.targets.samples.count(key) != 0 {
            let ((w, h), fmt) = if key == 0 {
                (dev.size(), 4)
            } else {
                let target = self.targets.colors.get(&key).ok_or(INVALID)?;
                ((target.target.width, target.target.height), target.format)
            };
            (w, h, fmt, self.targets.samples.resolve(dev, key)?)
        } else if id == self.targets.back {
            let (w, h) = dev.size();
            let mut bytes = vec![0; (w * h * 2) as usize];
            dev.read_back_buffer(&mut bytes).map_err(status)?;
            (w, h, 4, resource::rgba(4, bytes)?)
        } else if let Some(&(parent, level)) = self.surfaces.get(&id) {
            let r = self.resources.get(&parent).ok_or(INVALID)?;
            require(!r.locked && matches!(r.format, 2..=4))?;
            let (w, h, _, _) = r.level(level)?;
            let bytes = if let Some(t) = &r.texture {
                let mut bytes = vec![0; (w * h * 4) as usize];
                dev.read_level(t, level, &mut bytes).map_err(status)?;
                bytes
            } else {
                r.decode_level(c, level, None)?
            };
            (w, h, r.format, bytes)
        } else {
            let color = self.targets.colors.get(&id).ok_or(INVALID)?;
            (
                color.target.width,
                color.target.height,
                color.format,
                color.target.color.clone(),
            )
        };
        Ok((fmt, RgbaImage::from_raw(w, h, bytes).ok_or(INVALID)?))
    }
    fn store(&mut self, c: &mut CallCtx, id: u32, fmt: u32, img: RgbaImage) -> Result<()> {
        let d = self.display.as_mut().ok_or(INVALID)?;
        let bytes = pack(&img, fmt)?;
        if id == self.targets.back {
            return d.device.write_back_buffer(&bytes).map_err(status);
        }
        if let Some(&(parent, level)) = self.surfaces.get(&id) {
            let r = self.resources.get_mut(&parent).ok_or(INVALID)?;
            r.write_level(c, d, level, &bytes, self.extra.images.contains(&parent))?;
            self.extra.clean.remove(&parent);
            if r.usage & 1 != 0 {
                d.device.discard_cached_textures(&[r
                    .texture
                    .as_ref()
                    .ok_or(INVALID)?
                    .context_name()]);
            }
        }
        if let Some(color) = self.targets.colors.get_mut(&id) {
            d.device.release_attachment(id);
            color.target.color = resource::rgba(fmt, bytes)?;
        }
        Ok(())
    }
    fn update_texture(&mut self, c: &mut CallCtx, src: u32, dst: u32) -> Result<()> {
        let [Some(from), Some(to)] = self.resources.get_disjoint_mut([&src, &dst]) else {
            return Err(INVALID);
        };
        require(
            from.ty == 3
                && to.ty == 3
                && from.pool == 1
                && to.pool == 0
                && !from.locked
                && !to.locked
                && from.usage & 1 == 0
                && to.usage & 1 == 0
                && from.format == to.format
                && from.levels >= to.levels,
        )?;
        let offset = from.levels - to.levels;
        let (w, h, _, _) = from.level(offset)?;
        require((w, h) == to.size)?;
        if !self.extra.clean.contains(&src) {
            let d = self.display.as_mut().ok_or(INVALID)?;
            from.copy_levels(c, d, to, offset, self.extra.palette())?;
            self.extra.clean.insert(src);
        }
        Ok(())
    }
    pub(super) fn transfer(&mut self, c: &mut CallCtx, name: &str, a: [u32; 8]) -> Result<u32> {
        if name == "CreateImageSurface" {
            require(matches!(a[2], 2..=4))?;
            let id =
                self.create_resource(c, "CreateTexture", [a[0], a[1], 1, 16, a[2], 1, a[3], 0])?;
            self.extra.images.insert(id);
            let result = self.surface(c, id, 0, a[3]);
            self.release(c, id);
            return result;
        }
        if name == "UpdateTexture" {
            require(a[0] != a[1])?;
            self.update_texture(c, a[0], a[1])?;
            return Ok(0);
        }
        let id = match name {
            "CopyRects" => a[3],
            "StretchRect" => a[2],
            _ => a[0],
        };
        let key = if id == self.targets.back { 0 } else { id };
        if id != 0 && self.targets.samples.count(key) != 0 {
            require(name == "ColorFill")?;
            let dev = &mut self.display.as_mut().ok_or(INVALID)?.device;
            let size = if key == 0 {
                dev.size()
            } else {
                let t = &self.targets.colors.get(&key).ok_or(INVALID)?.target;
                (t.width, t.height)
            };
            let area = rect(c, a[1], size)?;
            self.targets.samples.run(dev, key, 0, None, |dev| {
                dev.clear_region(Some(a[2]), None, None, Some(area))
                    .map_err(status)
            })?;
            return Ok(0);
        }
        if name == "ColorFill" && id != 0 {
            let dev = &mut self.display.as_mut().ok_or(INVALID)?.device;
            if id == self.targets.back {
                let area = rect(c, a[1], dev.size())?;
                dev.clear_region(Some(a[2]), None, None, Some(area))
                    .map_err(status)?;
                return Ok(0);
            }
            if let Some(color) = self
                .targets
                .colors
                .get_mut(&id)
                .filter(|c| c.texture.is_none())
            {
                let area = rect(c, a[1], (color.target.width, color.target.height))?;
                let keys = pocket_gles::gpu::AttachmentKeys {
                    color: id,
                    depth: 0,
                    texture: None,
                };
                dev.with_target(keys, &mut color.target, |dev| {
                    dev.clear_region(Some(a[2]), None, None, Some(area))
                })
                .map_err(status)?
                .map_err(status)?;
                return Ok(0);
            }
        }
        if [a[0], id].into_iter().any(|key| {
            self.targets.colors.contains_key(&key)
                || self.surfaces.get(&key).is_some_and(|(owner, _)| {
                    self.resources.get(owner).is_some_and(|r| r.usage & 1 != 0)
                })
        }) {
            self.capture_targets().map_err(|_| INVALID)?;
        }
        let (fmt, mut dst) = self.image(c, id)?;
        match name {
            "ColorFill" => {
                let [x, y, w, h] = rect(c, a[1], dst.dimensions())?;
                let [b, g, r, alpha] = a[2].to_le_bytes();
                for row in y..y + h {
                    for col in x..x + w {
                        dst.put_pixel(col, row, image::Rgba([r, g, b, alpha]))
                    }
                }
            }
            "GetFrontBuffer" => {
                let fb = c.kernel.framebuffer.cpu().map_err(|_| INVALID)?;
                require(
                    dst.dimensions() == (fb.width, fb.height)
                        && self
                            .surfaces
                            .get(&id)
                            .is_some_and(|(owner, _)| self.extra.images.contains(owner)),
                )?;
                dst = RgbaImage::from_raw(
                    fb.width,
                    fb.height,
                    resource::rgba(
                        4,
                        fb.presentation_rgb565_unadjusted().ok_or(INVALID)?.to_vec(),
                    )?,
                )
                .ok_or(INVALID)?;
            }
            "CopyRects" | "StretchRect" => {
                require(id != a[0])?;
                let (from, src) = self.image(c, a[0])?;
                if name == "CopyRects" {
                    require(from == fmt)?;
                    copy_rects(c, a, &src, &mut dst)?
                } else {
                    let [x, y, w, h] = rect(c, a[1], src.dimensions())?;
                    let [dx, dy, dw, dh] = rect(c, a[3], dst.dimensions())?;
                    let filter = match a[4] {
                        0 | 1 => imageops::FilterType::Nearest,
                        2 => imageops::FilterType::Triangle,
                        _ => return Err(UNAVAILABLE),
                    };
                    let view = src.view(x, y, w, h);
                    if (w, h) == (dw, dh) {
                        dst.copy_from(&*view, dx, dy)
                    } else {
                        dst.copy_from(&imageops::resize(&*view, dw, dh, filter), dx, dy)
                    }
                    .map_err(|_| INVALID)?;
                }
            }
            _ => return Err(UNAVAILABLE),
        }
        self.store(c, id, fmt, dst)?;
        Ok(0)
    }
    pub(super) fn create_chain(&mut self, c: &mut CallCtx, a: [u32; 8]) -> Result<u32> {
        write(c, a[1], &[0])?;
        let mut pp = read::<11>(c, a[0])?;
        let (w, h) = self.display.as_ref().ok_or(INVALID)?.device.size();
        if pp[6] == 0
            || pp[7] != 0
            || pp[3] > 1
            || !targets::samples::supported(pp[4])
            || pp[4] != 0 && pp[5] != 1
            || !(1..=4).contains(&pp[5])
            || pp[9] != 0
            || pp[10] > 1
        {
            return Err(UNAVAILABLE);
        }
        for (v, default) in pp[..3].iter_mut().zip([w, h, 4]) {
            if *v != 0 && *v != default {
                return Err(UNAVAILABLE);
            }
            *v = default
        }
        pp[3] = 1;
        write(c, a[0], &pp)?;
        let chain = self.allocate(c, Kind::SwapChain, 0)?;
        let result = self.create_color(c, w, h, 4);
        let back = match result {
            Ok(id) => id,
            Err(hr) => {
                self.remove(c, chain);
                return Err(hr);
            }
        };
        if let Err(hr) = self.targets.add_samples(back, (w, h), 4, pp[4]) {
            self.remove(c, back);
            self.remove(c, chain);
            return Err(hr);
        }
        self.extra.chains.insert(chain, back);
        self.extra.swap_effect(chain, pp[5]);
        if let Err(hr) = write(c, a[1], &[chain]) {
            self.release(c, chain);
            return Err(hr);
        }
        Ok(0)
    }
    pub(super) fn chain_call(
        &mut self,
        c: &mut CallCtx,
        id: u32,
        name: &str,
        a: [u32; 8],
    ) -> Result<u32> {
        let back = *self.extra.chains.get(&id).ok_or(INVALID)?;
        match name {
            "GetBackBuffer" => {
                require(a[..2] == [0, 0])?;
                self.return_ref(c, a[2], back)
            }
            "Present" => {
                require(!self.display.as_ref().ok_or(INVALID)?.device.in_scene())?;
                let region = device::Region::read(c, a, self.extra.copy_swap.contains(&id))?;
                let dev = &mut self.display.as_mut().ok_or(INVALID)?.device;
                if self.targets.samples.count(back) != 0 {
                    let bytes = self.targets.samples.resolve(dev, back)?;
                    present_rgba(c, &bytes, region)?;
                } else {
                    let color = self.targets.colors.get_mut(&back).ok_or(INVALID)?;
                    dev.capture_color(back, &mut color.target)
                        .map_err(|_| INVALID)?;
                    present_rgba(c, &color.target.color, region)?;
                }
                Ok(0)
            }
            _ => Err(UNAVAILABLE),
        }
    }
}
