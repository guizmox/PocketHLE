//! WinCE locale queries, Unicode classification and code-page conversion.

use super::{case_wide_unit, set_thread_error, write_wide_str, ERROR_INVALID_PARAMETER};
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};

pub(super) fn register_collation(d: &mut WinCeDispatcher, dll: &str) {
    d.register_handler(dll, "CompareStringW", compare_string_w);
    d.register_handler(dll, "LCMapStringW", lc_map_string_w);
    d.register_handler(dll, "GetStringTypeW", get_string_type_w);
    d.register_handler(dll, "GetStringTypeExW", get_string_type_ex_w);
}

pub(super) fn register_locale(d: &mut WinCeDispatcher, dll: &str) {
    d.register_handler(dll, "ConvertDefaultLocale", convert_default_locale);
    d.register_handler(dll, "GetSystemDefaultLangID", super::en_us_lang_id);
    d.register_handler(dll, "GetThreadLocale", super::en_us_lang_id);
    d.register_handler(dll, "IsValidLocale", is_valid_locale);
    d.register_handler(dll, "GetLocaleInfoW", get_locale_info_w);
    d.register_handler(dll, "GetACP", get_acp);
    d.register_handler(dll, "IsValidCodePage", is_valid_code_page);
    d.register_handler(dll, "GetCPInfo", get_cp_info);
}

pub(super) fn register_conversion(d: &mut WinCeDispatcher, dll: &str) {
    d.register_handler(dll, "MultiByteToWideChar", multi_byte_to_wide_char);
    d.register_handler(dll, "WideCharToMultiByte", wide_char_to_multi_byte);
}

fn nls_failure(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn nls_input(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    count: u32,
) -> Result<Option<Vec<u16>>, KernelError> {
    if count == u32::MAX {
        return crate::guest_memory::wide(ctx, pointer, 0x10000);
    }
    if count == 0
        || count > 0x10000
        || !crate::guest_memory::access(ctx, pointer, count * 2, Prot::READ)?
    {
        return Ok(None);
    }
    let bytes = ctx.cpu.read_mem(pointer, count * 2)?;
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect(),
    ))
}

fn lc_map_string_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let flags = ctx.arg_u32(1)?;
    if !matches!(flags, 0x100 | 0x200) {
        return nls_failure(ctx, 1004);
    }
    let (source, count) = (ctx.arg_u32(2)?, ctx.arg_u32(3)?);
    let Some(units) = nls_input(ctx, source, count)? else {
        return nls_failure(ctx, ERROR_INVALID_PARAMETER);
    };
    let mut mapped: Vec<u16> = units
        .into_iter()
        .map(|unit| case_wide_unit(unit, flags == 0x200))
        .collect();
    if count == u32::MAX {
        mapped.push(0);
    }
    let (out, capacity) = (ctx.arg_u32(4)?, ctx.arg_u32(5)?);
    let length = mapped.len() as u32;
    if capacity != 0 {
        if (capacity as i32) < 0 || !crate::guest_memory::access(ctx, out, length * 2, Prot::WRITE)?
        {
            return nls_failure(ctx, ERROR_INVALID_PARAMETER);
        }
        if capacity < length {
            return nls_failure(ctx, 122);
        }
        let bytes: Vec<_> = mapped.into_iter().flat_map(u16::to_le_bytes).collect();
        ctx.cpu.write_mem(out, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(length))
}

fn get_string_type_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    get_string_types(ctx, 0)
}

fn get_string_type_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Classification of the wide input does not require ANSI locale conversion.
    get_string_types(ctx, 1)
}

fn get_string_types(ctx: &mut CallCtx<'_>, first: u8) -> Result<DispatchOutcome, KernelError> {
    use unicode_general_category::{get_general_category, GeneralCategory::*};
    let kind = ctx.arg_u32(first)?;
    if !matches!(kind, 1 | 4) {
        return nls_failure(ctx, 1004);
    }
    let (source, count, out) = (
        ctx.arg_u32(first + 1)?,
        ctx.arg_u32(first + 2)?,
        ctx.arg_u32(first + 3)?,
    );
    let Some(mut units) = nls_input(ctx, source, count)? else {
        return nls_failure(ctx, ERROR_INVALID_PARAMETER);
    };
    if count == u32::MAX {
        units.push(0);
    }
    if !crate::guest_memory::access(ctx, out, units.len() as u32 * 2, Prot::WRITE)? {
        return nls_failure(ctx, ERROR_INVALID_PARAMETER);
    }
    let types: Vec<_> = units
        .into_iter()
        .flat_map(|unit| {
            let Some(ch) = char::from_u32(u32::from(unit)) else {
                return 0u16.to_le_bytes();
            };
            let category = get_general_category(ch);
            if kind == 4 {
                return character_type_three(ch, category).to_le_bytes();
            }
            let mut flags: u16 = match category {
                Unassigned => 0,
                UppercaseLetter => 0x201,
                LowercaseLetter => 0x202,
                DecimalNumber => 0x204,
                Control | Format => 0x220,
                ConnectorPunctuation | DashPunctuation | OpenPunctuation | ClosePunctuation
                | InitialPunctuation | FinalPunctuation | OtherPunctuation => 0x210,
                _ => 0x200,
            };
            if ch.is_alphabetic() {
                flags |= 0x100;
            }
            if ch.is_whitespace() {
                flags |= 0x08;
            }
            if ch == '\t' || category == SpaceSeparator {
                flags |= 0x40;
            }
            if ch.is_ascii_hexdigit() || matches!(ch, '０'..='９' | 'Ａ'..='Ｆ' | 'ａ'..='ｆ')
            {
                flags |= 0x80;
            }
            flags.to_le_bytes()
        })
        .collect();
    ctx.cpu.write_mem(out, &types)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn character_type_three(ch: char, category: unicode_general_category::GeneralCategory) -> u16 {
    use unicode_general_category::GeneralCategory::*;
    // Use Unicode properties for the extended flags instead of guessing them
    // from the active code page. CE's original character tables vary by ROM.
    let mut flags = match category {
        NonspacingMark | EnclosingMark => 0x0001,
        SpacingMark => 0x0004,
        MathSymbol | CurrencySymbol | ModifierSymbol | OtherSymbol => 0x0008,
        _ => 0,
    };
    if unicode_normalization::char::canonical_combining_class(ch) != 0 {
        flags |= 0x0002;
    }
    flags |= match ch {
        '\u{3041}'..='\u{309f}' => 0x0020,
        '\u{30a1}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' => 0x0010,
        '\u{ff66}'..='\u{ff9d}' => 0x0050,
        '\u{ff61}'..='\u{ff65}' | '\u{ff9e}'..='\u{ffdc}' | '\u{ffe8}'..='\u{ffee}' => 0x0040,
        '\u{3000}' | '\u{ff01}'..='\u{ff60}' | '\u{ffe0}'..='\u{ffe6}' => 0x0080,
        '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' => 0x0100,
        '\u{0640}' => 0x0200,
        _ => 0,
    };
    if ch.is_alphabetic() {
        flags |= 0x8000;
    }
    flags
}

fn compare_string_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const NORM_IGNORECASE: u32 = 1;
    const NORM_IGNOREKANATYPE: u32 = 0x10000;
    const NORM_IGNOREWIDTH: u32 = 0x20000;
    const ERROR_INVALID_FLAGS: u32 = 1004;

    let flags = ctx.arg_u32(1)?;
    if flags & !(NORM_IGNORECASE | NORM_IGNOREKANATYPE | NORM_IGNOREWIDTH) != 0 {
        set_thread_error(ctx, ERROR_INVALID_FLAGS);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let first = (ctx.arg_u32(2)?, ctx.arg_u32(3)?);
    let second = (ctx.arg_u32(4)?, ctx.arg_u32(5)?);
    let (Some(first), Some(second)) = (
        nls_input(ctx, first.0, first.1)?,
        nls_input(ctx, second.0, second.1)?,
    ) else {
        return nls_failure(ctx, ERROR_INVALID_PARAMETER);
    };
    // Without locale collation tables, preserve deterministic Unicode ordering.
    let fold = |units: &[u16]| {
        use unicode_normalization::UnicodeNormalization;
        let mut text = String::new();
        for ch in char::decode_utf16(units.iter().copied()) {
            let ch = ch.unwrap_or(char::REPLACEMENT_CHARACTER);
            if flags & NORM_IGNOREWIDTH != 0 && matches!(ch, '\u{3000}' | '\u{ff00}'..='\u{ffef}') {
                text.extend(std::iter::once(ch).nfkc());
            } else {
                text.push(ch);
            }
        }
        if flags & NORM_IGNOREWIDTH != 0 {
            text = text.nfc().collect();
        }
        if flags & NORM_IGNOREKANATYPE != 0 {
            text = text
                .chars()
                .map(|ch| match ch {
                    '\u{30a1}'..='\u{30f6}' | '\u{30fd}'..='\u{30fe}' => {
                        char::from_u32(u32::from(ch) - 0x60).unwrap_or(ch)
                    }
                    _ => ch,
                })
                .collect();
        }
        if flags & NORM_IGNORECASE != 0 {
            text = text.to_lowercase();
        }
        text
    };
    let order = if flags == 0 {
        first.cmp(&second)
    } else {
        fold(&first)
            .encode_utf16()
            .cmp(fold(&second).encode_utf16())
    };
    Ok(DispatchOutcome::ReturnedR0(match order {
        std::cmp::Ordering::Less => 1,
        std::cmp::Ordering::Equal => 2,
        std::cmp::Ordering::Greater => 3,
    }))
}

pub(super) const DEFAULT_LOCALE: u32 = 0x0409;

/// CE accepts both default LCIDs and primary languages with SUBLANG_NEUTRAL.
/// Preserve the sort ID and leave explicit sublanguages and invariant locales alone.
fn convert_default_locale(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const SUBLANG_DEFAULT: u32 = 1 << 10;
    const SUBLANG_MASK: u32 = 0xfc00;
    let locale = ctx.arg_u32(0)?;
    let resolved = match locale {
        0 | 0x0400 | 0x0800 => DEFAULT_LOCALE,
        0x007f => locale,
        _ if locale & 0xfff0_0000 == 0 && locale & SUBLANG_MASK == 0 && locale & 0x3ff != 0 => {
            locale | SUBLANG_DEFAULT
        }
        _ => locale,
    };
    Ok(DispatchOutcome::ReturnedR0(resolved))
}

// The observed CE 3/4/6 layout has five DWORDs followed by (LCID, offset)
// pairs. Recognize the layout before interpreting the first table as locales.
fn image_locale(kernel: &mut pocket_kernel::KernelState, locale: u32) -> Option<bool> {
    if kernel.ce_version.is_none() || kernel.is_ce211_image() {
        return None;
    }
    let vfs = &mut kernel.vfs;
    let handle = vfs
        .open_file(r"\Windows\wince.nls", 1, 1, 3, false, 0)
        .ok()?
        .handle;
    let found = (|| {
        let size = vfs.size(handle)?;
        let mut header = [0; 20];
        if vfs.read(handle, &mut header)? != header.len()
            || header[4..8] != 1u32.to_le_bytes()
            || header[8..12] != 3u32.to_le_bytes()
        {
            return None;
        }
        let count = u32::from_le_bytes(header[..4].try_into().ok()?);
        if !(1..=4096).contains(&count) {
            return None;
        }
        let mut entries = vec![0; count as usize * 8];
        if vfs.read(handle, &mut entries)? != entries.len() {
            return None;
        }
        let mut valid = false;
        for entry in entries.chunks_exact(8) {
            let offset = u32::from_le_bytes(entry[4..].try_into().ok()?);
            if u64::from(offset) >= size || offset < 20 + count * 8 {
                return None;
            }
            valid |= entry[..4] == locale.to_le_bytes();
        }
        Some(valid)
    })();
    vfs.close(handle);
    found
}

fn is_valid_locale(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let locale = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    // CE tests its installed table for both LCID_INSTALLED and LCID_SUPPORTED.
    let valid = matches!(flags, 1 | 2)
        && locale != 0
        && image_locale(ctx.kernel, locale).unwrap_or(locale == DEFAULT_LOCALE);
    Ok(DispatchOutcome::ReturnedR0(u32::from(valid)))
}

fn get_locale_info_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let locale = ctx.arg_u32(0)?;
    let kind = ctx.arg_u32(1)?;
    let dst = ctx.arg_u32(2)?;
    let cap = ctx.arg_u32(3)?;
    const NO_USER_OVERRIDE: u32 = 0x80000000;
    let (key, default) = match kind & !NO_USER_OVERRIDE {
        2 => ("", "en-US"),
        4 => ("", "English"),
        0xd => ("iMeasure", "1"),
        0xe => ("sDecimal", "."),
        0xf => ("sThousand", ","),
        0x10 => ("sGrouping", "3;0"),
        0x11 => ("iDigits", "2"),
        0x12 => ("iLZero", "1"),
        0x14 => ("sCurrency", "$"),
        0x15 => ("", "USD"),
        0x50 => ("sPositiveSign", ""),
        0x51 => ("sNegativeSign", "-"),
        _ => {
            set_thread_error(ctx, 1004);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    let mut value = default.to_owned();
    if kind & NO_USER_OVERRIDE == 0
        && !key.is_empty()
        && matches!(locale, 0 | 0x400 | DEFAULT_LOCALE)
    {
        if let Some(pocket_kernel::registry::RegistryValue::Sz(user)) = ctx
            .kernel
            .registry
            .value(r"HKCU\ControlPanel\International", key)
        {
            value = user;
        }
    }
    let needed = value.encode_utf16().count() as u32 + 1;
    if cap != 0 {
        if cap < needed || !crate::guest_memory::access(ctx, dst, needed * 2, Prot::WRITE)? {
            set_thread_error(
                ctx,
                if cap < needed {
                    122
                } else {
                    ERROR_INVALID_PARAMETER
                },
            );
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        write_wide_str(ctx.cpu, dst, cap, &value)?;
    }
    Ok(DispatchOutcome::ReturnedR0(needed))
}

fn get_acp(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1252))
}

// Describe only encodings available to the shared conversion functions. A
// UTF-8 code point occupies at most four bytes; single-byte pages have no lead
// bytes. Unknown pages fail without changing the caller's CPINFO structure.
fn code_page_width(page: u32) -> Option<u32> {
    match page {
        0 | 1 | 3 | 1252 | 28591 | 20127 => Some(1),
        65001 => Some(4),
        _ => None,
    }
}
fn is_valid_code_page(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let page = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(u32::from(matches!(
        page,
        1252 | 28591 | 20127 | 65001
    ))))
}
fn get_cp_info(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let page = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let Some(width) = code_page_width(page) else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !crate::guest_memory::access(ctx, out, 20, pocket_cpu::Prot::WRITE)? {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut info = [0u8; 20];
    info[..4].copy_from_slice(&width.to_le_bytes());
    info[4] = b'?';
    ctx.cpu.write_mem(out, &info)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

// ---------- Codepage conversion ----------
//
// Most PPC games call `MultiByteToWideChar` / `WideCharToMultiByte`
// with CP_ACP (0) or CP_UTF8 (65001). The default `r0=0` stub
// makes the game think the conversion failed and frequently leads
// to a NULL deref a few frames later when the resulting empty
// string is treated as a valid pointer.

const CP_UTF8: u32 = 65001;

/// `int MultiByteToWideChar(UINT cp, DWORD flags, LPCSTR src,
///     int cbSrc, LPWSTR dst, int cchDst)`
fn multi_byte_to_wide_char(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let codepage = ctx.arg_u32(0)?;
    let _flags = ctx.arg_u32(1)?;
    let src = ctx.arg_u32(2)?;
    let cb_src_signed = ctx.arg_u32(3)? as i32;
    let dst = ctx.arg_u32(4)?;
    let cch_dst = ctx.arg_u32(5)? as i32;

    if src == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    // -1 means: src is null-terminated, include the null in the output.
    let include_null = cb_src_signed < 0;
    let cb_src = if cb_src_signed < 0 {
        let mut n = 0u32;
        loop {
            let b = ctx.cpu.read_mem(src + n, 1)?;
            n += 1;
            if b[0] == 0 {
                break;
            }
            if n > 0x40000 {
                break;
            }
        }
        n
    } else {
        cb_src_signed as u32
    };

    let raw = ctx.cpu.read_mem(src, cb_src)?;

    let wides: Vec<u16> = match codepage {
        CP_UTF8 => {
            let s = String::from_utf8_lossy(if include_null && raw.last() == Some(&0) {
                &raw[..raw.len() - 1]
            } else {
                &raw[..]
            });
            let mut v: Vec<u16> = s.encode_utf16().collect();
            if include_null {
                v.push(0);
            }
            v
        }
        _ => {
            // CP_ACP / OEM / anything else -> treat as latin-1.
            let body = if include_null && raw.last() == Some(&0) {
                &raw[..raw.len() - 1]
            } else {
                &raw[..]
            };
            let mut v: Vec<u16> = body.iter().map(|&b| b as u16).collect();
            if include_null {
                v.push(0);
            }
            v
        }
    };

    let needed = wides.len() as i32;
    if cch_dst == 0 || dst == 0 {
        return Ok(DispatchOutcome::ReturnedR0(needed as u32));
    }

    let to_write = needed.min(cch_dst) as usize;
    let mut buf = Vec::with_capacity(to_write * 2);
    for w in &wides[..to_write] {
        buf.extend_from_slice(&w.to_le_bytes());
    }
    if !buf.is_empty() {
        ctx.cpu.write_mem(dst, &buf)?;
    }
    Ok(DispatchOutcome::ReturnedR0(to_write as u32))
}

/// `int WideCharToMultiByte(UINT cp, DWORD flags, LPCWSTR src,
///     int cchSrc, LPSTR dst, int cbDst, LPCCH defChar,
///     LPBOOL usedDefault)`
fn wide_char_to_multi_byte(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let codepage = ctx.arg_u32(0)?;
    let _flags = ctx.arg_u32(1)?;
    let src = ctx.arg_u32(2)?;
    let cch_src_signed = ctx.arg_u32(3)? as i32;
    let dst = ctx.arg_u32(4)?;
    let cb_dst = ctx.arg_u32(5)? as i32;
    let _def_char = ctx.arg_u32(6)?;
    let used_default = ctx.arg_u32(7)?;

    if src == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    let include_null = cch_src_signed < 0;
    let cch_src = if cch_src_signed < 0 {
        let mut n = 0u32;
        loop {
            let b = ctx.cpu.read_mem(src + n * 2, 2)?;
            n += 1;
            if b[0] == 0 && b[1] == 0 {
                break;
            }
            if n > 0x40000 {
                break;
            }
        }
        n
    } else {
        cch_src_signed as u32
    };

    let mut wides: Vec<u16> = Vec::with_capacity(cch_src as usize);
    for i in 0..cch_src {
        let b = ctx.cpu.read_mem(src + i * 2, 2)?;
        wides.push(u16::from_le_bytes([b[0], b[1]]));
    }
    let body: &[u16] = if include_null && wides.last() == Some(&0) {
        &wides[..wides.len() - 1]
    } else {
        &wides[..]
    };

    let mut hit_default = false;
    let bytes: Vec<u8> = match codepage {
        CP_UTF8 => {
            let s = String::from_utf16_lossy(body);
            let mut v: Vec<u8> = s.into_bytes();
            if include_null {
                v.push(0);
            }
            v
        }
        _ => {
            // CP_ACP / OEM / anything else -> latin-1 (clamp >0xFF to '?').
            let mut v: Vec<u8> = Vec::with_capacity(body.len() + 1);
            for &w in body {
                if w <= 0xFF {
                    v.push(w as u8);
                } else {
                    v.push(b'?');
                    hit_default = true;
                }
            }
            if include_null {
                v.push(0);
            }
            v
        }
    };

    if used_default != 0 {
        let flag = if hit_default { 1u32 } else { 0u32 };
        ctx.cpu.write_mem(used_default, &flag.to_le_bytes())?;
    }

    let needed = bytes.len() as i32;
    if cb_dst == 0 || dst == 0 {
        return Ok(DispatchOutcome::ReturnedR0(needed as u32));
    }

    let to_write = (needed.min(cb_dst)) as usize;
    if to_write > 0 {
        ctx.cpu.write_mem(dst, &bytes[..to_write])?;
    }
    Ok(DispatchOutcome::ReturnedR0(to_write as u32))
}
