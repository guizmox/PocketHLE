//! Read prototype version strings from their Device Info formatter arguments.

use pocket_pe::{LoadedImage, LoadedSection};

const TEXT_FORMAT: &str = "Ver %s Date %S %S ";
const NUMERIC_FORMAT: &str = "Ver %.3f %s Date %S %S ";

pub(super) fn prototype(bytes: &[u8]) -> Option<String> {
    let text_format = wide_bytes(TEXT_FORMAT);
    let numeric_format = wide_bytes(NUMERIC_FORMAT);
    if ![&text_format, &numeric_format]
        .into_iter()
        .any(|format| bytes.windows(format.len()).any(|window| window == format))
    {
        return None;
    }
    let image = pocket_pe::load_bytes_bounded(bytes, super::MAX_VERSION_PROBE_BYTES).ok()?;
    if !matches!(
        image.machine,
        pocket_pe::machine::ARM | pocket_pe::machine::THUMB
    ) {
        return None;
    }
    for code in image
        .sections
        .iter()
        .filter(|section| section.is_executable())
    {
        for offset in (0..code.data.len()).step_by(4) {
            // These A32 builds pass the formatter in r1 and the version in r2
            // (UTF-16 pointer) or r2:r3 (IEEE double). Require the actual call
            // and its literal reference to the full Device Info format.
            if let Some(address) = arm_literal(code, offset, 1) {
                if arm_bl(code, offset + 4)
                    && image_bytes(&image, address).is_some_and(|b| b.starts_with(&text_format))
                {
                    if let Some(version) = offset
                        .checked_sub(4)
                        .and_then(|at| arm_literal(code, at, 2))
                        .and_then(|address| wide_string(&image, address))
                        .filter(|value| valid_text_version(value))
                    {
                        return Some(version);
                    }
                }
                if arm_bl(code, offset + 12)
                    && image_bytes(&image, address).is_some_and(|b| b.starts_with(&numeric_format))
                {
                    if let Some(version) = numeric_version(&image, code, offset) {
                        return Some(version);
                    }
                }
            }
        }
    }
    None
}

fn numeric_version(image: &LoadedImage, code: &LoadedSection, format: usize) -> Option<String> {
    let low = arm_literal(code, format + 4, 2)?;
    let high = arm_literal(code, format + 8, 3)?;
    let number = f64::from_bits(u64::from(high) << 32 | u64::from(low));
    if !(0.001..=99.999).contains(&number) {
        return None;
    }
    // The UTF-16 release suffix is the first stack argument after the double.
    if arm_word(code, format.checked_sub(8)?)? != 0xe58d_0000 {
        return None;
    }
    let address = arm_literal(code, format.checked_sub(16)?, 0)?;
    let suffix = wide_string(image, address)?;
    valid_release_candidate(&suffix).then(|| format!("{number:.3} {suffix}"))
}

fn arm_word(code: &LoadedSection, offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        code.data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn arm_literal(code: &LoadedSection, offset: usize, register: u32) -> Option<u32> {
    let word = arm_word(code, offset)?;
    if word & 0xff7f_f000 != (0xe51f_0000 | (register << 12)) {
        return None;
    }
    let displacement = (word & 0xfff) as isize;
    let displacement = if word & 0x0080_0000 == 0 {
        -displacement
    } else {
        displacement
    };
    arm_word(code, (offset + 8).checked_add_signed(displacement)?)
}

fn arm_bl(code: &LoadedSection, offset: usize) -> bool {
    arm_word(code, offset).is_some_and(|word| word >> 24 == 0xeb)
}

fn image_bytes(image: &LoadedImage, address: u32) -> Option<&[u8]> {
    let rva = address.checked_sub(image.image_base)?;
    image
        .sections
        .iter()
        .filter(|section| !section.is_executable())
        .find_map(|section| {
            let offset = rva.checked_sub(section.virtual_address)? as usize;
            section.data.get(offset..).filter(|tail| !tail.is_empty())
        })
}

fn wide_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn wide_string(image: &LoadedImage, address: u32) -> Option<String> {
    let mut result = String::new();
    for pair in image_bytes(image, address)?.chunks_exact(2).take(24) {
        match pair {
            [0, 0] => return Some(result),
            [byte @ b' '..=b'~', 0] => result.push(char::from(*byte)),
            _ => return None,
        }
    }
    None
}

fn valid_text_version(value: &str) -> bool {
    let (version, suffix) = value.split_once(' ').unwrap_or((value, ""));
    let Some((major, minor)) = version.split_once('.') else {
        return false;
    };
    !major.is_empty()
        && major.len() <= 2
        && minor.len() == 3
        && major
            .bytes()
            .chain(minor.bytes())
            .all(|byte| byte.is_ascii_digit())
        && (suffix.is_empty() || valid_release_candidate(suffix))
}

fn valid_release_candidate(suffix: &str) -> bool {
    suffix.strip_prefix("RC").is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}
