//! IMGDECMP bitmap decoding and synchronous guest data callbacks.
use crate::CallCtx;
use pocket_cpu::regs::ArmReg;
use pocket_kernel::{gdi::ImageDecodeFrame, DispatchOutcome, GuestCallFrame, KernelError};
const INVALID: u32 = 0x80070057;
const NO_IMAGE: u32 = 0x800b0100;
const NOT_IMPLEMENTED: u32 = 0x80004001;
const OUT_OF_MEMORY: u32 = 0x8007000e;
const MAX_COMPRESSED: usize = 128 * 1024 * 1024;

const RENDER_METHODS: [&str; 9] = [
    "_HLE_ImageRender_QueryInterface",
    "_HLE_ImageRender_AddRef",
    "_HLE_ImageRender_Release",
    "_HLE_ImageRender_Draw",
    "_HLE_ImageRender_GetBitmap",
    "_HLE_ImageRender_GetOrigWidth",
    "_HLE_ImageRender_GetOrigHeight",
    "_HLE_ImageRender_GetBits",
    "_HLE_ImageRender_ImageFail",
];
pub(crate) fn register(dispatcher: &mut crate::WinCeDispatcher) {
    for name in RENDER_METHODS {
        dispatcher.register_handler("coredll.dll", name, render_method);
    }
}
fn make_renderer(
    ctx: &mut CallCtx<'_>,
    bitmap: u32,
    bitmap_transferred: bool,
    _requested: bool,
    bytes: &[u8],
) -> Result<u32, KernelError> {
    let Some(pointer) = ctx.kernel.heap.alloc(40) else {
        return Ok(0);
    };
    ctx.cpu.write_mem(pointer, &(pointer + 4).to_le_bytes())?;
    for (i, name) in RENDER_METHODS.iter().enumerate() {
        let address = ctx
            .kernel
            .dynamic_exports
            .get(&0x1000_0000)
            .and_then(|m| m.get(*name))
            .copied()
            .ok_or_else(|| KernelError::Loader(format!("Missing image renderer method {name}")))?;
        ctx.cpu
            .write_mem(pointer + 4 + i as u32 * 4, &address.to_le_bytes())?;
    }
    let dimensions = image::io::Reader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .unwrap_or((0, 0));
    ctx.kernel.gdi.image_renderers.insert(
        pointer,
        pocket_kernel::gdi::ImageRenderer {
            bitmap,
            refs: 1,
            owns_bitmap: !bitmap_transferred,
            width: dimensions.0,
            height: dimensions.1,
        },
    );
    Ok(pointer)
}
fn release_renderer(ctx: &mut CallCtx<'_>, pointer: u32) -> u32 {
    let Some(state) = ctx.kernel.gdi.image_renderers.get_mut(&pointer) else {
        return 0;
    };
    state.refs = state.refs.saturating_sub(1);
    let refs = state.refs;
    if refs == 0 {
        let state = ctx.kernel.gdi.image_renderers.remove(&pointer).unwrap();
        if state.owns_bitmap {
            let bits = ctx
                .kernel
                .gdi
                .bitmap(state.bitmap)
                .and_then(|b| b.dib_bits_va)
                .unwrap_or(0);
            ctx.kernel.gdi.delete(state.bitmap);
            if bits != 0 {
                ctx.kernel.heap.free(bits);
            }
        }
        ctx.kernel.heap.free(pointer);
    }
    refs
}
fn render_method(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let a = ctx.arg_u32(1)?;
    let b = ctx.arg_u32(2)?;
    let name = ctx
        .thunk
        .friendly_name
        .as_deref()
        .or_else(|| match &ctx.thunk.binding {
            pocket_pe::ImportBinding::Name(n) => Some(n.as_str()),
            _ => None,
        })
        .unwrap_or_default();
    if name.ends_with("Release") {
        return Ok(DispatchOutcome::ReturnedR0(release_renderer(ctx, pointer)));
    }
    let Some(state) = ctx.kernel.gdi.image_renderers.get_mut(&pointer) else {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    };
    let mut result = 0;
    if name.ends_with("AddRef") {
        state.refs = state.refs.saturating_add(1);
        result = state.refs;
    } else if name.ends_with("QueryInterface") {
        let output = b;
        let iid = ctx.cpu.read_mem(a, 16)?;
        let unknown = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        let render = [
            0x90, 0x20, 0x03, 0x59, 0x4b, 0x15, 0xd1, 0x11, 0xa9, 0xbf, 0, 0x60, 0x97, 0xde, 0x29,
            0x9b,
        ];
        let supported = iid == unknown || iid == render;
        ctx.cpu
            .write_mem(output, &if supported { pointer } else { 0 }.to_le_bytes())?;
        if supported {
            state.refs += 1;
        } else {
            result = 0x80004002;
        }
    } else if name.ends_with("GetBitmap") {
        ctx.cpu.write_mem(a, &state.bitmap.to_le_bytes())?;
        if b != 0 {
            state.owns_bitmap = false;
        }
    } else if name.ends_with("GetOrigWidth") {
        ctx.cpu.write_mem(a, &state.width.to_le_bytes())?;
    } else if name.ends_with("GetOrigHeight") {
        ctx.cpu.write_mem(a, &state.height.to_le_bytes())?;
    } else if name.ends_with("GetBits") {
        let bitmap = state.bitmap;
        let bits = ctx
            .kernel
            .gdi
            .bitmap(bitmap)
            .and_then(|b| b.dib_bits_va)
            .unwrap_or(0);
        ctx.cpu.write_mem(a, &bits.to_le_bytes())?;
    } else if name.ends_with("ImageFail") {
        ctx.cpu.write_mem(a, &0u32.to_le_bytes())?;
    } else if name.ends_with("Draw") {
        let bitmap = state.bitmap;
        let rectangle = b;
        let Some(source) = ctx.kernel.gdi.bitmap(bitmap) else {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        };
        let (w, h) = (source.width, source.height);
        let rect = if rectangle == 0 {
            [0, 0, w as i32, h as i32]
        } else {
            let raw = ctx.cpu.read_mem(rectangle, 16)?;
            std::array::from_fn(|i| i32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()))
        };
        let dc = ctx.kernel.gdi.create_memory_dc();
        ctx.kernel.gdi.select_into(dc, bitmap);
        let drawn = crate::coredll::stretch_blt_inner(
            ctx,
            a,
            rect[0],
            rect[1],
            rect[2] - rect[0],
            rect[3] - rect[1],
            dc,
            0,
            0,
            w as i32,
            h as i32,
            0x00cc0020,
        );
        ctx.kernel.gdi.delete(dc);
        drawn?;
    }
    Ok(DispatchOutcome::ReturnedR0(result))
}

// A callback may split a stream anywhere, including after an embedded
// thumbnail or inside a PNG chunk. Only inspect candidate end markers.
// The image decoder remains responsible for validating the actual image.
fn has_image_end(bytes: &[u8]) -> bool {
    const IEND: &[u8] = b"\0\0\0\0IEND\xaeB\x60\x82";
    if let Some(mut chunks) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n") {
        if !chunks.ends_with(IEND) {
            return false;
        }
        while chunks.len() >= 12 {
            if &chunks[4..8] == b"IEND" {
                return chunks == IEND;
            }
            let size = u32::from_be_bytes(chunks[..4].try_into().unwrap()) as usize;
            let Some(rest) = chunks[12..].get(size..) else {
                return false;
            };
            chunks = rest;
        }
        return false;
    }
    bytes.ends_with(b"\xff\xd9") && bytes.strip_prefix(b"\xff\xd8").is_some_and(jpeg_end)
}

fn jpeg_end(mut data: &[u8]) -> bool {
    let mut scan = false;
    while !data.is_empty() {
        // In entropy-coded data, FF 00 encodes a literal FF. Restart
        // markers and fill bytes can occur before the next segment.
        if scan {
            let Some(offset) = data.iter().position(|&b| b == 0xff) else {
                return false;
            };
            data = &data[offset..];
        }
        if data.first() != Some(&0xff) {
            return false;
        }
        while let Some(rest) = data.strip_prefix(&[0xff]) {
            data = rest;
        }
        let Some((&marker, rest)) = data.split_first() else {
            return false;
        };
        data = rest;
        match marker {
            0xd9 => return scan && data.is_empty(),
            0x00 | 0xd0..=0xd7 if scan => continue,
            0x01 => continue,
            0x00 | 0xd0..=0xd8 => return false,
            _ => {}
        }
        // Segment lengths include their own two bytes. Never scan an
        // APP/COM payload for markers, even when it contains another JPEG.
        let [hi, lo, ..] = data else { return false };
        let size = u16::from_be_bytes([*hi, *lo]) as usize;
        if size < 2 || size > data.len() {
            return false;
        }
        data = &data[size..];
        scan = marker == 0xda;
    }
    false
}

pub(crate) fn decompress(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let thread = ctx.kernel.current_thread;
    let thunk = ctx.thunk.thunk_va;
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let mut state;
    if ctx
        .kernel
        .gdi
        .image_decode_frames
        .last()
        .is_some_and(|f| f.thread == thread && f.thunk == thunk && f.frame.sp == sp)
    {
        state = ctx.kernel.gdi.image_decode_frames.pop().unwrap();
        if let Some((result, renderer)) = state.completion {
            restore(ctx, &state.frame)?;
            release_renderer(ctx, renderer);
            return Ok(DispatchOutcome::ReturnedR0(result));
        }
        // Callback results use the CPU ABI return register (MIPS v0),
        // which is distinct from the first argument register (MIPS a0).
        let count = ctx.cpu.read_return()?;
        restore(ctx, &state.frame)?;
        if count > state.info[2] {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        }
        if state.bytes.len().saturating_add(count as usize) > MAX_COMPRESSED {
            return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
        }
        if count != 0 {
            state
                .bytes
                .extend_from_slice(&ctx.cpu.read_mem(state.info[1], count)?);
            // Some memory-backed GETDATA callbacks return the entire image
            // on every call. Do not request EOF after a complete JPEG or PNG.
            if !has_image_end(&state.bytes) {
                return request_data(ctx, state);
            }
        }
    } else {
        let ptr = ctx.arg_u32(0)?;
        if ptr == 0 {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        }
        let size = ctx.cpu.read_u32_le(ptr)?;
        if size != 60 && size != 64 {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        }
        let raw = ctx.cpu.read_mem(ptr, 60)?;
        let info: [u32; 15] =
            std::array::from_fn(|i| u32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()));
        if info[1] == 0 || info[2] == 0 || info[3] > info[2] || !(1..=100).contains(&info[9]) {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        }
        // Do not manufacture an IImageRender COM object or fake progress.
        // Stream-backed IStream and progressive-render interfaces need their
        // own implementations; bitmap and GETDATAFUNC paths below are real.
        if size == 64 && ctx.cpu.read_u32_le(ptr + 60)? != 0 {
            return Ok(DispatchOutcome::ReturnedR0(NOT_IMPLEMENTED));
        }
        // A progress callback is itself a consumer of the IImageRender result.
        // Applications may decode/draw entirely through it without requesting
        // either a returned HBITMAP or a persistent renderer pointer.
        if info[4] == 0 && info[5] == 0 && info[13] == 0 {
            return Ok(DispatchOutcome::ReturnedR0(INVALID));
        }
        if info[4] != 0 {
            ctx.cpu.write_mem(info[4], &0u32.to_le_bytes())?;
        }
        if info[5] != 0 {
            ctx.cpu.write_mem(info[5], &0u32.to_le_bytes())?;
        }
        let initial = info[3];
        if initial as usize > MAX_COMPRESSED {
            return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
        }
        let bytes = ctx.cpu.read_mem(info[1], initial)?;
        state = ImageDecodeFrame {
            thread,
            thunk,
            frame: GuestCallFrame {
                args: [
                    ctx.arg_u32(0)?,
                    ctx.arg_u32(1)?,
                    ctx.arg_u32(2)?,
                    ctx.arg_u32(3)?,
                ],
                sp,
                lr: ctx.cpu.read_reg(ArmReg::Lr)?,
            },
            info,
            bytes,
            completion: None,
        };
        if info[12] != 0 {
            return request_data(ctx, state);
        }
    }
    let mut info = state.info;
    let temporary = if info[4] == 0 {
        let Some(ptr) = ctx.kernel.heap.alloc(4) else {
            return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
        };
        info[4] = ptr;
        Some(ptr)
    } else {
        None
    };
    let decoded = decode_bitmap(ctx, &info, &state.bytes)?;
    let handle = ctx.cpu.read_u32_le(info[4])?;
    if let Some(ptr) = temporary {
        ctx.kernel.heap.free(ptr);
    }
    if !matches!(decoded, DispatchOutcome::ReturnedR0(0)) || (info[5] == 0 && info[13] == 0) {
        return Ok(decoded);
    }
    let renderer = make_renderer(
        ctx,
        handle,
        info[4] == state.info[4],
        info[5] != 0,
        &state.bytes,
    )?;
    if renderer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
    }
    if info[5] != 0 {
        ctx.cpu.write_mem(info[5], &renderer.to_le_bytes())?;
    }
    if info[13] != 0 {
        if info[5] != 0 {
            ctx.kernel
                .gdi
                .image_renderers
                .get_mut(&renderer)
                .unwrap()
                .refs += 1;
        }
        state.completion = Some((0, renderer));
        state.bytes.clear();
        ctx.cpu.write_reg(ArmReg::R0, renderer)?;
        ctx.cpu.write_reg(ArmReg::R1, 1)?; // real image is fully decoded
        ctx.cpu.write_reg(ArmReg::R2, info[7])?;
        ctx.cpu.write_reg(ArmReg::Lr, state.thunk)?;
        ctx.kernel.gdi.image_decode_frames.push(state);
        return Ok(DispatchOutcome::JumpTo(info[13]));
    }
    Ok(decoded)
}
fn restore(ctx: &mut CallCtx<'_>, frame: &GuestCallFrame) -> Result<(), KernelError> {
    for (r, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(frame.args)
    {
        ctx.cpu.write_reg(r, v)?;
    }
    ctx.cpu.write_reg(ArmReg::Lr, frame.lr)?;
    Ok(())
}
fn request_data(
    ctx: &mut CallCtx<'_>,
    state: ImageDecodeFrame,
) -> Result<DispatchOutcome, KernelError> {
    let proc = state.info[12];
    ctx.cpu.write_reg(ArmReg::R0, state.info[1])?;
    ctx.cpu.write_reg(ArmReg::R1, state.info[2])?;
    ctx.cpu.write_reg(ArmReg::R2, state.info[7])?;
    ctx.cpu.write_reg(ArmReg::Lr, state.thunk)?;
    ctx.kernel.gdi.image_decode_frames.push(state);
    Ok(DispatchOutcome::JumpTo(proc))
}
fn decode_bitmap(
    ctx: &mut CallCtx<'_>,
    info: &[u32; 15],
    bytes: &[u8],
) -> Result<DispatchOutcome, KernelError> {
    let decoded = match image::load_from_memory(bytes) {
        Ok(image) => image,
        Err(_) => return Ok(DispatchOutcome::ReturnedR0(NO_IMAGE)),
    };
    let (sw, sh) = (decoded.width(), decoded.height());
    let scale = info[9];
    let mut w = ((u64::from(sw) * u64::from(scale)) / 100).max(1) as u32;
    let mut h = ((u64::from(sh) * u64::from(scale)) / 100).max(1) as u32;
    if info[10] > 0 && w > info[10] {
        h = ((u64::from(h) * u64::from(info[10])) / u64::from(w)).max(1) as u32;
        w = info[10];
    }
    if info[11] > 0 && h > info[11] {
        w = ((u64::from(w) * u64::from(info[11])) / u64::from(h)).max(1) as u32;
        h = info[11];
    }
    let rgba = decoded
        .resize_exact(w, h, image::imageops::FilterType::Triangle)
        .to_rgba8();
    // IMGDECMP returns a DIB: applications may obtain and read bmBits.
    // Keep the public requested depth separate from the host RGB565 cache.
    let bpp = if info[6] == 0 {
        ctx.kernel.framebuffer.bpp as u16
    } else {
        info[6] as u16
    };
    if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return Ok(DispatchOutcome::ReturnedR0(INVALID));
    }
    let stride64 = (u64::from(w) * u64::from(bpp)).div_ceil(32) * 4;
    let Some(size) = stride64
        .checked_mul(u64::from(h))
        .and_then(|n| u32::try_from(n).ok())
    else {
        return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
    };
    let Some(bits) = ctx.kernel.heap.alloc(size) else {
        return Ok(DispatchOutcome::ReturnedR0(OUT_OF_MEMORY));
    };
    let stride = stride64 as u32;
    let colours: Vec<[u8; 3]> = match bpp {
        1 => vec![[0, 0, 0], [255, 255, 255]],
        4 => (0..16u8)
            .map(|i| {
                let level = if i & 8 != 0 { 255 } else { 128 };
                [
                    if i & 4 != 0 { level } else { 0 },
                    if i & 2 != 0 { level } else { 0 },
                    if i & 1 != 0 { level } else { 0 },
                ]
            })
            .collect(),
        8 => (0..256u32)
            .map(|i| {
                [
                    ((i >> 5) * 255 / 7) as u8,
                    (((i >> 2) & 7) * 255 / 7) as u8,
                    ((i & 3) * 255 / 3) as u8,
                ]
            })
            .collect(),
        _ => Vec::new(),
    };
    let palette = colours
        .iter()
        .map(|c| pocket_kernel::framebuffer::pack_rgb565(c[0], c[1], c[2]))
        .collect();
    // Public 16-bit BI_RGB DIBs are RGB555, independently of the RGB565
    // display/cache. MSR reads bmBits and widens 555 itself; supplying 565
    // even sends its red-channel lookup outside the 32-entry colour table.
    let mut bitmap =
        pocket_kernel::gdi::Bitmap::new_dib(w, h, bpp, bits, stride, true, palette, bpp == 16);
    let mut raw = vec![0u8; size as usize];
    for (i, pixel) in rgba.pixels().enumerate() {
        let (x, y) = (i as u32 % w, i as u32 / w);
        let row = ((h - 1 - y) * stride) as usize;
        let mut c = pixel.0;
        if c[3] == 0 && info[14] != u32::MAX {
            c[0] = info[14] as u8;
            c[1] = (info[14] >> 8) as u8;
            c[2] = (info[14] >> 16) as u8;
        }
        match bpp {
            24 => {
                let at = row + x as usize * 3;
                raw[at..at + 3].copy_from_slice(&[c[2], c[1], c[0]]);
            }
            32 => {
                let at = row + x as usize * 4;
                raw[at..at + 4].copy_from_slice(&[c[2], c[1], c[0], c[3]]);
            }
            16 => {
                let at = row + x as usize * 2;
                raw[at..at + 2].copy_from_slice(
                    &pocket_kernel::gdi::rgb565_to_rgb555(pocket_kernel::framebuffer::pack_rgb565(
                        c[0], c[1], c[2],
                    ))
                    .to_le_bytes(),
                );
            }
            _ => {
                let index = colours
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, p)| {
                        (0..3)
                            .map(|n| (i32::from(c[n]) - i32::from(p[n])).pow(2))
                            .sum::<i32>()
                    })
                    .unwrap()
                    .0 as u8;
                c[..3].copy_from_slice(&colours[index as usize]);
                match bpp {
                    8 => raw[row + x as usize] = index,
                    4 => raw[row + x as usize / 2] |= index << if x % 2 == 0 { 4 } else { 0 },
                    _ => raw[row + x as usize / 8] |= index << (7 - x % 8),
                }
            }
        }
        let colour = pocket_kernel::framebuffer::pack_rgb565(c[0], c[1], c[2]);
        let colour = if bpp == 16 {
            pocket_kernel::gdi::rgb555_to_rgb565(pocket_kernel::gdi::rgb565_to_rgb555(colour))
        } else {
            colour
        };
        bitmap.pixels[i * 2..i * 2 + 2].copy_from_slice(&colour.to_le_bytes());
    }
    if let Err(error) = ctx.cpu.write_mem(bits, &raw) {
        ctx.kernel.heap.free(bits);
        return Err(error.into());
    }
    let handle = ctx.kernel.gdi.register_dib(bitmap);
    ctx.cpu.write_mem(info[4], &handle.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::{Cpu, Prot};
    fn bitmap() -> Vec<u8> {
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(&[255, 0, 0, 0, 255, 0], 2, 1, image::ColorType::Rgb8)
            .unwrap();
        data
    }
    #[test]
    fn decoded_16_bit_dib_is_rgb555_with_matching_rgb565_cache() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let pixels = [
            255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 123, 117, 45, 0, 0, 0,
        ];
        let mut bytes = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut bytes)
            .encode(&pixels, 3, 2, image::ColorType::Rgb8)
            .unwrap();
        cpu.write_mem(0x1800, &bytes).unwrap();
        let info = [
            60u32,
            0x1800,
            bytes.len() as u32,
            bytes.len() as u32,
            0x2000,
            0,
            16,
            0,
            0,
            100,
            1000,
            1000,
            0,
            0,
            u32::MAX,
        ];
        cpu.write_mem(
            0x1000,
            &info
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "imgdecmp.dll",
                "ord:1",
                &[0x1000]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let handle = cpu.read_u32_le(0x2000).unwrap();
        let bitmap = kernel.gdi.bitmap(handle).unwrap();
        assert!(bitmap.dib_rgb555);
        assert_eq!(
            (
                bitmap.width,
                bitmap.height,
                bitmap.bpp,
                bitmap.dib_row_stride
            ),
            (3, 2, 16, 8)
        );
        let raw = cpu.read_mem(bitmap.dib_bits_va.unwrap(), 16).unwrap();
        for (i, colour) in pixels.chunks_exact(3).enumerate() {
            let rgb565 = pocket_kernel::framebuffer::pack_rgb565(colour[0], colour[1], colour[2]);
            let expected = pocket_kernel::gdi::rgb565_to_rgb555(rgb565);
            let offset = (1 - i / 3) * 8 + (i % 3) * 2;
            assert_eq!(u16::from_le_bytes([raw[offset], raw[offset + 1]]), expected);
            assert_eq!(expected & 0x8000, 0);
            let cached = u16::from_le_bytes([bitmap.pixels[i * 2], bitmap.pixels[i * 2 + 1]]);
            assert_eq!(cached, pocket_kernel::gdi::rgb555_to_rgb565(expected));
        }
        assert_eq!(&raw[6..8], &[0, 0]);
        assert_eq!(&raw[14..16], &[0, 0]);
    }

    #[test]
    fn completed_progress_receives_real_renderer_and_preserves_bitmap_ownership() {
        use pocket_cpu::regs::ArmReg;
        for requested in [false, true] {
            let (mut cpu, mut k, mut d) = setup();
            cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
                .unwrap();
            k.dynamic_exports.insert(
                0x10000000,
                RENDER_METHODS
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.to_string(), 0x70001000 + i as u32 * 32))
                    .collect(),
            );
            let bytes = bitmap();
            let header = [
                60u32,
                0x1800,
                bytes.len() as u32,
                bytes.len() as u32,
                0x2000,
                if requested { 0x2004 } else { 0 },
                16,
                77,
                0,
                100,
                1000,
                1000,
                0,
                0x123400,
                u32::MAX,
            ];
            cpu.write_mem(
                0x1000,
                &header
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            cpu.write_mem(0x1800, &bytes).unwrap();
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0x1000]),
                DispatchOutcome::JumpTo(0x123400)
            );
            let renderer = cpu.read_reg(ArmReg::R0).unwrap();
            assert_ne!(renderer, 0);
            assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 1);
            assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 77);
            let bitmap_handle = cpu.read_u32_le(0x2000).unwrap();
            assert!(k.gdi.bitmap(bitmap_handle).is_some());
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0x1000]),
                DispatchOutcome::ReturnedR0(0)
            );
            assert!(k.gdi.bitmap(bitmap_handle).is_some());
            assert_eq!(k.gdi.image_renderers.contains_key(&renderer), requested);
            if requested {
                assert_eq!(cpu.read_u32_le(0x2004).unwrap(), renderer);
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    RENDER_METHODS[5],
                    &[renderer, 0x2100],
                );
                assert_eq!(cpu.read_u32_le(0x2100).unwrap(), 2);
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    RENDER_METHODS[7],
                    &[renderer, 0x2100],
                );
                assert_ne!(cpu.read_u32_le(0x2100).unwrap(), 0);
                assert_eq!(
                    call(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "coredll.dll",
                        RENDER_METHODS[2],
                        &[renderer]
                    ),
                    DispatchOutcome::ReturnedR0(0)
                );
                assert!(k.gdi.bitmap(bitmap_handle).is_some());
            }
        }
    }

    #[test]
    fn gif_can_be_consumed_only_by_progress_callback_and_releases_temporary_bitmap() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        k.dynamic_exports.insert(
            0x10000000,
            RENDER_METHODS
                .iter()
                .enumerate()
                .map(|(i, n)| (n.to_string(), 0x70001000 + i as u32 * 32))
                .collect(),
        );
        let mut bytes = Vec::new();
        image::codecs::gif::GifEncoder::new(&mut bytes)
            .encode(&[255, 0, 0, 255], 1, 1, image::ColorType::Rgba8)
            .unwrap();
        let info = [
            60u32,
            0x1800,
            bytes.len() as u32,
            bytes.len() as u32,
            0,
            0,
            24,
            77,
            0,
            100,
            1000,
            1000,
            0,
            0x123400,
            u32::MAX,
        ];
        cpu.write_mem(
            0x1000,
            &info
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.write_mem(0x1800, &bytes).unwrap();
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0x1000]),
            DispatchOutcome::JumpTo(0x123400)
        );
        let renderer = cpu.read_reg(ArmReg::R0).unwrap();
        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 1);
        assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 77);
        let handle = k.gdi.image_renderers[&renderer].bitmap;
        let bits = k.gdi.bitmap(handle).unwrap().dib_bits_va.unwrap();
        assert_eq!(cpu.read_mem(bits, 3).unwrap(), [0, 0, 255]);
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            RENDER_METHODS[7],
            &[renderer, 0x2100],
        );
        assert_eq!(cpu.read_u32_le(0x2100).unwrap(), bits);
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0x1000]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(k.gdi.image_renderers.is_empty());
        assert!(k.gdi.bitmap(handle).is_none());
        assert!(k.gdi.image_decode_frames.is_empty());
    }

    #[test]
    fn decoded_24_bit_dib_exposes_bgr_bottom_up_rows_through_get_object() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let mut data = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut data)
            .encode(
                &[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255],
                2,
                2,
                image::ColorType::Rgb8,
            )
            .unwrap();
        let header = [
            60u32,
            0x1800,
            data.len() as u32,
            data.len() as u32,
            0x2000,
            0,
            24,
            0,
            0,
            100,
            1000,
            1000,
            0,
            0,
            u32::MAX,
        ];
        cpu.write_mem(
            0x1000,
            &header
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.write_mem(0x1800, &data).unwrap();
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0x1000]),
            DispatchOutcome::ReturnedR0(0)
        );
        let h = cpu.read_u32_le(0x2000).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetObjectW",
                &[h, 24, 0x2100]
            ),
            DispatchOutcome::ReturnedR0(24)
        );
        assert_eq!(cpu.read_u32_le(0x210c).unwrap(), 8);
        assert_eq!(cpu.read_mem(0x2112, 2).unwrap(), 24u16.to_le_bytes());
        let bits = cpu.read_u32_le(0x2114).unwrap();
        assert_ne!(bits, 0);
        assert_eq!(
            cpu.read_mem(bits, 16).unwrap(),
            [255, 0, 0, 255, 255, 255, 0, 0, 0, 0, 255, 0, 255, 0, 0, 0]
        );
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "DeleteObject",
            &[h],
        );
        assert!(k.gdi.bitmap(h).is_none());
        assert_eq!(k.heap.alloc(16), Some(bits));
    }
    #[test]
    fn memory_callback_ignores_nested_end_markers_and_stops_at_the_outer_image() {
        for format in [
            image::ImageOutputFormat::Jpeg(90),
            image::ImageOutputFormat::Png,
        ] {
            let (mut cpu, mut k, mut d) = setup();
            cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
                .unwrap();
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(2, 1)
                .write_to(&mut out, format)
                .unwrap();
            let mut bytes = out.into_inner();
            let split = if bytes.starts_with(b"\xff\xd8") {
                bytes.splice(2..2, b"\xff\xe1\0\x08EXIF\xff\xd9".iter().copied());
                12
            } else {
                // A valid private ancillary chunk containing the IEND bytes.
                let mut chunk = b"\0\0\0\x0cpoCK\0\0\0\0IEND\xaeB\x60\x82".to_vec();
                let crc = crc32fast::hash(&chunk[4..]);
                chunk.extend_from_slice(&crc.to_be_bytes());
                bytes.splice(33..33, chunk);
                53
            };
            for cut in 0..bytes.len() {
                assert!(!has_image_end(&bytes[..cut]), "premature end at {cut}");
            }
            assert!(has_image_end(&bytes));
            let size = bytes.len() as u32;
            let info = [
                60u32,
                0x1800,
                size,
                0,
                0x2000,
                0,
                16,
                0,
                0,
                100,
                1000,
                1000,
                0x123400,
                0,
                u32::MAX,
            ];
            cpu.write_mem(
                0x1000,
                &info
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0x1000]),
                DispatchOutcome::JumpTo(0x123400)
            );
            cpu.write_mem(0x1800, &bytes[..split]).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "imgdecmp.dll",
                    "ord:1",
                    &[split as u32]
                ),
                DispatchOutcome::JumpTo(0x123400)
            );
            cpu.write_mem(0x1800, &bytes[split..]).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "imgdecmp.dll",
                    "ord:1",
                    &[size - split as u32]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert!(k.gdi.image_decode_frames.is_empty());
            assert!(k.gdi.bitmap(cpu.read_u32_le(0x2000).unwrap()).is_some());
        }
    }

    #[test]
    fn ordinal_decodes_real_stream_chunks_and_restores_callback_continuation() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let bytes = bitmap();
        let header = [
            60u32,
            0x1800,
            32,
            0,
            0x2000,
            0,
            16,
            77,
            0,
            100,
            1000,
            1000,
            0x123400,
            0,
            u32::MAX,
        ];
        cpu.write_mem(
            0x1000,
            &header
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.write_reg(ArmReg::Lr, 0x8888).unwrap();
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0x1000]),
            DispatchOutcome::JumpTo(0x123400)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0x1800);
        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 32);
        assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 77);
        for chunk in bytes.chunks(32) {
            cpu.write_mem(0x1800, chunk).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "imgdecmp.dll",
                    "ord:1",
                    &[chunk.len() as u32]
                ),
                DispatchOutcome::JumpTo(0x123400)
            );
        }
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x8888);
        assert!(k.gdi.image_decode_frames.is_empty());
        let h = cpu.read_u32_le(0x2000).unwrap();
        let b = k.gdi.bitmap(h).unwrap();
        assert_eq!((b.width, b.height), (2, 1));
        assert_eq!(&b.pixels[..2], &0xf800u16.to_le_bytes());
        assert_eq!(&b.pixels[2..4], &0x07e0u16.to_le_bytes());
    }
    #[test]
    fn named_decode_obeys_scale_and_never_succeeds_with_invalid_data() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let bytes = bitmap();
        let header = [
            60u32,
            0x1800,
            bytes.len() as u32,
            bytes.len() as u32,
            0x2000,
            0,
            16,
            0,
            0,
            50,
            1000,
            1000,
            0,
            0,
            u32::MAX,
        ];
        cpu.write_mem(
            0x1000,
            &header
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.write_mem(0x1800, &bytes).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "imgdecmp.dll",
                "DecompressImageIndirect",
                &[0x1000]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let b = k.gdi.bitmap(cpu.read_u32_le(0x2000).unwrap()).unwrap();
        assert_eq!((b.width, b.height), (1, 1));
        cpu.write_mem(0x1800, &vec![0; bytes.len()]).unwrap();
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "imgdecmp.dll", "ord:1", &[0x1000]),
            DispatchOutcome::ReturnedR0(NO_IMAGE)
        );
        assert_eq!(cpu.read_u32_le(0x2000).unwrap(), 0);
    }
    // MIPS a0 remains a callback argument; the returned byte count is in v0.
    struct CallbackCpu(pocket_cpu::stub::StubCpu, u32);
    impl Cpu for CallbackCpu {
        fn arch(&self) -> pocket_cpu::Arch {
            pocket_cpu::Arch::Mips
        }
        fn read_return(&mut self) -> Result<u32, pocket_cpu::CpuError> {
            Ok(self.1)
        }
        fn write_return(&mut self, value: u32) -> Result<(), pocket_cpu::CpuError> {
            self.1 = value;
            Ok(())
        }
        fn map_region(
            &mut self,
            va: u32,
            size: u32,
            prot: Prot,
        ) -> Result<(), pocket_cpu::CpuError> {
            self.0.map_region(va, size, prot)
        }
        fn read_mem(&mut self, va: u32, size: u32) -> Result<Vec<u8>, pocket_cpu::CpuError> {
            self.0.read_mem(va, size)
        }
        fn write_mem(&mut self, va: u32, b: &[u8]) -> Result<(), pocket_cpu::CpuError> {
            self.0.write_mem(va, b)
        }
        fn read_reg(&mut self, r: ArmReg) -> Result<u32, pocket_cpu::CpuError> {
            self.0.read_reg(r)
        }
        fn write_reg(&mut self, r: ArmReg, v: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.write_reg(r, v)
        }
        fn add_code_hook(&mut self, va: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.add_code_hook(va)
        }
        fn add_instruction_hook(&mut self, va: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.add_instruction_hook(va)
        }
        fn add_code_hook_range(&mut self, lo: u32, hi: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.add_code_hook_range(lo, hi)
        }
        fn run_until_hook(
            &mut self,
            va: u32,
            n: u64,
        ) -> Result<pocket_cpu::StopReason, pocket_cpu::CpuError> {
            self.0.run_until_hook(va, n)
        }
        fn request_stop(&mut self) {
            self.0.request_stop();
        }
    }
    #[test]
    fn callback_byte_count_uses_the_abi_return_register() {
        let (cpu, mut kernel, _) = setup();
        let mut cpu = CallbackCpu(cpu, 0);
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let bytes = bitmap();
        let info = [
            60u32,
            0x1800,
            4096,
            0,
            0x2000,
            0,
            24,
            0x40000011,
            0,
            100,
            1000,
            1000,
            0x123400,
            0,
            u32::MAX,
        ];
        cpu.write_mem(
            0x1000,
            &info
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0x70001000,
            iat_va: 0,
            dll: "imgdecmp.dll".into(),
            binding: pocket_pe::ImportBinding::Name("DecompressImageIndirect".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            decompress(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x123400)
        );
        ctx.cpu.write_mem(0x1800, &bytes).unwrap();
        // A callback is free to leave the input handle in a0.
        ctx.cpu.write_reg(ArmReg::R0, 0x40000011).unwrap();
        ctx.cpu.write_return(bytes.len() as u32).unwrap();
        assert_eq!(
            decompress(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x123400)
        );
        ctx.cpu.write_reg(ArmReg::R0, 0x40000011).unwrap();
        ctx.cpu.write_return(0).unwrap();
        assert_eq!(
            decompress(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        let bitmap = ctx.cpu.read_u32_le(0x2000).unwrap();
        let decoded = ctx.kernel.gdi.bitmap(bitmap).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert!(ctx.kernel.gdi.image_decode_frames.is_empty());
    }
}

/// Only the pending decoder's reference belongs to this callback. Extra guest
/// AddRefs, caller buffers and bitmaps borrowed by the renderer retain owners.
pub(crate) struct ImageUnwindPlan {
    renderers: Vec<u32>,
    thread: usize,
    sp: u32,
}
pub(crate) fn prepare_unwind(ctx: &CallCtx<'_>, sp: u32) -> Result<ImageUnwindPlan, KernelError> {
    let thread = ctx.kernel.current_thread;
    let mut renderers = Vec::new();
    let mut references = std::collections::HashMap::<u32, u32>::new();
    for f in &ctx.kernel.gdi.image_decode_frames {
        if f.thread == thread && f.frame.sp <= sp {
            if let Some((_, renderer)) = f.completion {
                let count = references.entry(renderer).or_default();
                *count += 1;
                if ctx
                    .kernel
                    .gdi
                    .image_renderers
                    .get(&renderer)
                    .is_none_or(|state| state.refs < *count)
                {
                    return Err(KernelError::Dispatch(
                        "Invalid decoder exceptional renderer owner".into(),
                    ));
                }
                renderers.push(renderer);
            }
        }
    }
    Ok(ImageUnwindPlan {
        renderers,
        thread,
        sp,
    })
}
impl ImageUnwindPlan {
    pub(crate) fn apply(self, ctx: &mut CallCtx<'_>) {
        for renderer in self.renderers {
            release_renderer(ctx, renderer);
        }
        ctx.kernel
            .gdi
            .image_decode_frames
            .retain(|f| f.thread != self.thread || f.frame.sp > self.sp);
    }
}
