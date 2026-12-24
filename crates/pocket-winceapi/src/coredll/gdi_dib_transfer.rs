//! Scan-line transfers between a compatible bitmap and a true-colour DIB.
//! DIB sections have their own guest-backed synchronization path.
use super::gdi_blit::{decode_dib_window, encode_pixels_to_dib};
use crate::{guest_memory::access, CallCtx};
use pocket_cpu::Prot;
use pocket_kernel::{gdi::Bitmap, DispatchOutcome, KernelError};

// Only the common BITMAPINFOHEADER prefix belongs here. Section creation,
// blitting and scan-line transfers accept different formats and header sizes.
pub(super) struct DibHeader {
    pub size: u32,
    pub width: i32,
    pub height: i32,
    pub planes: u16,
    pub bpp: u16,
    pub compression: u32,
    pub colors_used: u32,
}
impl DibHeader {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        let hdr = bytes.first_chunk::<40>()?;
        let word = |i: usize| u32::from_le_bytes([hdr[i], hdr[i + 1], hdr[i + 2], hdr[i + 3]]);
        let size = word(0);
        if size < 40 {
            return None;
        }
        Some(Self {
            size,
            width: word(4) as i32,
            height: word(8) as i32,
            planes: u16::from_le_bytes([hdr[12], hdr[13]]),
            bpp: u16::from_le_bytes([hdr[14], hdr[15]]),
            compression: word(16),
            colors_used: word(32),
        })
    }
}

#[cfg(test)]
mod header_tests {
    use super::*;
    #[test]
    fn extended_headers_keep_top_down_height_and_palette_length() {
        let mut raw = [0u8; 40];
        assert!(DibHeader::parse(&raw).is_none());
        raw[0] = 108;
        raw[8..12].copy_from_slice(&(-37i32).to_le_bytes());
        raw[32..36].copy_from_slice(&256u32.to_le_bytes());
        assert!(DibHeader::parse(&raw[..39]).is_none());
        let h = DibHeader::parse(&raw).unwrap();
        assert_eq!((h.size, h.height, h.colors_used), (108, -37, 256));
    }
}

pub(super) fn set(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transfer(ctx, true)
}

pub(super) fn get(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transfer(ctx, false)
}

fn transfer(ctx: &mut CallCtx<'_>, upload: bool) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let handle = ctx.arg_u32(1)?;
    let start = ctx.arg_u32(2)?;
    let lines = ctx.arg_u32(3)?;
    let bits = ctx.arg_u32(4)?;
    let info = ctx.arg_u32(5)?;
    let usage = ctx.arg_u32(6)?;
    let fail = || Ok(DispatchOutcome::ReturnedR0(0));
    if usage != 0 || ctx.kernel.gdi.dc(dc).is_none() || ctx.kernel.gdi.bitmap_is_referenced(handle)
    {
        return fail();
    }
    let Some(bm) = ctx.kernel.gdi.bitmap(handle) else {
        return fail();
    };
    let (w, h) = (bm.width, bm.height);
    if bm.dib_bits_va.is_some()
        || bm.ddb_indices.is_some()
        || bm.painted.is_some()
        || bm.bpp != 16
        || w == 0
        || h == 0
        || w > i32::MAX as u32
        || h > i32::MAX as u32
        || w.checked_mul(h)
            .and_then(|n| n.checked_mul(2))
            .map(|n| n as usize)
            != Some(bm.pixels.len())
    {
        return fail();
    }
    if !access(ctx, info, 40, Prot::READ)? || (!upload && !access(ctx, info, 40, Prot::WRITE)?) {
        return fail();
    }
    let mut hdr = ctx.cpu.read_mem(info, 40)?;
    let Some(info_header) = DibHeader::parse(&hdr) else {
        return fail();
    };
    if info_header.size != 40 {
        return fail();
    }
    let mut bpp = info_header.bpp;
    let query = !upload && bits == 0 && bpp == 0;
    let (bottom_up, compression) = if query {
        bpp = 16;
        (true, 0)
    } else {
        let height = info_header.height;
        if info_header.width != w as i32 || height.unsigned_abs() != h || info_header.planes != 1 {
            return fail();
        }
        (height > 0, info_header.compression)
    };
    let rgb555 = match (bpp, compression) {
        (16, 0) => true,
        (24 | 32, 0) => false,
        (16, 3) => {
            if !access(ctx, info, 52, Prot::READ)? {
                return fail();
            }
            let masks = ctx.cpu.read_mem(info + 40, 12)?;
            match masks.as_slice() {
                [0, 248, 0, 0, 224, 7, 0, 0, 31, 0, 0, 0] => false,
                [0, 124, 0, 0, 224, 3, 0, 0, 31, 0, 0, 0] => true,
                _ => return fail(),
            }
        }
        _ => return fail(),
    };
    let Some(stride) = w
        .checked_mul(u32::from(bpp / 8))
        .and_then(|n| n.checked_add(3))
        .map(|n| n & !3)
    else {
        return fail();
    };
    let Some(image_size) = stride.checked_mul(h) else {
        return fail();
    };
    if !upload {
        if query {
            hdr[4..8].copy_from_slice(&w.to_le_bytes());
            hdr[8..12].copy_from_slice(&h.to_le_bytes());
            hdr[12..16].copy_from_slice(&[1, 0, 16, 0]);
            hdr[16..].fill(0);
        }
        hdr[20..24].copy_from_slice(&image_size.to_le_bytes());
        if bits == 0 {
            ctx.cpu.write_mem(info, &hdr)?;
            return Ok(DispatchOutcome::ReturnedR0(h));
        }
    }
    let count = lines.min(h.saturating_sub(start));
    let bytes = stride * count;
    let prot = if upload { Prot::READ } else { Prot::WRITE };
    if count == 0 || !access(ctx, bits, bytes, prot)? {
        return fail();
    }
    // The guest supplies only the requested scan lines. Convert in a
    // temporary bitmap so a failed read cannot partially repaint the DDB.
    let top = if bottom_up { h - start - count } else { start };
    let begin = (top * w * 2) as usize;
    let end = begin + (count * w * 2) as usize;
    let mut staging = Bitmap::new_dib(w, count, bpp, bits, stride, bottom_up, Vec::new(), rgb555);
    if upload {
        let raw = ctx.cpu.read_mem(bits, bytes)?;
        let mut pixels = std::mem::take(&mut staging.pixels);
        decode_dib_window(&staging, &raw, 0, 0, w as i32, count as i32, &mut pixels);
        let bitmap = ctx.kernel.gdi.bitmap_mut(handle).unwrap();
        bitmap.pixels[begin..end].copy_from_slice(&pixels);
        bitmap.mark_painted();
    } else {
        staging
            .pixels
            .copy_from_slice(&ctx.kernel.gdi.bitmap(handle).unwrap().pixels[begin..end]);
        let mut raw = vec![0; bytes as usize];
        encode_pixels_to_dib(&staging, &mut raw);
        ctx.cpu.write_mem(bits, &raw)?;
        ctx.cpu.write_mem(info, &hdr)?;
    }
    Ok(DispatchOutcome::ReturnedR0(count))
}

#[cfg(test)]
mod tests {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::DispatchOutcome::ReturnedR0;

    fn header(bpp: u16, height: i32) -> [u8; 40] {
        let mut h = [0; 40];
        h[..4].copy_from_slice(&40u32.to_le_bytes());
        h[4..8].copy_from_slice(&1u32.to_le_bytes());
        h[8..12].copy_from_slice(&height.to_le_bytes());
        h[12] = 1;
        h[14..16].copy_from_slice(&bpp.to_le_bytes());
        h
    }

    #[test]
    fn rgb565_bitfields_keep_the_low_green_bit_and_clear_row_padding() {
        let (mut cpu, mut k, mut d) = setup();
        let dc = k.gdi.create_memory_dc();
        let bm = k.gdi.create_compatible_bitmap(1, 2);
        let mut info = header(16, 2).to_vec();
        info[16] = 3;
        info.extend_from_slice(&[0, 248, 0, 0, 224, 7, 0, 0, 31, 0, 0, 0]);
        cpu.write_mem(0x1100, &info).unwrap();
        cpu.write_mem(0x1200, &[32, 0, 99, 99]).unwrap();
        for (api, bits) in [("SetDIBits", 0x1200), ("GetDIBits", 0x1300)] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    api,
                    &[dc, bm, 0, 1, bits, 0x1100, 0]
                ),
                ReturnedR0(1)
            );
        }
        assert_eq!(k.gdi.bitmap(bm).unwrap().pixels, [0, 0, 32, 0]);
        assert_eq!(cpu.read_mem(0x1300, 4).unwrap(), [32, 0, 0, 0]);
        info[44] = 0;
        cpu.write_mem(0x1100, &info).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SetDIBits",
                &[dc, bm, 0, 1, 0x1200, 0x1100, 0]
            ),
            ReturnedR0(0)
        );
    }

    #[test]
    fn dib_orientation_padding_queries_and_partial_transfers() {
        let (mut cpu, mut k, mut d) = setup();
        let dc = k.gdi.create_memory_dc();
        let bm = k.gdi.create_compatible_bitmap(1, 2);
        macro_rules! invoke {
            ($name:literal,$start:expr,$count:expr,$bits:expr,$result:expr) => {
                assert_eq!(
                    call(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "coredll.dll",
                        $name,
                        &[dc, bm, $start, $count, $bits, 0x1100, 0]
                    ),
                    ReturnedR0($result)
                )
            };
        }
        cpu.write_mem(0x1100, &header(24, 2)).unwrap();
        cpu.write_mem(0x1200, &[255, 0, 0, 77, 0, 0, 255, 88])
            .unwrap();
        invoke!("SetDIBits", 0, 2, 0x1200, 2);
        assert_eq!(k.gdi.bitmap(bm).unwrap().pixels, [0, 248, 31, 0]);
        cpu.write_mem(0x1100, &header(32, -2)).unwrap();
        invoke!("GetDIBits", 0, 2, 0x1300, 2);
        assert_eq!(
            cpu.read_mem(0x1300, 8).unwrap(),
            [0, 0, 255, 0, 255, 0, 0, 0]
        );
        cpu.write_mem(0x1100, &header(16, -2)).unwrap();
        cpu.write_mem(0x1200, &[224, 3, 0, 0]).unwrap();
        invoke!("SetDIBits", 1, 1, 0x1200, 1);
        assert_eq!(k.gdi.bitmap(bm).unwrap().pixels, [0, 248, 224, 7]);
        cpu.write_mem(0x1100, &header(0, 0)).unwrap();
        invoke!("GetDIBits", 0, 0, 0, 2);
        assert_eq!(cpu.read_u32_le(0x1108).unwrap(), 2);
        assert_eq!(cpu.read_u32_le(0x1114).unwrap(), 8);
    }

    #[test]
    fn invalid_or_selected_bitmap_is_unchanged() {
        let (mut cpu, mut k, mut d) = setup();
        let dc = k.gdi.create_memory_dc();
        let bm = k.gdi.create_compatible_bitmap(1, 2);
        for (depth, start, bits) in [
            (8, 0, 0x1200),
            (16, u32::MAX, 0x1200),
            (24, 0, u32::MAX - 1),
            (32, 0, 0),
        ] {
            cpu.write_mem(0x1100, &header(depth, 2)).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "SetDIBits",
                    &[dc, bm, start, 2, bits, 0x1100, 0]
                ),
                ReturnedR0(0)
            );
        }
        cpu.write_mem(0x1200, &[255; 8]).unwrap();
        k.gdi.select_into(dc, bm);
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SetDIBits",
                &[dc, bm, 0, 2, 0x1200, 0x1100, 0]
            ),
            ReturnedR0(0)
        );
        assert_eq!(k.gdi.bitmap(bm).unwrap().pixels, [0; 4]);
    }
}
