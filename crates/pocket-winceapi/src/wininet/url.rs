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
    // Transforming a URL cannot return slices into the unchanged input buffer.
    // Unsupported transformations are explicit, rather than silently ignored.
    if flags != 0 {
        return fail(ctx, 50);
    }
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
    let Some(parts) = parse(&source) else {
        return fail(ctx, 12005);
    };
    let mut structure = ctx.cpu.read_mem(out, 60)?;
    let mut writes = Vec::new();
    let mut short = false;
    for (offset, range) in [4usize, 16, 28, 36, 44, 52].into_iter().zip(parts.fields) {
        let dest = u32::from_le_bytes(structure[offset..offset + 4].try_into().unwrap());
        let capacity = u32::from_le_bytes(structure[offset + 4..offset + 8].try_into().unwrap());
        if capacity == 0 {
            continue;
        }
        let count = range.len() as u32;
        if dest == 0 {
            let Some(address) = p.checked_add(range.start as u32 * unit) else {
                return fail(ctx, 87);
            };
            structure[offset..offset + 4].copy_from_slice(&address.to_le_bytes());
            structure[offset + 4..offset + 8].copy_from_slice(&count.to_le_bytes());
        } else if capacity <= count {
            structure[offset + 4..offset + 8].copy_from_slice(&(count + 1).to_le_bytes());
            short = true;
        } else {
            let bytes: Vec<u8> = if narrow {
                source[range].iter().map(|&v| v as u8).chain([0]).collect()
            } else {
                source[range]
                    .iter()
                    .copied()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect()
            };
            if !probe(ctx, dest, bytes.len() as u32, Prot::WRITE) {
                return fail(ctx, 87);
            }
            writes.push((dest, bytes));
            structure[offset + 4..offset + 8].copy_from_slice(&count.to_le_bytes());
        }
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
