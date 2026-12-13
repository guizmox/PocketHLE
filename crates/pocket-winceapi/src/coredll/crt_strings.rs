//! Guest CRT narrow and wide strings, character conversion and numeric parsing.

use super::*;

pub(super) fn strlen(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let s = ctx.arg_u32(0)?;
    let len = read_crt_cstr(ctx, s)?.len() as u32;
    Ok(DispatchOutcome::ReturnedR0(len))
}

pub(super) fn wcslen(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let s = ctx.arg_u32(0)?;
    let chars = read_wstr(ctx, s, 0x10000)?.len() as u32;
    Ok(DispatchOutcome::ReturnedR0(chars))
}

/// Windows CE wchar_t is a 16-bit unit: reverse units in place, leaving
/// the terminator and following memory intact, and return the original pointer.
pub(super) fn wcsrev(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let original = ctx.arg_u32(0)?;
    if original == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut units = Vec::new();
    let mut address = original;
    loop {
        let unit = ctx.cpu.read_u16_le(address)?;
        if unit == 0 {
            break;
        }
        units.push(unit);
        address = address.wrapping_add(2);
    }
    units.reverse();
    if !units.is_empty() {
        let bytes: Vec<u8> = units.into_iter().flat_map(u16::to_le_bytes).collect();
        ctx.cpu.write_mem(original, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(original))
}

pub(super) fn strcpy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let mut s = read_crt_cstr(ctx, src)?;
    s.push(0);
    ctx.cpu.write_mem(dst, &s)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

/// CRT `_strlwr`: modify the narrow string in place and return its original
/// pointer. Use C-locale ASCII folding, consistent with our _stricmp;
/// high bytes and bytes after the NUL terminator remain untouched.
/// Colors normalizes resource lookup names with this function.
pub(super) fn strlwr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let original = ctx.arg_u32(0)?;
    if original == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut address = original;
    loop {
        let byte = ctx.cpu.read_u8(address)?;
        if byte == 0 {
            break;
        }
        let lower = byte.to_ascii_lowercase();
        if lower != byte {
            ctx.cpu.write_mem(address, &[lower])?;
        }
        address = address.wrapping_add(1);
    }
    Ok(DispatchOutcome::ReturnedR0(original))
}

// The default CRT C locale folds ASCII letters and preserves all other
// wint_t values, including WEOF. Never return a stub zero for valid text.
pub(super) fn towupper(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value = ctx.arg_u32(0)?;
    let folded = if (0x61..=0x7a).contains(&value) {
        value - 0x20
    } else {
        value
    };
    Ok(DispatchOutcome::ReturnedR0(folded))
}

pub(super) fn towlower(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value = ctx.arg_u32(0)?;
    let folded = if (0x41..=0x5a).contains(&value) {
        value + 0x20
    } else {
        value
    };
    Ok(DispatchOutcome::ReturnedR0(folded))
}

pub(super) fn strncpy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let s = read_cstr(ctx, src, n)?;
    let mut buf = s;
    buf.resize(n as usize, 0);
    ctx.cpu.write_mem(dst, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn strcat(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let dst_len = read_crt_cstr(ctx, dst)?.len() as u32;
    let mut s = read_crt_cstr(ctx, src)?;
    s.push(0);
    ctx.cpu.write_mem(dst + dst_len, &s)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn strncat(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let dst_len = read_crt_cstr(ctx, dst)?.len() as u32;
    let mut s = read_cstr(ctx, src, n)?;
    s.push(0);
    ctx.cpu.write_mem(dst + dst_len, &s)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn strcmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pa = ctx.arg_u32(0)?;
    let pb = ctx.arg_u32(1)?;
    let a = read_crt_cstr(ctx, pa)?;
    let b = read_crt_cstr(ctx, pb)?;
    Ok(DispatchOutcome::ReturnedR0(cmp_to_int(a.cmp(&b)) as u32))
}

/// `int _stricmp(const char *a, const char *b)` — ASCII-case-folded
/// compare, the CRT spelling of `strcasecmp`.
pub(super) fn stricmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pa = ctx.arg_u32(0)?;
    let pb = ctx.arg_u32(1)?;
    let a = read_crt_cstr(ctx, pa)?.to_ascii_lowercase();
    let b = read_crt_cstr(ctx, pb)?.to_ascii_lowercase();
    Ok(DispatchOutcome::ReturnedR0(cmp_to_int(a.cmp(&b)) as u32))
}

/// `int _strnicmp(const char *a, const char *b, size_t n)`.
pub(super) fn strnicmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pa = ctx.arg_u32(0)?;
    let pb = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let a = read_cstr(ctx, pa, n)?.to_ascii_lowercase();
    let b = read_cstr(ctx, pb, n)?.to_ascii_lowercase();
    Ok(DispatchOutcome::ReturnedR0(cmp_to_int(a.cmp(&b)) as u32))
}

/// Legacy Windows CE decimal conversion, shared by atof and strtod.
/// The legacy CRT also accepts D/d as an exponent marker.
pub(super) fn decimal_prefix(text: &str) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let mut end = 0;
    while bytes
        .get(end)
        .is_some_and(|byte| matches!(byte, b' ' | b'\t'..=b'\r'))
    {
        end += 1;
    }
    let start = end;
    if matches!(bytes.get(end), Some(b'+') | Some(b'-')) {
        end += 1;
    }
    let mut digits = 0;
    while bytes.get(end).is_some_and(|byte| byte.is_ascii_digit()) {
        end += 1;
        digits += 1;
    }
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        while bytes.get(end).is_some_and(|byte| byte.is_ascii_digit()) {
            end += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if matches!(
        bytes.get(end),
        Some(b'e') | Some(b'E') | Some(b'd') | Some(b'D')
    ) {
        let exponent = end;
        end += 1;
        if matches!(bytes.get(end), Some(b'+') | Some(b'-')) {
            end += 1;
        }
        let exponent_digits = end;
        while bytes.get(end).is_some_and(|byte| byte.is_ascii_digit()) {
            end += 1;
        }
        if end == exponent_digits {
            end = exponent;
        }
    }
    Some((&text[start..end], end))
}

fn parse_decimal_prefix(text: &str) -> (f64, usize) {
    let Some((number, end)) = decimal_prefix(text) else {
        return (0.0, 0);
    };
    let value = number
        .replace(['d', 'D'], "e")
        .parse::<f64>()
        .unwrap_or(0.0);
    (value, end)
}

fn parse_atof_prefix(text: &str) -> f64 {
    parse_decimal_prefix(text).0
}

pub(super) fn atof_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let text = read_cstr_string(ctx, p, 0x1000)?;
    Ok(ret_f64(parse_atof_prefix(&text)))
}

/// `double strtod(const char *source, char **endptr)`.
/// Geometry Dash X50v calls this API; the zero stub also left its endptr unwritten.
/// C-locale syntax and range returns follow the Windows CE 5.0 CRT contract:
/// https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms860461(v=msdn.10)
pub(super) fn strtod_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let source = ctx.arg_u32(0)?;
    let endptr = ctx.arg_u32(1)?;
    let text = read_cstr_string(ctx, source, 0x1000)?;
    let (value, consumed) = parse_decimal_prefix(&text);
    // WinCE documents a zero return on underflow, rather than a subnormal value.
    let value = if value.is_subnormal() {
        0.0f64.copysign(value)
    } else {
        value
    };
    if endptr != 0 {
        let end = source.wrapping_add(consumed as u32);
        ctx.cpu.write_mem(endptr, &end.to_le_bytes())?;
    }
    Ok(ret_f64(value))
}

/// `int atoi(const char *s)` / `long atol(const char *s)`. C semantics:
/// skip leading whitespace, optional sign, then as many digits as
/// parse; anything else yields `0` rather than an error.
pub(super) fn atoi_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let text = read_cstr_string(ctx, p, 0x1000)?;
    let mut it = text.trim_start().chars().peekable();
    let mut digits = String::new();
    if matches!(it.peek(), Some('+') | Some('-')) {
        digits.push(it.next().unwrap());
    }
    while let Some(c) = it.peek() {
        if c.is_ascii_digit() {
            digits.push(it.next().unwrap());
        } else {
            break;
        }
    }
    let value = digits.parse::<i64>().unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(value as i32 as u32))
}

/// Colors parses millisecond timestamps through WinCE ordinal 1418, `_atoi64`.
/// ARM returns the low/high halves in R0/R1; a 32-bit result corrupts dates.
pub(super) fn atoi64_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let text = read_cstr_string(ctx, p, 0x1000)?;
    let mut bytes = text
        .bytes()
        .skip_while(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 11 | 12))
        .peekable();
    let negative = bytes.peek() == Some(&b'-');
    if matches!(bytes.peek(), Some(b'+') | Some(b'-')) {
        bytes.next();
    }
    let limit = if negative {
        1u64 << 63
    } else {
        i64::MAX as u64
    };
    let mut value = 0u64;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            break;
        }
        value = value
            .saturating_mul(10)
            .saturating_add((byte - b'0') as u64)
            .min(limit);
    }
    // WinCE leaves overflow undefined; clamp deterministically without wrapping.
    let bits = if negative {
        0u64.wrapping_sub(value)
    } else {
        value
    };
    Ok(DispatchOutcome::ReturnedR0R1(
        bits as u32,
        (bits >> 32) as u32,
    ))
}

/// MSVC `_isctype(int c, int mask)`: returns the subset of `mask` the
/// character satisfies. `isalpha`, `isdigit`, `isspace` and friends are
/// macros that call straight into this, so returning 0 unconditionally
/// broke every parser the guest CRT has.
pub(super) fn itow_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    crate::crt_integer::format::<true, true>(ctx)
}

pub(super) fn itoa_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    crate::crt_integer::format::<false, true>(ctx)
}

pub(super) fn isctype(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const UPPER: u32 = 0x0001;
    const LOWER: u32 = 0x0002;
    const DIGIT: u32 = 0x0004;
    const SPACE: u32 = 0x0008;
    const PUNCT: u32 = 0x0010;
    const CONTROL: u32 = 0x0020;
    const BLANK: u32 = 0x0040;
    const HEX: u32 = 0x0080;
    const ALPHA: u32 = 0x0100;

    let c = ctx.arg_u32(0)?;
    let mask = ctx.arg_u32(1)?;
    let ch = (c & 0xff) as u8;
    let mut bits = 0u32;
    if ch.is_ascii_uppercase() {
        bits |= UPPER | ALPHA;
    }
    if ch.is_ascii_lowercase() {
        bits |= LOWER | ALPHA;
    }
    if ch.is_ascii_digit() {
        bits |= DIGIT;
    }
    if matches!(ch, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        bits |= SPACE;
    }
    if ch.is_ascii_punctuation() {
        bits |= PUNCT;
    }
    if ch < 0x20 || ch == 0x7f {
        bits |= CONTROL;
    }
    if ch == b' ' || ch == b'\t' {
        bits |= BLANK;
    }
    if ch.is_ascii_hexdigit() {
        bits |= HEX;
    }
    Ok(DispatchOutcome::ReturnedR0(bits & mask))
}

pub(super) fn iswctype(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // WinCE/MS CRT wctype masks use the same bit layout as isctype.
    // Keep this deliberately locale-neutral for now, but handle Latin-1
    // letters as well as ASCII: Chicane calls this heavily while parsing
    // its text/configuration data.
    const UPPER: u32 = 0x0001;
    const LOWER: u32 = 0x0002;
    const DIGIT: u32 = 0x0004;
    const SPACE: u32 = 0x0008;
    const PUNCT: u32 = 0x0010;
    const CONTROL: u32 = 0x0020;
    const BLANK: u32 = 0x0040;
    const HEX: u32 = 0x0080;
    const ALPHA: u32 = 0x0100;

    let c = ctx.arg_u32(0)?;
    let mask = ctx.arg_u32(1)?;
    let ch = char::from_u32(c).unwrap_or('\0');
    let mut bits = 0u32;
    if ch.is_uppercase() {
        bits |= UPPER | ALPHA;
    }
    if ch.is_lowercase() {
        bits |= LOWER | ALPHA;
    }
    if ch.is_numeric() {
        bits |= DIGIT;
    }
    if ch.is_whitespace() {
        bits |= SPACE;
    }
    if ch == ' ' || ch == '\t' {
        bits |= BLANK;
    }
    if ch.is_control() {
        bits |= CONTROL;
    }
    if ch.is_ascii_hexdigit() {
        bits |= HEX;
    }
    if ch.is_ascii_punctuation() {
        bits |= PUNCT;
    }
    Ok(DispatchOutcome::ReturnedR0(bits & mask))
}

pub(super) fn strncmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pa = ctx.arg_u32(0)?;
    let pb = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let a = read_cstr(ctx, pa, n)?;
    let b = read_cstr(ctx, pb, n)?;
    Ok(DispatchOutcome::ReturnedR0(cmp_to_int(a.cmp(&b)) as u32))
}

pub(super) fn strchr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let s = ctx.arg_u32(0)?;
    let c = ctx.arg_u32(1)? as u8;
    let bytes = read_crt_cstr(ctx, s)?;
    if c == 0 {
        return Ok(DispatchOutcome::ReturnedR0(s + bytes.len() as u32));
    }
    for (i, b) in bytes.iter().enumerate() {
        if *b == c {
            return Ok(DispatchOutcome::ReturnedR0(s + i as u32));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn strrchr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let s = ctx.arg_u32(0)?;
    let c = ctx.arg_u32(1)? as u8;
    let bytes = read_crt_cstr(ctx, s)?;
    if c == 0 {
        return Ok(DispatchOutcome::ReturnedR0(s + bytes.len() as u32));
    }
    let mut found = None;
    for (i, b) in bytes.iter().enumerate() {
        if *b == c {
            found = Some(i);
        }
    }
    Ok(DispatchOutcome::ReturnedR0(
        found.map(|i| s + i as u32).unwrap_or(0),
    ))
}

pub(super) fn strstr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let n = ctx.arg_u32(1)?;
    let hay = read_crt_cstr(ctx, h)?;
    let needle = read_crt_cstr(ctx, n)?;
    // An empty needle matches at the start, and a miss is NULL — not
    // the haystack. `windows(0)` also panics, so it must not be reached.
    if needle.is_empty() {
        return Ok(DispatchOutcome::ReturnedR0(h));
    }
    let found = hay
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|pos| h + pos as u32);
    Ok(DispatchOutcome::ReturnedR0(found.unwrap_or(0)))
}

/// `char *strtok(char *s, const char *delim)`
///
/// Destructive and stateful: the token is terminated in place and the
/// scan position is remembered so the next call can be made with a NULL
/// string. Sticky Balls tokenises its language table this way right
/// after the language-select screen and uses the result without a NULL
/// check, so with no handler here it read address 0 and the CPU faulted
/// one frame later.
pub(super) fn strtok(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (sp, delimp) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    // A NULL string means "carry on from last time"; a finished scan
    // has nothing to carry on from.
    let base = if sp != 0 { sp } else { ctx.kernel.strtok_pos };
    if base == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let delims = read_crt_cstr(ctx, delimp)?;
    let rest = read_crt_cstr(ctx, base)?;
    // Leading delimiters are skipped, and a run of nothing but
    // delimiters ends the scan.
    let Some(start) = rest.iter().position(|b| !delims.contains(b)) else {
        ctx.kernel.strtok_pos = 0;
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let token = base + start as u32;
    match rest[start..].iter().position(|b| delims.contains(b)) {
        Some(len) => {
            // The delimiter becomes this token's terminator, which is
            // why the caller's buffer has to be writable.
            let end = token + len as u32;
            ctx.cpu.write_mem(end, &[0])?;
            ctx.kernel.strtok_pos = end + 1;
        }
        // The last token runs to the string's own terminator, so there
        // is nothing left to hand out.
        None => ctx.kernel.strtok_pos = 0,
    }
    Ok(DispatchOutcome::ReturnedR0(token))
}

/// `size_t strspn(const char *s, const char *accept)` — length of the
/// leading run of `s` made up only of bytes from `accept`.
pub(super) fn strspn(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (sp, setp) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let s = read_crt_cstr(ctx, sp)?;
    let set = read_crt_cstr(ctx, setp)?;
    let n = s.iter().take_while(|b| set.contains(b)).count();
    Ok(DispatchOutcome::ReturnedR0(n as u32))
}

/// `size_t strcspn(const char *s, const char *reject)` — length of the
/// leading run of `s` containing no byte from `reject`.
pub(super) fn strcspn(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (sp, setp) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let s = read_crt_cstr(ctx, sp)?;
    let set = read_crt_cstr(ctx, setp)?;
    let n = s.iter().take_while(|b| !set.contains(b)).count();
    Ok(DispatchOutcome::ReturnedR0(n as u32))
}

/// `char *strpbrk(const char *s, const char *accept)` — first byte of
/// `s` that appears in `accept`, or NULL.
pub(super) fn strpbrk(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (base, setp) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let s = read_crt_cstr(ctx, base)?;
    let set = read_crt_cstr(ctx, setp)?;
    let found = s.iter().position(|b| set.contains(b));
    Ok(DispatchOutcome::ReturnedR0(
        found.map_or(0, |i| base + i as u32),
    ))
}

pub(super) fn strdup(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let src = ctx.arg_u32(0)?;
    let bytes = read_crt_cstr(ctx, src)?;
    let size = bytes.len().saturating_add(1) as u32;
    let Some(dst) = ctx.kernel.heap.alloc(size) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    ctx.cpu.write_mem(dst, &bytes)?;
    ctx.cpu.write_mem(dst + bytes.len() as u32, &[0])?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn wcsdup(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let src = ctx.arg_u32(0)?;
    let chars = read_wstr(ctx, src, 0x10000)?;
    let size = (chars.len() + 1).saturating_mul(2) as u32;
    let Some(dst) = ctx.kernel.heap.alloc(size) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let mut bytes = wide_to_bytes(&chars);
    bytes.extend_from_slice(&0u16.to_le_bytes());
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn wcscpy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let mut s = read_wstr(ctx, src, 0x10000)?;
    s.push(0);
    let bytes = wide_to_bytes(&s);
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn wcsncpy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let s = read_wstr(ctx, src, n)?;
    let mut buf = s;
    buf.resize(n as usize, 0);
    let bytes = wide_to_bytes(&buf);
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn wcscat(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let dst_len = read_wstr(ctx, dst, 0x10000)?.len() as u32;
    let mut s = read_wstr(ctx, src, 0x10000)?;
    s.push(0);
    let bytes = wide_to_bytes(&s);
    ctx.cpu.write_mem(dst + dst_len * 2, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn wcsncat(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let dst_len = read_wstr(ctx, dst, 0x10000)?.len() as u32;
    let mut s = read_wstr(ctx, src, n)?;
    s.push(0);
    let bytes = wide_to_bytes(&s);
    ctx.cpu.write_mem(dst + dst_len * 2, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn wcscmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pa = ctx.arg_u32(0)?;
    let pb = ctx.arg_u32(1)?;
    let a = read_wstr(ctx, pa, 0x10000)?;
    let b = read_wstr(ctx, pb, 0x10000)?;
    Ok(DispatchOutcome::ReturnedR0(cmp_to_int(a.cmp(&b)) as u32))
}

pub(super) fn wcsncmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pa = ctx.arg_u32(0)?;
    let pb = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let a = read_wstr(ctx, pa, n)?;
    let b = read_wstr(ctx, pb, n)?;
    Ok(DispatchOutcome::ReturnedR0(cmp_to_int(a.cmp(&b)) as u32))
}

pub(super) fn wcsnicmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(2)?;
    compare_wide_case_insensitive(ctx, n)
}

pub(super) fn wcsicmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    compare_wide_case_insensitive(ctx, 0x10000)
}

fn compare_wide_case_insensitive(
    ctx: &mut CallCtx<'_>,
    limit: u32,
) -> Result<DispatchOutcome, KernelError> {
    let pa = ctx.arg_u32(0)?;
    let pb = ctx.arg_u32(1)?;
    let a = read_wstr(ctx, pa, limit)?;
    let b = read_wstr(ctx, pb, limit)?;
    let ordering = a
        .into_iter()
        .map(to_lower_w)
        .cmp(b.into_iter().map(to_lower_w));
    Ok(DispatchOutcome::ReturnedR0(cmp_to_int(ordering) as u32))
}

pub(super) fn wcschr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let s = ctx.arg_u32(0)?;
    let c = ctx.arg_u32(1)? as u16;
    let chars = read_wstr(ctx, s, 0x10000)?;
    // The terminating NUL is part of the string for character searches.
    if c == 0 {
        return Ok(DispatchOutcome::ReturnedR0(s + chars.len() as u32 * 2));
    }
    for (i, w) in chars.iter().enumerate() {
        if *w == c {
            return Ok(DispatchOutcome::ReturnedR0(s + i as u32 * 2));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn wcsrchr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let s = ctx.arg_u32(0)?;
    let c = ctx.arg_u32(1)? as u16;
    let chars = read_wstr(ctx, s, 0x10000)?;
    if c == 0 {
        return Ok(DispatchOutcome::ReturnedR0(s + chars.len() as u32 * 2));
    }
    let mut found = None;
    for (i, w) in chars.iter().enumerate() {
        if *w == c {
            found = Some(i);
        }
    }
    Ok(DispatchOutcome::ReturnedR0(
        found.map(|i| s + i as u32 * 2).unwrap_or(0),
    ))
}

pub(super) fn wtol(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let s = read_wstr(ctx, ptr, 0x1000)?;
    let text = String::from_utf16_lossy(&s);
    let value = parse_wtol_prefix(&text);
    Ok(DispatchOutcome::ReturnedR0(value as u32))
}

pub(super) fn parse_wtol_prefix(text: &str) -> i32 {
    let text = text.trim_start();
    // CE's _wtol skips an initial zero before checking for x/X. Both
    // branches accumulate in a 32-bit register and stop at the first
    // invalid digit. This preserves high bits in hexadecimal DWORDs.
    let text = text.strip_prefix('0').unwrap_or(text);
    if let Some(hex) = text.strip_prefix(['x', 'X']) {
        return hex
            .chars()
            .map_while(|digit| digit.to_digit(16))
            .fold(0u32, |value, digit| (value << 4) | digit) as i32;
    }

    let decimal = text.strip_prefix(['+', '-']).unwrap_or(text);
    let value = decimal
        .chars()
        .map_while(|digit| digit.to_digit(10))
        .fold(0i32, |value, digit| {
            value.wrapping_mul(10).wrapping_add(digit as i32)
        });
    if text.starts_with('-') {
        value.wrapping_neg()
    } else {
        value
    }
}

/// Parse the numeric prefix used by Pocket PC resource-property values.
pub(super) fn wcstod(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let end_ptr = ctx.arg_u32(1)?;
    let text = String::from_utf16_lossy(&read_wstr(ctx, ptr, 0x1000)?);
    let (value, consumed_units) = parse_wcstod_prefix(&text);
    if end_ptr != 0 {
        let end = ptr.saturating_add(consumed_units.saturating_mul(2) as u32);
        ctx.cpu.write_mem(end_ptr, &end.to_le_bytes())?;
    }
    Ok(ret_f64(value))
}

fn parse_wcstod_prefix(text: &str) -> (f64, usize) {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() && chars[index].is_whitespace() {
        index += 1;
    }
    let start = index;
    if index < chars.len() && matches!(chars[index], '+' | '-') {
        index += 1;
    }
    let mut digits = 0;
    while index < chars.len() && chars[index].is_ascii_digit() {
        index += 1;
        digits += 1;
    }
    if index < chars.len() && chars[index] == '.' {
        index += 1;
        while index < chars.len() && chars[index].is_ascii_digit() {
            index += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return (0.0, 0);
    }
    if index < chars.len() && matches!(chars[index], 'e' | 'E') {
        let exponent = index;
        index += 1;
        if index < chars.len() && matches!(chars[index], '+' | '-') {
            index += 1;
        }
        let exponent_digits = index;
        while index < chars.len() && chars[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_digits {
            index = exponent;
        }
    }
    let token: String = chars[start..index].iter().collect();
    let value = token.parse::<f64>().unwrap_or(0.0);
    let consumed_units = chars[..index].iter().map(|ch| ch.len_utf16()).sum();
    (value, consumed_units)
}

fn wide_span(ctx: &mut CallCtx<'_>, include: bool) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let set = ctx.arg_u32(1)?;
    let text = read_wstr(ctx, p, 0x10000)?;
    let members: std::collections::HashSet<u16> =
        read_wstr(ctx, set, 0x10000)?.into_iter().collect();
    Ok(DispatchOutcome::ReturnedR0(
        text.iter()
            .take_while(|c| members.contains(c) == include)
            .count() as u32,
    ))
}

pub(super) fn wcsspn(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    wide_span(ctx, true)
}

pub(super) fn wcscspn(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    wide_span(ctx, false)
}

pub(super) fn wcspbrk(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let s = ctx.arg_u32(0)?;
    let accept = ctx.arg_u32(1)?;
    let chars = read_wstr(ctx, s, 0x10000)?;
    let accepted = read_wstr(ctx, accept, 0x10000)?;
    for (i, ch) in chars.iter().enumerate() {
        if accepted.contains(ch) {
            return Ok(DispatchOutcome::ReturnedR0(s + i as u32 * 2));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

thread_local! {
    /// Saved scan position for [`wcstok`], mirroring the CRT's per-thread
    /// `wcstok` state. Zero means "no tokenising in progress".
    static WCSTOK_NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

pub(crate) fn suspend_tokenizer() -> u32 {
    WCSTOK_NEXT.with(|next| next.replace(0))
}

pub(crate) fn resume_tokenizer(next: u32) {
    WCSTOK_NEXT.with(|slot| slot.set(next));
}

/// `wchar_t *wcstok(wchar_t *str, const wchar_t *delim)`
///
/// Splits `str` in place: leading delimiters are skipped, the delimiter that
/// ends the token is overwritten with `L'\0'`, and the position after it is
/// remembered so later calls can pass `NULL` to continue. Astraware's Pocket PC
/// titles tokenise their resource-database lists with it, so a stub that always
/// answered `NULL` derailed their loader.
pub(super) fn wcstok(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let str_ptr = ctx.arg_u32(0)?;
    let delim_ptr = ctx.arg_u32(1)?;
    let delims = read_wstr(ctx, delim_ptr, 256)?;
    let mut cur = if str_ptr != 0 {
        str_ptr
    } else {
        WCSTOK_NEXT.with(|c| c.get())
    };
    if cur == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut wide = [0u8; 2];
    // Skip the run of delimiters in front of the next token.
    loop {
        if ctx.cpu.read_mem_into(cur, &mut wide).is_err() {
            WCSTOK_NEXT.with(|c| c.set(0));
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let ch = u16::from_le_bytes(wide);
        if ch == 0 {
            WCSTOK_NEXT.with(|c| c.set(0));
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if !delims.contains(&ch) {
            break;
        }
        cur += 2;
    }
    let start = cur;
    // Terminate the token at the next delimiter and remember where to resume.
    loop {
        if ctx.cpu.read_mem_into(cur, &mut wide).is_err() {
            WCSTOK_NEXT.with(|c| c.set(0));
            break;
        }
        let ch = u16::from_le_bytes(wide);
        if ch == 0 {
            WCSTOK_NEXT.with(|c| c.set(0));
            break;
        }
        if delims.contains(&ch) {
            ctx.cpu.write_mem(cur, &[0, 0])?;
            WCSTOK_NEXT.with(|c| c.set(cur + 2));
            break;
        }
        cur += 2;
    }
    Ok(DispatchOutcome::ReturnedR0(start))
}

pub(super) fn wcsstr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let n = ctx.arg_u32(1)?;
    let hay = read_wstr(ctx, h, 0x10000)?;
    let needle = read_wstr(ctx, n, 0x10000)?;
    if needle.is_empty() {
        return Ok(DispatchOutcome::ReturnedR0(h));
    }
    if let Some(pos) = hay.windows(needle.len()).position(|w| w == needle) {
        Ok(DispatchOutcome::ReturnedR0(h + pos as u32 * 2))
    } else {
        Ok(DispatchOutcome::ReturnedR0(0))
    }
}

/// `size_t wcstombs(char *dst, const wchar_t *src, size_t n)` —
/// truncate-on-overflow narrow conversion. Lossy: any code unit
/// outside `0x00..=0xff` becomes `'?'`.
pub(super) fn wcstombs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let s = read_wstr(ctx, src, 0x10000)?;
    let mut out: Vec<u8> = s
        .iter()
        .map(|&c| if c < 0x100 { c as u8 } else { b'?' })
        .collect();
    let written = if dst != 0 && n > 0 {
        let take = (n as usize).min(out.len());
        ctx.cpu.write_mem(dst, &out[..take])?;
        if take < n as usize {
            ctx.cpu.write_mem(dst + take as u32, &[0u8])?;
        }
        take as u32
    } else {
        out.len() as u32
    };
    let _ = &mut out;
    Ok(DispatchOutcome::ReturnedR0(written))
}

/// `size_t mbstowcs(wchar_t *dst, const char *src, size_t n)`.
pub(super) fn mbstowcs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let s = read_crt_cstr(ctx, src)?;
    let wide: Vec<u16> = s.iter().map(|&b| b as u16).collect();
    let written = if dst != 0 && n > 0 {
        let take = (n as usize).min(wide.len());
        let bytes = wide_to_bytes(&wide[..take]);
        ctx.cpu.write_mem(dst, &bytes)?;
        if take < n as usize {
            ctx.cpu.write_mem(dst + (take as u32) * 2, &[0u8, 0u8])?;
        }
        take as u32
    } else {
        wide.len() as u32
    };
    Ok(DispatchOutcome::ReturnedR0(written))
}

pub(super) fn cmp_to_int(o: std::cmp::Ordering) -> i32 {
    match o {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// `int tolower(int c)` — preserve EOF and convert only ASCII letters.
/// The Windows CE CRT uses the signed-char convention, so bytes above
/// 0x7f are returned unchanged rather than indexing a host locale table.
pub(super) fn tolower(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let c = ctx.arg_u32(0)?;
    let value = if c == u32::MAX {
        c
    } else if (b'A' as u32..=b'Z' as u32).contains(&c) {
        c + (b'a' - b'A') as u32
    } else {
        c
    };
    Ok(DispatchOutcome::ReturnedR0(value))
}

/// `int toupper(int c)` — preserve EOF and convert only ASCII letters.
pub(super) fn toupper(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let c = ctx.arg_u32(0)?;
    let value = if c == u32::MAX {
        c
    } else if (b'a' as u32..=b'z' as u32).contains(&c) {
        c - (b'a' - b'A') as u32
    } else {
        c
    };
    Ok(DispatchOutcome::ReturnedR0(value))
}

pub(super) fn strupr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = read_crt_cstr(ctx, p)?;
    let upper: Vec<u8> = bytes.into_iter().map(|c| c.to_ascii_uppercase()).collect();
    ctx.cpu.write_mem(p, &upper)?;
    Ok(DispatchOutcome::ReturnedR0(p))
}

fn to_lower_w(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) {
        c + 0x20
    } else {
        c
    }
}

/// WinCE case conversion maps one UTF-16 unit to one unit. Full Unicode
/// expansions (for example uppercasing sharp-s to two S characters) cannot
/// overwrite the caller's fixed buffer. CE's BMP API preserves surrogates.
pub(crate) fn case_wide_unit(unit: u16, upper: bool) -> u16 {
    let Some(c) = char::from_u32(unit as u32) else {
        return unit;
    };
    let mapped = if upper {
        let mut chars = c.to_uppercase();
        let first = chars.next().unwrap_or(c);
        if chars.next().is_some() {
            return unit;
        }
        first
    } else {
        c.to_lowercase().next().unwrap_or(c)
    };
    u16::try_from(mapped as u32).unwrap_or(unit)
}

pub(crate) fn wide_case_string(
    ctx: &mut CallCtx<'_>,
    p: u32,
    upper: bool,
) -> Result<(), KernelError> {
    if p == 0 {
        return Ok(());
    }
    let chars = read_wstr(ctx, p, 0x100000)?;
    let bytes: Vec<_> = chars
        .into_iter()
        .flat_map(|c| case_wide_unit(c, upper).to_le_bytes())
        .collect();
    ctx.cpu.write_mem(p, &bytes)?;
    Ok(())
}

fn char_case_w(ctx: &mut CallCtx<'_>, upper: bool) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p <= 0xffff {
        return Ok(DispatchOutcome::ReturnedR0(
            case_wide_unit(p as u16, upper) as u32
        ));
    }
    wide_case_string(ctx, p, upper)?;
    Ok(DispatchOutcome::ReturnedR0(p))
}

pub(super) fn char_upper_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    char_case_w(ctx, true)
}

pub(super) fn char_lower_buff_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let count = ctx.arg_u32(1)?;
    let Some(size) = count.checked_mul(2).filter(|&size| size != 0) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !vfs_probe_output(ctx, ptr, size) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut bytes = ctx.cpu.read_mem(ptr, size)?;
    for unit in bytes.chunks_exact_mut(2) {
        let original = u16::from_le_bytes([unit[0], unit[1]]);
        unit.copy_from_slice(&case_wide_unit(original, false).to_le_bytes());
    }
    ctx.cpu.write_mem(ptr, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(count))
}

pub(super) fn char_lower_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    char_case_w(ctx, false)
}

pub(super) fn char_upper_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = read_crt_cstr(ctx, p)?;
    let upper: Vec<u8> = String::from_utf8_lossy(&bytes).to_uppercase().into_bytes();
    ctx.cpu.write_mem(p, &upper)?;
    Ok(DispatchOutcome::ReturnedR0(p))
}

pub(super) fn char_lower_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = read_crt_cstr(ctx, p)?;
    let lower: Vec<u8> = String::from_utf8_lossy(&bytes).to_lowercase().into_bytes();
    ctx.cpu.write_mem(p, &lower)?;
    Ok(DispatchOutcome::ReturnedR0(p))
}

/// Parse the leading integer of an ASCII string, C `atoi` semantics
/// (skip whitespace, optional sign, stop at the first non-digit).
fn parse_leading_i64(text: &str, radix: u32) -> i64 {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    let mut negative = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        negative = bytes[i] == b'-';
        i += 1;
    }
    let mut radix = radix;
    if (radix == 0 || radix == 16)
        && bytes.len() > i + 1
        && bytes[i] == b'0'
        && (bytes[i + 1] | 0x20) == b'x'
    {
        radix = 16;
        i += 2;
    } else if radix == 0 {
        radix = if bytes.len() > i && bytes[i] == b'0' {
            8
        } else {
            10
        };
    }
    let mut value: i64 = 0;
    while i < bytes.len() {
        let Some(digit) = (bytes[i] as char).to_digit(radix) else {
            break;
        };
        value = value
            .saturating_mul(radix as i64)
            .saturating_add(digit as i64);
        i += 1;
    }
    if negative {
        -value
    } else {
        value
    }
}

/// Reverse bytes in place, leaving the NUL and the caller's pointer unchanged.
pub(super) fn strrev_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let mut bytes = Vec::new();
    let mut address = ptr;
    loop {
        let byte = ctx.cpu.read_mem(address, 1)?[0];
        if byte == 0 {
            break;
        }
        bytes.push(byte);
        address = address.wrapping_add(1);
    }
    bytes.reverse();
    if !bytes.is_empty() {
        ctx.cpu.write_mem(ptr, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(ptr))
}

/// CE wcstol and wcstoul both return 32-bit values on every host.
pub(super) fn wide_long_handler<const UNSIGNED: bool>(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let end = ctx.arg_u32(1)?;
    let base = ctx.arg_u32(2)?;
    let text = read_wstr(ctx, ptr, 0x100000)?;
    let (value, consumed) = parse_wide_long(&text, base, UNSIGNED);
    if end != 0 {
        if !crate::guest_memory::access(ctx, end, 4, Prot::WRITE)? {
            return Err(pocket_cpu::CpuError::BadMemory { va: end, size: 4 }.into());
        }
        ctx.cpu
            .write_mem(end, &ptr.wrapping_add(consumed as u32 * 2).to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(value))
}

pub(super) fn parse_wide_long(text: &[u16], mut base: u32, unsigned: bool) -> (u32, usize) {
    if base != 0 && !(2..=36).contains(&base) {
        return (0, 0);
    }
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    let digit = |c: u16| match c {
        48..=57 => Some(u32::from(c - 48)),
        65..=90 => Some(u32::from(c - 65 + 10)),
        97..=122 => Some(u32::from(c - 97 + 10)),
        _ => None,
    };
    let mut i = 0;
    while matches!(at(i), 9..=13 | 32) {
        i += 1;
    }
    let negative = at(i) == 45;
    if matches!(at(i), 43 | 45) {
        i += 1;
    }
    if (base == 0 || base == 16)
        && at(i) == 48
        && matches!(at(i + 1), 88 | 120)
        && digit(at(i + 2)).is_some_and(|d| d < 16)
    {
        base = 16;
        i += 2;
    } else if base == 0 {
        base = if at(i) == 48 { 8 } else { 10 };
    }
    let start = i;
    let limit = if unsigned {
        u32::MAX
    } else if negative {
        i32::MIN.unsigned_abs()
    } else {
        i32::MAX as u32
    };
    let mut magnitude = 0u64;
    while let Some(d) = digit(at(i)).filter(|d| *d < base) {
        magnitude = magnitude
            .saturating_mul(u64::from(base))
            .saturating_add(u64::from(d))
            .min(u64::from(limit));
        i += 1;
    }
    if i == start {
        return (0, 0);
    }
    // CE 6 applies the sign after clamping the magnitude, even for wcstoul.
    let magnitude = magnitude as u32;
    (
        if negative {
            magnitude.wrapping_neg()
        } else {
            magnitude
        },
        i,
    )
}

/// `long strtol(const char *s, char **end, int base)`.
pub(super) fn strtol_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let end_out = ctx.arg_u32(1)?;
    let base = ctx.arg_u32(2)?;
    let text = read_cstr_string(ctx, ptr, 0x1000)?;
    let value = parse_leading_i64(&text, base);
    if end_out != 0 {
        // We don't track how many characters were consumed precisely;
        // point past the whole token, which is what callers use to
        // detect "nothing parsed" vs "parsed something".
        let consumed = text.trim_start().len() as u32;
        ctx.cpu.write_mem(
            end_out,
            &(ptr + (text.len() as u32 - consumed) + consumed).to_le_bytes(),
        )?;
    }
    Ok(DispatchOutcome::ReturnedR0(value as i32 as u32))
}

// ---------- lstr* (16-bit Unicode and ANSI) ----------
pub(super) fn lstrlen_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let s = read_wstr(ctx, p, 0x10000)?;
    Ok(DispatchOutcome::ReturnedR0(s.len() as u32))
}

pub(super) fn lstrlen_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let s = read_cstr(ctx, p, 0x10000)?;
    Ok(DispatchOutcome::ReturnedR0(s.len() as u32))
}

pub(super) fn lstrcpy_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    if dst == 0 || src == 0 {
        return Ok(DispatchOutcome::ReturnedR0(dst));
    }
    let mut off = 0u32;
    loop {
        let b = ctx.cpu.read_mem(src + off, 2)?;
        ctx.cpu.write_mem(dst + off, &b)?;
        if b[0] == 0 && b[1] == 0 {
            break;
        }
        off += 2;
        if off > 0x40000 {
            break;
        }
    }
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn lstrcpy_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    if dst == 0 || src == 0 {
        return Ok(DispatchOutcome::ReturnedR0(dst));
    }
    let bytes = read_cstr(ctx, src, 0x10000)?;
    let mut buf = bytes;
    buf.push(0);
    ctx.cpu.write_mem(dst, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn lstrcat_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    if dst == 0 || src == 0 {
        return Ok(DispatchOutcome::ReturnedR0(dst));
    }
    // Find end of dst.
    let mut end = dst;
    loop {
        let b = ctx.cpu.read_mem(end, 2)?;
        if b[0] == 0 && b[1] == 0 {
            break;
        }
        end += 2;
        if end - dst > 0x40000 {
            break;
        }
    }
    // Copy src (incl. terminator) onto end.
    let mut off = 0u32;
    loop {
        let b = ctx.cpu.read_mem(src + off, 2)?;
        ctx.cpu.write_mem(end + off, &b)?;
        if b[0] == 0 && b[1] == 0 {
            break;
        }
        off += 2;
        if off > 0x40000 {
            break;
        }
    }
    Ok(DispatchOutcome::ReturnedR0(dst))
}

pub(super) fn lstrcat_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    if dst == 0 || src == 0 {
        return Ok(DispatchOutcome::ReturnedR0(dst));
    }
    let cur = read_cstr(ctx, dst, 0x10000)?;
    let add = read_cstr(ctx, src, 0x10000)?;
    let mut buf = cur;
    buf.extend_from_slice(&add);
    buf.push(0);
    ctx.cpu.write_mem(dst, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(dst))
}

fn cmp_to_winapi(o: std::cmp::Ordering) -> u32 {
    match o {
        std::cmp::Ordering::Less => (-1i32) as u32,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub(super) fn lstrcmp_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = ctx.arg_u32(0)?;
    let b = ctx.arg_u32(1)?;
    let sa = if a == 0 {
        Vec::new()
    } else {
        read_wstr(ctx, a, 0x10000)?
    };
    let sb = if b == 0 {
        Vec::new()
    } else {
        read_wstr(ctx, b, 0x10000)?
    };
    Ok(DispatchOutcome::ReturnedR0(cmp_to_winapi(sa.cmp(&sb))))
}

pub(super) fn lstrcmp_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = ctx.arg_u32(0)?;
    let b = ctx.arg_u32(1)?;
    let sa = if a == 0 {
        Vec::new()
    } else {
        read_cstr(ctx, a, 0x10000)?
    };
    let sb = if b == 0 {
        Vec::new()
    } else {
        read_cstr(ctx, b, 0x10000)?
    };
    Ok(DispatchOutcome::ReturnedR0(cmp_to_winapi(sa.cmp(&sb))))
}

pub(super) fn lstrcmpi_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = ctx.arg_u32(0)?;
    let b = ctx.arg_u32(1)?;
    let to_lower = |v: Vec<u16>| -> Vec<u16> {
        v.into_iter()
            .map(|c| {
                if (b'A' as u16..=b'Z' as u16).contains(&c) {
                    c + 32
                } else {
                    c
                }
            })
            .collect()
    };
    let sa = if a == 0 {
        Vec::new()
    } else {
        to_lower(read_wstr(ctx, a, 0x10000)?)
    };
    let sb = if b == 0 {
        Vec::new()
    } else {
        to_lower(read_wstr(ctx, b, 0x10000)?)
    };
    Ok(DispatchOutcome::ReturnedR0(cmp_to_winapi(sa.cmp(&sb))))
}

pub(super) fn lstrcmpi_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = ctx.arg_u32(0)?;
    let b = ctx.arg_u32(1)?;
    let sa = if a == 0 {
        Vec::new()
    } else {
        read_cstr(ctx, a, 0x10000)?
            .into_iter()
            .map(|c| c.to_ascii_lowercase())
            .collect::<Vec<u8>>()
    };
    let sb = if b == 0 {
        Vec::new()
    } else {
        read_cstr(ctx, b, 0x10000)?
            .into_iter()
            .map(|c| c.to_ascii_lowercase())
            .collect::<Vec<u8>>()
    };
    Ok(DispatchOutcome::ReturnedR0(cmp_to_winapi(sa.cmp(&sb))))
}
