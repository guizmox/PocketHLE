//! SDL 1.2.13 for WinCE omitted WIN_Activate in GAPI_CreateDevice.
//! Reproduce SDL 1.2.15's binding before mapping the image. No guest code,
//! message delivery or exception path changes. See SDL_gapivideo.c and
//! https://discourse.libsdl.org/t/wince-gapi-fixes/15984

#[cfg(test)]
mod tests;

use super::{ByteOrder, LittleEndian, LoadedImage, LoadedSection};
use std::ops::Range;

impl LoadedImage {
    /// Bind the missing SDL callback only for a verified legacy ARM layout.
    pub fn bind_sdl_gapi_activation(&mut self, callback: u32) {
        if callback == 0 || callback & 3 != 0 {
            return;
        }
        let Some((section, offset)) = activation_slot(self) else {
            return;
        };
        self.sections[section].data[offset..offset + 4].copy_from_slice(&callback.to_le_bytes());
        log::info!("SDL 1.2.13: bound GAPI_Activate");
    }
}

fn word(bytes: &[u8]) -> u32 {
    LittleEndian::read_u32(bytes)
}

// Resolve ARM LDR Rd, [pc, +/-imm12] in the same section. Reject wraparound.
fn literal(code: &[u8], offset: usize) -> Option<u32> {
    let op = word(code.get(offset..offset.checked_add(4)?)?);
    if op & 0xff7f_0003 != 0xe51f_0000 {
        return None;
    }
    let displacement = (op & 0xfff) as usize;
    let pc = offset.checked_add(8)?;
    let address = if op & (1 << 23) != 0 {
        pc.checked_add(displacement)?
    } else {
        pc.checked_sub(displacement)?
    };
    Some(word(code.get(address..address.checked_add(4)?)?))
}

fn bytes(section: &LoadedSection, rva: u32, len: usize) -> Option<&[u8]> {
    let start = rva.checked_sub(section.virtual_address)? as usize;
    let end = start.checked_add(len)?;
    if end > section.virtual_size as usize {
        return None;
    }
    section.data.get(start..end)
}

fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn activation_slot(image: &LoadedImage) -> Option<(usize, usize)> {
    let version = *image.exports.get("SDL_Linked_Version")?;
    let init = *image.exports.get("SDL_VideoInit")?;
    let register = *image.exports.get("SDL_RegisterApp")?;
    let (_, table) = image.ce_pdata()?;
    let (records, _) = table.as_chunks::<8>();
    let base = image.image_base;
    let code = image
        .sections
        .iter()
        .find(|s| s.is_executable() && !s.is_writable() && bytes(s, version, 8).is_some())?;
    let text = &code.data;
    let function = |va: u32| {
        let index = records.binary_search_by_key(&va, |r| word(r)).ok()?;
        let (range, thumb) = image.ce_function_range(&records[index])?;
        let rva = va.checked_sub(base)?;
        if thumb || va & 3 != 0 || range.len() > 16 * 1024 {
            return None;
        }
        bytes(code, rva, range.len())?;
        let start = (rva - code.virtual_address) as usize;
        Some(start..start.checked_add(range.len())?)
    };
    let data = |va: u32, n: usize| {
        let rva = va.checked_sub(base)?;
        image.sections.iter().find_map(|s| bytes(s, rva, n))
    };
    // SDL_Linked_Version returns the address of a constant SDL_version.
    let version = function(base.checked_add(version)?)?;
    if version.len() < 8
        || word(&text[version.start..]) & 0xf000 != 0
        || !matches!(word(&text[version.start + 4..]), 0xe1a0_f00e | 0xe12f_ff1e)
        || data(literal(text, version.start)?, 3)? != [1, 2, 13]
    {
        return None;
    }
    let references = |body: Range<usize>| body.step_by(4).filter_map(|i| literal(text, i));
    let registration = function(base.checked_add(register)?)?;
    let wnd_proc = unique(references(registration).filter_map(function))?;
    let slot = activation_call(text, wnd_proc)?;
    let rva = slot.checked_sub(base)?;
    if slot & 3 != 0 || rva.checked_add(4)? > image.size_of_image {
        return None;
    }
    let (index, section) = unique(
        image
            .sections
            .iter()
            .enumerate()
            .filter(|(_, s)| bytes(s, rva, 4).is_some()),
    )?;
    if !section.is_writable() || section.is_executable() || bytes(section, rva, 4)? != [0; 4] {
        return None;
    }

    // Independently verify the producer in the two video drivers. A fixed
    // GAPI constructor already references WIN_Activate and must be left alone.
    let init = function(base.checked_add(init)?)?;
    let (gapi, dib) = unique(references(init).filter_map(|list| drivers(list, data)))?;
    if references(function(gapi)?).any(|p| p == slot) {
        return None;
    }
    let assigned = dib_assignment(text, function(dib)?, slot)?;
    function(assigned)?;
    Some((index, (rva - section.virtual_address) as usize))
}

// SDL_VideoInit's null-terminated VideoBootStrap* list. Each descriptor
// contains name, description, available and create.
fn drivers<'a>(list: u32, data: impl Fn(u32, usize) -> Option<&'a [u8]>) -> Option<(u32, u32)> {
    let mut gapi = None;
    let mut dib = None;
    for i in 0..32 {
        let item = word(data(list.checked_add(i * 4)?, 4)?);
        if item == 0 {
            return Some((gapi?, dib?));
        }
        let entry = data(item, 16)?;
        let name = word(entry);
        let target = if data(name, 5)? == b"gapi\0" {
            &mut gapi
        } else if data(name, 7)? == b"windib\0" {
            &mut dib
        } else {
            continue;
        };
        if target.replace(word(&entry[12..])).is_some() {
            return None;
        }
    }
    None
}

// Track only straight-line literal loads and stores in DIB_CreateDevice.
// Lose provenance at any instruction whose effects we don't model.
fn dib_assignment(text: &[u8], body: Range<usize>, slot: u32) -> Option<u32> {
    let mut regs = [None; 16];
    let mut target = None;
    for i in body.step_by(4) {
        let op = word(&text[i..]);
        let rd = ((op >> 12) & 15) as usize;
        let rn = ((op >> 16) & 15) as usize;
        match op & 0xfff0_0000 {
            0xe580_0000 => {
                if op & 0xfff == 0 && regs[rn] == Some(slot) {
                    if target.is_some() {
                        return None;
                    }
                    target = Some(regs[rd]?);
                }
            }
            0xe590_0000 | 0xe510_0000 if rd != 15 => regs[rd] = literal(text, i),
            0xe3a0_0000 if rd != 15 => regs[rd] = None,
            _ => regs.fill(None),
        }
    }
    target
}

// WIN_WindowProc calls SDL_PrivateAppActive(0, SDL_APPINPUTFOCUS |
// SDL_APPACTIVE), saves its result and calls WIN_Activate(video, active,
// minimized). Allow the compiler to choose the registers and argument order.
fn activation_call(text: &[u8], body: Range<usize>) -> Option<u32> {
    let calls = text[body.clone()].windows(10 * 4).step_by(4).enumerate();
    unique(calls.filter_map(|(index, block)| {
        let op = |n: usize| word(&block[4 * n..]);
        let reg = (op(3) >> 12) & 15;
        if op(0) != 0xe3a0_0000
            || op(1) != 0xe3a0_1006
            || op(2) >> 24 != 0xeb
            || !(3..=12).contains(&reg)
            || op(4) & 0xfff0_f000 != 0xe580_0000
            || op(8) != 0xe1a0_e00f
            || op(9) != (0xe590_f000 | (reg << 16))
        {
            return None;
        }
        let mut args = [op(5), op(6), op(7)].map(|v| v & !15);
        args.sort_unstable();
        if args != [0xe1a0_0000, 0xe1a0_1000, 0xe1a0_2000] {
            return None;
        }
        literal(text, body.start + index * 4 + 12)
    }))
}
