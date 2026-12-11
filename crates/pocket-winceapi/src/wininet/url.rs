//! URL_COMPONENTS uses caller buffers or borrowed slices of the original URL.
//! No native pointer, VFS path or allocation escapes this bounded ABI adapter.
use super::*;
use std::ops::Range;

pub(super) fn input(ctx: &mut CallCtx<'_>, p: u32, length: Option<u32>) -> net::Result<Vec<u8>> {
    if p == 0 {
        return if length.unwrap_or(0) == 0 {
            Ok(Vec::new())
        } else {
            Err(87)
        };
    }
    let mut bytes = Vec::new();
    let limit = length.unwrap_or(MAX_TEXT);
    if limit > MAX_TEXT {
        return Err(87);
    }
    for i in 0..limit {
        let at = p.checked_add(i).ok_or(87u32)?;
        if !probe(ctx, at, 1, Prot::READ) {
            return Err(87);
        }
        let byte = ctx.cpu.read_mem(at, 1).map_err(|_| 87u32)?[0];
        if byte == 0 {
            return if length.is_none() { Ok(bytes) } else { Err(87) };
        }
        bytes.push(byte);
    }
    if length.is_some() {
        Ok(bytes)
    } else {
        Err(87)
    }
}
struct Parts {
    scheme: u32,
    port: u16,
    fields: [Range<usize>; 6],
}
const ICU_BROWSER_MODE: u32 = 0x0200_0000;
const ICU_ENCODE_SPACES_ONLY: u32 = 0x0400_0000;
const ICU_NO_META: u32 = 0x0800_0000;
const ICU_DECODE: u32 = 0x1000_0000;
const ICU_NO_ENCODE: u32 = 0x2000_0000;
const ICU_ENCODE_PERCENT: u32 = 0x0000_1000;
const ICU_ESCAPE: u32 = 0x8000_0000;

fn unescape(raw: &[u16]) -> Vec<u16> {
    let mut result = Vec::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((&unit, tail)) = rest.split_first() {
        rest = tail;
        if unit == u16::from(b'%') {
            let digit = |n: u16| char::from_u32(u32::from(n))?.to_digit(16);
            if let [a, b, suffix @ ..] = tail {
                if let Some(value) = digit(*a).zip(digit(*b)).map(|(a, b)| a * 16 + b) {
                    result.push(value as u16);
                    rest = suffix;
                    continue;
                }
            }
        }
        result.push(unit);
    }
    result
}

fn simplify_path(path: &[u16]) -> Vec<u16> {
    const SLASH: u16 = b'/' as u16;
    const DOT: u16 = b'.' as u16;
    let absolute = path.first() == Some(&SLASH);
    let mut segments = path[usize::from(absolute)..]
        .split(|&c| c == SLASH)
        .peekable();
    let mut kept = Vec::<&[u16]>::new();
    while let Some(segment) = segments.next() {
        match segment {
            [DOT] => (),
            [DOT, DOT] if kept.last().is_some_and(|s| *s != [DOT, DOT]) => {
                kept.pop();
            }
            [DOT, DOT] if absolute => (),
            _ => {
                kept.push(segment);
                continue;
            }
        }
        if segments.peek().is_none() {
            kept.push(&[]);
        }
    }
    let mut result = Vec::with_capacity(path.len());
    if absolute {
        result.push(SLASH);
    }
    for (index, segment) in kept.into_iter().enumerate() {
        if index != 0 {
            result.push(SLASH);
        }
        result.extend_from_slice(segment);
    }
    result
}

fn canonical(raw: &[u16], flags: u32, narrow: bool) -> Vec<u16> {
    let mut end = raw.len();
    if flags & ICU_BROWSER_MODE != 0 {
        end = raw.iter().position(|&c| c == 35 || c == 63).unwrap_or(end);
    }
    let suffix = &raw[end..];
    if suffix.is_empty() {
        while end != 0 && matches!(raw[end - 1], 9..=13 | 32) {
            end -= 1;
        }
    }
    let mut head = if flags & ICU_DECODE != 0 {
        unescape(&raw[..end])
    } else {
        raw[..end].to_vec()
    };
    if flags & ICU_NO_META == 0 {
        let path = parse(&head)
            .map(|p| p.fields[4].clone())
            .unwrap_or_else(|| {
                0..head
                    .iter()
                    .position(|&c| c == 35 || c == 63)
                    .unwrap_or(head.len())
            });
        if head[path.clone()].contains(&(b'.' as u16)) {
            let simplified = simplify_path(&head[path.clone()]);
            head.splice(path, simplified);
        }
    }
    if flags & ICU_NO_ENCODE == 0 {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut encoded = Vec::with_capacity(head.len());
        for value in char::decode_utf16(head) {
            let c = value.unwrap_or(char::REPLACEMENT_CHARACTER);
            let unsafe_character = if flags & ICU_ENCODE_SPACES_ONLY != 0 {
                c == ' '
            } else {
                c <= ' '
                    || c == '\u{7f}'
                    || !c.is_ascii()
                    || "\"<>\\^\x60{|}".contains(c)
                    || (c == '%' && flags & ICU_ENCODE_PERCENT != 0)
            };
            if unsafe_character {
                let mut utf8 = [0; 4];
                let bytes = c.encode_utf8(&mut utf8).as_bytes();
                let byte = [c as u8];
                for &b in if narrow { &byte[..] } else { bytes } {
                    encoded.extend([
                        u16::from(b'%'),
                        u16::from(HEX[usize::from(b >> 4)]),
                        u16::from(HEX[usize::from(b & 15)]),
                    ]);
                }
            } else {
                let mut units = [0; 2];
                encoded.extend_from_slice(c.encode_utf16(&mut units));
            }
        }
        head = encoded;
    }
    head.extend_from_slice(suffix);
    head
}

fn read_url(ctx: &mut CallCtx<'_>, source: u32) -> Result<Option<Vec<u16>>, KernelError> {
    if source == 0 {
        return Ok(None);
    }
    if ansi(ctx) {
        Ok(input(ctx, source, None)
            .ok()
            .map(|bytes| bytes.into_iter().map(u16::from).collect()))
    } else {
        crate::guest_memory::wide(ctx, source, MAX_TEXT)
    }
}

fn write_url(
    ctx: &mut CallCtx<'_>,
    output: u32,
    length: u32,
    raw: &[u16],
    flags: u32,
) -> Result<DispatchOutcome, KernelError> {
    const FLAGS: u32 = ICU_BROWSER_MODE
        | ICU_DECODE
        | ICU_ENCODE_PERCENT
        | ICU_ENCODE_SPACES_ONLY
        | ICU_NO_ENCODE
        | ICU_NO_META;
    if flags & !FLAGS != 0
        || !crate::guest_memory::access(ctx, length, 4, Prot::READ | Prot::WRITE)?
    {
        return fail(ctx, 87);
    }
    if raw.is_empty() {
        return fail(ctx, 12005);
    }
    let narrow = ansi(ctx);
    let canonical = canonical(raw, flags, narrow);
    let required = canonical.len() as u32 + 1;
    let capacity = ctx.cpu.read_u32_le(length)?;
    if capacity < required {
        ctx.cpu.write_mem(length, &required.to_le_bytes())?;
        return fail(ctx, 122);
    }
    let bytes: Vec<u8> = if narrow {
        canonical.into_iter().chain([0]).map(|c| c as u8).collect()
    } else {
        canonical
            .into_iter()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    };
    if !crate::guest_memory::access(ctx, output, bytes.len() as u32, Prot::WRITE)? {
        return fail(ctx, 87);
    }
    ctx.cpu.write_mem(output, &bytes)?;
    ctx.cpu.write_mem(length, &(required - 1).to_le_bytes())?;
    done(ctx, 1)
}

pub(super) fn canonicalize(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let source = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let length = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    let Some(raw) = read_url(ctx, source)? else {
        return fail(ctx, 87);
    };
    write_url(ctx, output, length, &raw, flags)
}

fn resolve(base: &[u16], relative: &[u16]) -> Option<Vec<u16>> {
    const SLASH: u16 = b'/' as u16;
    const QUERY: u16 = b'?' as u16;
    const HASH: u16 = b'#' as u16;
    if parse(relative).is_some() {
        return Some(relative.to_vec());
    }
    let base_parts = parse(base)?;
    let scheme_end = base_parts.fields[0].end + 1;
    let path = &base_parts.fields[4];
    let authority = base.get(scheme_end..scheme_end + 2) == Some(&[SLASH, SLASH]);
    let mut add_slash = false;
    let prefix = match relative {
        [SLASH, SLASH, ..] => scheme_end,
        [SLASH, ..] => path.start,
        [QUERY, ..] => path.end,
        [] | [HASH, ..] => base.iter().position(|&c| c == HASH).unwrap_or(base.len()),
        _ => {
            let directory = base[path.clone()].iter().rposition(|&c| c == SLASH);
            add_slash = authority && directory.is_none();
            path.start + directory.map_or(0, |index| index + 1)
        }
    };
    let mut result = Vec::with_capacity(prefix + usize::from(add_slash) + relative.len());
    result.extend_from_slice(&base[..prefix]);
    if add_slash {
        result.push(SLASH);
    }
    result.extend_from_slice(relative);
    Some(result)
}

pub(super) fn combine(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let base = ctx.arg_u32(0)?;
    let relative = ctx.arg_u32(1)?;
    let output = ctx.arg_u32(2)?;
    let length = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    let Some(base) = read_url(ctx, base)? else {
        return fail(ctx, 87);
    };
    let Some(relative) = read_url(ctx, relative)? else {
        return fail(ctx, 87);
    };
    let Some(raw) = resolve(&base, &relative) else {
        return fail(ctx, 12005);
    };
    write_url(ctx, output, length, &raw, flags)
}

fn parse(raw: &[u16]) -> Option<Parts> {
    let colon = raw.iter().position(|&c| c == b':' as u16)?;
    if colon == 0
        || !raw[..colon].iter().enumerate().all(|(i, &c)| {
            c <= 127
                && ((c as u8).is_ascii_alphabetic()
                    || (i != 0 && ((c as u8).is_ascii_digit() || b"+-.".contains(&(c as u8)))))
        })
    {
        return None;
    }
    let name = String::from_utf16(&raw[..colon]).ok()?.to_ascii_lowercase();
    let (scheme, mut port) = match name.as_str() {
        "http" => (3, 80),
        "https" => (4, 443),
        "ftp" => (1, 21),
        "file" => (5, 0),
        _ => (0, 0),
    };
    let mut host = 0..0;
    let mut user = 0..0;
    let mut password = 0..0;
    let mut path_start = colon + 1;
    if raw.get(path_start..path_start + 2) == Some(&[47, 47]) {
        let start = path_start + 2;
        let end = raw[start..]
            .iter()
            .position(|c| [47, 63, 35].contains(c))
            .map(|n| start + n)
            .unwrap_or(raw.len());
        let mut h = start;
        if let Some(at) = raw[start..end]
            .iter()
            .rposition(|&c| c == 64)
            .map(|n| start + n)
        {
            let separator = raw[start..at]
                .iter()
                .position(|&c| c == 58)
                .map(|n| start + n);
            user = start..separator.unwrap_or(at);
            if let Some(c) = separator {
                password = c + 1..at;
            }
            h = at + 1;
        }
        let port_colon = if raw.get(h) == Some(&91) {
            let closing = raw[h..end].iter().position(|&c| c == 93).map(|n| h + n)?;
            if closing + 1 < end {
                if raw[closing + 1] != 58 {
                    return None;
                }
                Some(closing + 1)
            } else {
                None
            }
        } else {
            raw[h..end].iter().position(|&c| c == 58).map(|n| h + n)
        };
        host = h..port_colon.unwrap_or(end);
        if let Some(c) = port_colon {
            port = String::from_utf16(&raw[c + 1..end]).ok()?.parse().ok()?;
        }
        path_start = end;
    }
    let extra = raw[path_start..]
        .iter()
        .position(|c| [63, 35].contains(c))
        .map(|n| path_start + n)
        .unwrap_or(raw.len());
    Some(Parts {
        scheme,
        port,
        fields: [
            0..colon,
            host,
            user,
            password,
            path_start..extra,
            extra..raw.len(),
        ],
    })
}
pub(super) fn crack(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let n = ctx.arg_u32(1)?;
    let flags = ctx.arg_u32(2)?;
    let out = ctx.arg_u32(3)?;
    if !probe(ctx, out, 60, Prot::READ | Prot::WRITE) || ctx.cpu.read_u32_le(out)? != 60 || p == 0 {
        return fail(ctx, 87);
    }
    if flags & !(ICU_DECODE | ICU_ESCAPE) != 0 {
        return fail(ctx, 50);
    }
    let decode = flags != 0;
    let narrow = ansi(ctx);
    let unit = if narrow { 1 } else { 2 };
    let source = if narrow {
        match input(ctx, p, if n == 0 { None } else { Some(n) }) {
            Ok(b) => b.into_iter().map(u16::from).collect::<Vec<_>>(),
            Err(e) => return fail(ctx, e),
        }
    } else {
        match wide(ctx, p, if n == 0 { None } else { Some(n) }) {
            Ok(s) => s.encode_utf16().collect(),
            Err(e) => return fail(ctx, e),
        }
    };
    let Some(mut parts) = parse(&source) else {
        return fail(ctx, 12005);
    };
    let mut structure = ctx.cpu.read_mem(out, 60)?;
    // URLMon asks for the path alone, expecting WinINet to include the query.
    // Split off the extra information only when the caller requests it.
    if structure[56..60] == [0; 4] {
        parts.fields[4].end = parts.fields[5].end;
    }
    let mut writes = Vec::new();
    let mut short = false;
    for (offset, range) in [4usize, 16, 28, 36, 44, 52].into_iter().zip(parts.fields) {
        let dest = u32::from_le_bytes(structure[offset..offset + 4].try_into().unwrap());
        let capacity = u32::from_le_bytes(structure[offset + 4..offset + 8].try_into().unwrap());
        if capacity == 0 {
            continue;
        }
        if dest == 0 {
            // A transformed component belongs to a caller buffer. Borrowed
            // slices always describe the original URL.
            if decode {
                return fail(ctx, 87);
            }
            let Some(address) = p.checked_add(range.start as u32 * unit) else {
                return fail(ctx, 87);
            };
            structure[offset..offset + 4].copy_from_slice(&address.to_le_bytes());
            structure[offset + 4..offset + 8].copy_from_slice(&(range.len() as u32).to_le_bytes());
            continue;
        }
        let decoded;
        let field = if decode {
            decoded = unescape(&source[range]);
            &decoded[..]
        } else {
            &source[range]
        };
        let count = field.len() as u32;
        if capacity <= count {
            structure[offset + 4..offset + 8].copy_from_slice(&(count + 1).to_le_bytes());
            short = true;
            continue;
        }
        let terminated = field.iter().copied().chain([0]);
        let bytes: Vec<u8> = if narrow {
            terminated.map(|v| v as u8).collect()
        } else {
            terminated.flat_map(u16::to_le_bytes).collect()
        };
        if !probe(ctx, dest, bytes.len() as u32, Prot::WRITE) {
            return fail(ctx, 87);
        }
        writes.push((dest, bytes));
        structure[offset + 4..offset + 8].copy_from_slice(&count.to_le_bytes());
    }
    if !short {
        for (dest, bytes) in writes {
            ctx.cpu.write_mem(dest, &bytes)?;
        }
        structure[12..16].copy_from_slice(&parts.scheme.to_le_bytes());
        structure[24..26].copy_from_slice(&parts.port.to_le_bytes());
    }
    ctx.cpu.write_mem(out, &structure)?;
    if short {
        fail(ctx, 122)
    } else {
        done(ctx, 1)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn combine_resolves_relative_resources_and_handles_query_and_fragment_references() {
        let merged = |base: &str, relative: &str| {
            let base: Vec<_> = base.encode_utf16().collect();
            let relative: Vec<_> = relative.encode_utf16().collect();
            let full = resolve(&base, &relative).unwrap();
            String::from_utf16(&canonical(&full, ICU_BROWSER_MODE, true)).unwrap()
        };
        assert_eq!(
            merged("file:///windows/default.htm", "homelogo.gif"),
            "file:///windows/homelogo.gif"
        );
        assert_eq!(
            merged("http://host", "images/icon.gif"),
            "http://host/images/icon.gif"
        );
        assert_eq!(merged("https://a/b/c?q=1#old", "../d"), "https://a/d");
        assert_eq!(
            merged("https://a/b/c?q=1#old", "#new"),
            "https://a/b/c?q=1#new"
        );
        assert_eq!(merged("https://a/b/c?q=1#old", "?new"), "https://a/b/c?new");
        assert_eq!(
            merged("https://a/b/c", "//other/img.gif"),
            "https://other/img.gif"
        );
        assert_eq!(
            merged("https://a/b/c", "file:///windows/wince.htm"),
            "file:///windows/wince.htm"
        );
    }

    #[test]
    fn crack_decodes_components_into_owned_buffers_and_preserves_url_boundaries() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let source = b"file:///Windows/a%20b%3Fc.htm?x=%23\0";
        cpu.write_mem(0x1000, source).unwrap();
        let mut components = [0; 60];
        for (index, value) in [(0, 60u32), (44, 0x1200), (48, 64), (52, 0x1300), (56, 64)] {
            components[index..index + 4].copy_from_slice(&value.to_le_bytes());
        }
        cpu.write_mem(0x1100, &components).unwrap();
        let args = [0x1000, 0, ICU_ESCAPE, 0x1100];
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "wininet.dll",
                "InternetCrackUrlA",
                &args
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(0x1200, 19).unwrap(), b"/Windows/a b?c.htm\0");
        assert_eq!(cpu.read_mem(0x1300, 5).unwrap(), b"?x=#\0");
        assert_eq!(cpu.read_mem(0x1000, source.len() as u32).unwrap(), source);
    }

    #[test]
    fn crack_preserves_query_in_path_when_extra_info_is_not_requested() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let source = b"https://host/echo?q=one%20two\0";
        cpu.write_mem(0x1000, source).unwrap();
        let mut components = [0; 60];
        for (index, value) in [(0, 60u32), (44, 0x1200), (48, 64)] {
            components[index..index + 4].copy_from_slice(&value.to_le_bytes());
        }
        cpu.write_mem(0x1100, &components).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "wininet.dll",
                "InternetCrackUrlA",
                &[0x1000, 0, 0, 0x1100]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(0x1200, 18).unwrap(), b"/echo?q=one%20two\0");
    }

    #[test]
    fn canonicalization_preserves_browser_suffix_and_honors_flags() {
        let convert = |url: &str, flags| {
            String::from_utf16(&canonical(
                &url.encode_utf16().collect::<Vec<_>>(),
                flags,
                false,
            ))
            .unwrap()
        };
        assert_eq!(
            convert(
                "file:///windows/./x/../default.htm?name=%20#top ",
                ICU_BROWSER_MODE | ICU_DECODE
            ),
            "file:///windows/default.htm?name=%20#top "
        );
        assert_eq!(
            convert("https://[::1]:8080/a%20b/../c%20d#end  ", ICU_DECODE),
            "https://[::1]:8080/c%20d#end"
        );
        assert_eq!(
            convert(
                "file:///a/../b%20c",
                ICU_NO_META | ICU_NO_ENCODE | ICU_DECODE
            ),
            "file:///a/../b c"
        );
        assert_eq!(
            convert("http://x/%20", ICU_ENCODE_PERCENT),
            "http://x/%2520"
        );
    }

    #[test]
    fn canonicalize_counts_ansi_bytes_and_unicode_units_and_does_not_write_a_short_buffer() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let source = "file:///windows/default.htm";
        for (name, wide) in [
            ("InternetCanonicalizeUrlA", false),
            ("InternetCanonicalizeUrlW", true),
        ] {
            let bytes = if wide {
                source
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>()
            } else {
                [source.as_bytes(), &[0]].concat()
            };
            cpu.write_mem(0x1000, &bytes).unwrap();
            cpu.write_mem(0x1100, &[0xa5; 64]).unwrap();
            cpu.write_mem(0x1200, &1u32.to_le_bytes()).unwrap();
            let args = [0x1000, 0x1100, 0x1200, ICU_BROWSER_MODE | ICU_DECODE];
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "wininet.dll",
                    name,
                    &args
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), source.len() as u32 + 1);
            assert_eq!(cpu.read_mem(0x1100, 64).unwrap(), [0xa5; 64]);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "wininet.dll",
                    name,
                    &args
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), source.len() as u32);
            assert_eq!(cpu.read_mem(0x1100, bytes.len() as u32).unwrap(), bytes);
        }
    }

    #[test]
    fn authorities_ports_and_query_are_separate_slices() {
        let s: Vec<_> = "https://user:pass@[::1]:8875/path?q=1#anchor"
            .encode_utf16()
            .collect();
        let p = parse(&s).unwrap();
        assert_eq!((p.scheme, p.port), (4, 8875));
        let fields: Vec<_> = p
            .fields
            .into_iter()
            .map(|r| String::from_utf16(&s[r]).unwrap())
            .collect();
        assert_eq!(
            fields,
            ["https", "[::1]", "user", "pass", "/path", "?q=1#anchor"]
        );
        assert!(parse(&"http://host:99999/".encode_utf16().collect::<Vec<_>>()).is_none());
    }
}
