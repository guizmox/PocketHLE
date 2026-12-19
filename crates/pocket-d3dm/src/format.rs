//! D3DMFORMAT storage shared by COM surfaces, DDS and managed streams.
//! Pitches are bytes per block row, including the final partial block.
use crate::Error;
use pocket_gles::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub offset: u32,
    pub len: u32,
    block: u32,
    rows: u32,
    unit: u32,
}
impl Level {
    pub fn address(self, [x, y, w, h]: [u32; 4]) -> Result<u32, Error> {
        let r = x.checked_add(w).ok_or(Error::InvalidCall)?;
        let b = y.checked_add(h).ok_or(Error::InvalidCall)?;
        if w == 0
            || h == 0
            || r > self.width
            || b > self.height
            || !x.is_multiple_of(self.block)
            || !y.is_multiple_of(self.rows)
            || r != self.width && !r.is_multiple_of(self.block)
            || b != self.height && !b.is_multiple_of(self.rows)
        {
            return Err(Error::InvalidCall);
        }
        Ok(self.offset + y / self.rows * self.pitch + x / self.block * self.unit)
    }
}
pub fn unit(fmt: u32) -> Result<u32, Error> {
    match fmt {
        1 => Ok(3),
        2 | 3 | 14 | 15 => Ok(4),
        4..=7 | 9..=11 => Ok(2),
        8 | 12 | 13 => Ok(1),
        16 => Ok(8),
        17..=20 => Ok(16),
        _ => Err(Error::Unsupported),
    }
}
pub fn levels((w, h): (u32, u32), requested: u32) -> Result<u32, Error> {
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
        return Err(Error::InvalidCall);
    }
    let n = w.max(h).ilog2() + 1;
    match requested {
        0 => Ok(n),
        v if v <= n => Ok(v),
        _ => Err(Error::InvalidCall),
    }
}
pub fn level(fmt: u32, size: (u32, u32), index: u32) -> Result<Level, Error> {
    if index >= levels(size, 0)? {
        return Err(Error::InvalidCall);
    }
    let unit = unit(fmt)?;
    let (block, rows) = match fmt {
        14 | 15 => (2, 1),
        16..=20 => (4, 4),
        _ => (1, 1),
    };
    let mut offset = 0;
    for n in 0..=index {
        let (width, height) = ((size.0 >> n).max(1), (size.1 >> n).max(1));
        let pitch = width.div_ceil(block) * unit;
        let len = pitch * height.div_ceil(rows);
        if n == index {
            return Ok(Level {
                width,
                height,
                pitch,
                len,
                offset,
                unit,
                block,
                rows,
            });
        }
        offset += len;
    }
    Err(Error::InvalidCall)
}
pub fn bytes(fmt: u32, size: (u32, u32), count: u32) -> Result<u32, Error> {
    let last = level(fmt, size, levels(size, count)? - 1)?;
    Ok(last.offset + last.len)
}
/// Render attachments use RGBA8 or RGB565 storage. Other packed formats
/// are available for uploads, image surfaces and conversion only.
pub fn texture_usage(fmt: u32, usage: u32, pool: u32) -> bool {
    pool <= 2
        && usage & !0x39 == 0
        && unit(fmt).is_ok()
        && (pool != 2 || usage & 0x21 == 0)
        && (usage & 1 == 0 || (matches!(fmt, 2..=4) && usage & 0x30 == 0))
}
pub fn packed(fmt: u32) -> bool {
    matches!(fmt, 1..=10 | 13)
}
pub fn indexed(fmt: u32) -> bool {
    matches!(fmt, 11 | 12)
}
pub fn stencil_mask(fmt: u32) -> u8 {
    match fmt {
        22 => 1,
        23 => 255,
        26 => 15,
        _ => 0,
    }
}
pub fn depth_bytes(fmt: u32) -> Option<u32> {
    match fmt {
        22 | 24 => Some(2),
        21 | 23 | 25 | 26 => Some(4),
        _ => None,
    }
}

// Channel widths in little-endian storage order (B,G,R,A). Unused high bits are opaque.
fn channels(fmt: u32) -> [u8; 4] {
    match fmt {
        1 | 3 => [8, 8, 8, 0],
        2 => [8; 4],
        4 => [5, 6, 5, 0],
        5 => [5, 5, 5, 0],
        6 => [5, 5, 5, 1],
        7 => [4; 4],
        8 => [2, 3, 3, 0],
        9 => [2, 3, 3, 8],
        10 => [4, 4, 4, 0],
        _ => [0, 0, 0, 8],
    }
}
pub fn encode(fmt: u32, rgba: &[u8]) -> Result<Vec<u8>, Error> {
    if !packed(fmt) || !rgba.len().is_multiple_of(4) {
        return Err(Error::InvalidCall);
    }
    let width = unit(fmt)? as usize;
    let bits = channels(fmt);
    let mut out = Vec::new();
    out.try_reserve_exact(rgba.len() / 4 * width)
        .map_err(|_| Error::OutOfMemory)?;
    if fmt == 4 {
        for p in rgba.chunks_exact(4) {
            let v =
                (u16::from(p[0] >> 3) << 11) | (u16::from(p[1] >> 2) << 5) | u16::from(p[2] >> 3);
            out.extend_from_slice(&v.to_le_bytes());
        }
        return Ok(out);
    }
    for p in rgba.chunks_exact(4) {
        let mut v = u32::MAX;
        for (c, n) in [p[3], p[0], p[1], p[2]]
            .into_iter()
            .zip(bits.into_iter().rev())
        {
            v = (v << n) | (u32::from(c) >> (8 - n));
        }
        out.extend_from_slice(&v.to_le_bytes()[..width]);
    }
    Ok(out)
}
fn unpack(mut v: u32, bits: [u8; 4]) -> [u8; 4] {
    let [b, g, r, a] = bits.map(|n| {
        if n == 0 {
            return 255;
        }
        let mask = (1u32 << n) - 1;
        let x = v & mask;
        v >>= n;
        match n {
            5 => ((x << 3) | (x >> 2)) as u8,
            6 => ((x << 2) | (x >> 4)) as u8,
            _ => ((x * 255 + mask / 2) / mask) as u8,
        }
    });
    [r, g, b, a]
}
fn yuv(y: u8, u: u8, v: u8) -> [u8; 4] {
    let y = (i32::from(y) - 16) * 298;
    let u = i32::from(u) - 128;
    let v = i32::from(v) - 128;
    let cv = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
    [
        cv(y + 409 * v),
        cv(y - 100 * u - 208 * v),
        cv(y + 516 * u),
        255,
    ]
}
pub fn decode(
    fmt: u32,
    size: (u32, u32),
    mut data: Vec<u8>,
    palette: Option<&[u32]>,
) -> Result<Vec<u8>, Error> {
    let info = level(fmt, size, 0)?;
    if data.len() != info.len as usize {
        return Err(Error::InvalidCall);
    }
    let (w, h) = size;
    if matches!(fmt, 2 | 3) {
        for p in data.chunks_exact_mut(4) {
            p.swap(0, 2);
            if fmt == 3 {
                p[3] = 255
            }
        }
        return Ok(data);
    }
    if fmt >= 16 {
        let gl = match fmt {
            16 => GL_COMPRESSED_RGBA_S3TC_DXT1_EXT,
            17 | 18 => GL_COMPRESSED_RGBA_S3TC_DXT3_EXT,
            _ => GL_COMPRESSED_RGBA_S3TC_DXT5_EXT,
        };
        // DXT2/4 have the same blocks as 3/5. Keep their premultiplied RGB.
        return texture::decode_compressed_to_rgba(&data, w, h, gl).ok_or(Error::InvalidCall);
    }
    let len = (w * h * 4) as usize;
    data.try_reserve_exact(len - data.len())
        .map_err(|_| Error::OutOfMemory)?;
    data.resize(len, 0);
    if matches!(fmt, 14 | 15) {
        for i in (0..info.len as usize / 4).rev() {
            let src = i * 4;
            let (y, u, z, v) = if fmt == 14 {
                (data[src + 1], data[src], data[src + 3], data[src + 2])
            } else {
                (data[src], data[src + 1], data[src + 2], data[src + 3])
            };
            let x = (i as u32 % w.div_ceil(2)) * 2;
            let dst = ((i as u32 / w.div_ceil(2) * w + x) * 4) as usize;
            data[dst..dst + 4].copy_from_slice(&yuv(y, u, v));
            if x + 1 < w {
                data[dst + 4..dst + 8].copy_from_slice(&yuv(z, u, v))
            }
        }
    } else {
        let bits = channels(fmt);
        let width = info.unit as usize;
        for i in (0..len / 4).rev() {
            let src = i * width;
            let color = if indexed(fmt) {
                let mut p = palette
                    .and_then(|table| table.get(data[src] as usize))
                    .copied()
                    .unwrap_or(0)
                    .to_le_bytes();
                p[3] = if fmt == 11 { data[src + 1] } else { 255 };
                p
            } else {
                let mut word = [0; 4];
                word[..width].copy_from_slice(&data[src..src + width]);
                unpack(u32::from_le_bytes(word), bits)
            };
            data[i * 4..i * 4 + 4].copy_from_slice(&color);
        }
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_layouts_roundtrip() {
        for fmt in (1..=10).chain([13]) {
            let rgba = [0xab, 0x6e, 0x24, 0x95];
            let encoded = encode(fmt, &rgba).unwrap();
            let decoded = decode(fmt, (1, 1), encoded.clone(), None).unwrap();
            assert_eq!(encode(fmt, &decoded).unwrap(), encoded);
        }
        let bytes: Vec<_> = (0..=u16::MAX).flat_map(u16::to_le_bytes).collect();
        let pixels = decode(4, (256, 256), bytes.clone(), None).unwrap();
        assert_eq!(encode(4, &pixels).unwrap(), bytes);
        assert_eq!(
            decode(13, (1, 1), vec![17], None).unwrap(),
            [255, 255, 255, 17]
        );
    }
    #[test]
    fn paired_yuv_and_palette_channels() {
        for (fmt, pair) in [(14, [128, 16, 128, 235]), (15, [16, 128, 235, 128])] {
            let pixels = decode(fmt, (3, 1), pair.repeat(2), None).unwrap();
            assert_eq!(pixels, [0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255]);
            assert!(level(fmt, (3, 1), 0)
                .unwrap()
                .address([1, 0, 2, 1])
                .is_err());
        }
        assert_eq!(
            decode(11, (1, 1), vec![0, 7], Some(&[0x332211])).unwrap(),
            [17, 34, 51, 7]
        );
        assert_eq!(
            decode(12, (1, 1), vec![0], Some(&[0x332211])).unwrap(),
            [17, 34, 51, 255]
        );
    }
    #[test]
    fn compressed_partial_blocks_and_truncated_levels() {
        for fmt in 16..=20 {
            let n = if fmt == 16 { 8 } else { 16 };
            let size = (7, 5);
            let l = level(fmt, size, 0).unwrap();
            assert_eq!(l.address([4, 4, 3, 1]), Ok(n * 3));
            assert!(l.address([1, 0, 6, 5]).is_err());
            assert!(l.address([0, 0, 3, 4]).is_err());
            assert_eq!(bytes(fmt, size, 0), Ok(6 * n));
            assert_eq!(
                decode(fmt, size, vec![0; l.len as usize], None)
                    .unwrap()
                    .len(),
                140
            );
            assert!(decode(fmt, size, vec![0; l.len as usize - 1], None).is_err());
        }
        assert!(bytes(16, (u32::MAX, 1), 1).is_err());
        assert!(level(2, (1, 1), u32::MAX).is_err());
    }
}
