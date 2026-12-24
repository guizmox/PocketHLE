//! Guest CRT formatted I/O and variadic calling conventions.

use super::*;

/// Read a 32-bit printf/scanf argument by its absolute ABI slot, including
/// the fixed parameters. MIPS reserves four stack home slots before the fifth
/// argument; ARM puts the fifth argument directly at SP.
pub(super) fn read_vararg_u32(ctx: &mut CallCtx<'_>, idx: u32) -> Result<u32, KernelError> {
    if idx < 4 {
        ctx.arg_u32(idx as u8)
    } else {
        let sp = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::Sp)?;
        let off = ctx.cpu.stack_arg_offset() + (idx - 4) * 4;
        let bytes = ctx.cpu.read_mem(sp + off, 4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

/// Render a printf-style format string by walking it character-by-
/// character and pulling arguments from the variadic tail. Supports
/// the conversions Pocket PC games actually use: `%d` `%i` `%u`
/// `%x` `%X` `%c` `%s` `%S` `%ls` `%p`, plus an `l` length modifier
/// and a basic width/zero-padding spec.
/// Consume the length modifiers in front of a `printf` conversion,
/// returning `(long, short)`.
///
/// `h` is not decoration to skip: in a wide format string `%hs` takes a
/// *narrow* `char*`. Treating the `h` as an unknown conversion both left
/// `%hs` sitting in the output and consumed no argument, which then
/// shifted every later conversion in the same format along by one. Ball
/// Busters builds the path of its SD-card marker file with
/// `swprintf(L"\\SD Card\\%hs\\%hs", …)`, could not open the unformatted
/// result, and concluded the card had been ejected. `w` is the Windows
/// spelling of `l` for strings.
///
/// `hh` and `ll` collapse onto `h` and `l`: they differ only in integer
/// width, and every integer in both renderers is read as 32 bits.
fn scan_length_mods(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> (bool, bool) {
    let mut long = false;
    let mut short = false;
    loop {
        match chars.peek().copied() {
            Some('l') | Some('L') | Some('w') => {
                long = true;
                chars.next();
            }
            Some('h') => {
                short = true;
                chars.next();
            }
            _ => break,
        }
    }
    (long, short)
}

/// CE's Microsoft variadic integers are word aligned, including R3/[SP].
fn scan_printf_length(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> (bool, bool, bool) {
    for (prefix, wide) in [("I64", true), ("I32", false), ("ll", true)] {
        if chars.clone().take(prefix.len()).eq(prefix.chars()) {
            for _ in 0..prefix.len() {
                chars.next();
            }
            return (true, false, wide);
        }
    }
    let (long, short) = scan_length_mods(chars);
    (long, short, false)
}

/// Whether a `%s` / `%c` conversion pulls a wide argument: a wide format
/// takes wide strings and a narrow one narrow strings, with `h` and
/// `l`/`w` each overriding that default.
fn pulls_wide_arg(fmt_is_wide: bool, long: bool, short: bool) -> bool {
    if fmt_is_wide {
        !short
    } else {
        long
    }
}

/// Integer precision is a minimum digit count, independent of field width.
/// An explicit precision disables the `0` width flag, and %.0d suppresses zero.
fn apply_printf_precision(piece: &mut String, conv: char, precision: Option<usize>) {
    let Some(precision) = precision else {
        return;
    };
    if matches!(conv, 'd' | 'i' | 'u' | 'x' | 'X') {
        let negative = piece.starts_with('-');
        let digits = if negative {
            &piece[1..]
        } else {
            piece.as_str()
        };
        if precision == 0 && digits == "0" {
            piece.clear();
            return;
        }
        if digits.len() < precision {
            let padding = "0".repeat(precision - digits.len());
            *piece = format!("{}{}{}", if negative { "-" } else { "" }, padding, digits);
        }
    } else if matches!(conv, 's' | 'S') {
        *piece = piece.chars().take(precision).collect();
    }
}

pub(super) fn gcvt(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let bits = u64::from(ctx.arg_u32(0)?) | (u64::from(ctx.arg_u32(1)?) << 32);
    let digits = ctx.arg_u32(2)? as i32;
    let buffer = ctx.arg_u32(3)?;
    if digits <= 0 || buffer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // A binary64 decimal expansion, including subnormals, needs at most
    // 767 significant digits. Extra trailing zeroes are always discarded.
    let mut text = format_significant_float(f64::from_bits(bits), digits.min(767) as usize, -1);
    if let Some((mantissa, exponent)) = text.split_once('e') {
        if let Ok(exponent) = exponent.parse::<i32>() {
            text = format!("{mantissa}e{exponent:+04}");
        }
    }
    text.push('\0');
    if !crate::guest_memory::access(ctx, buffer, text.len() as u32, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.write_mem(buffer, text.as_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(buffer))
}

pub(crate) fn format_general_float(value: f64, precision: usize) -> String {
    format_significant_float(value, precision, -4)
}

fn format_significant_float(value: f64, precision: usize, min_exponent: i32) -> String {
    let precision = precision.max(1);
    let exponent = if value == 0.0 {
        0
    } else {
        value.abs().log10().floor() as i32
    };
    let mut text = if exponent < min_exponent || exponent >= precision as i32 {
        format!("{:.*e}", precision - 1, value)
    } else {
        format!(
            "{:.*}",
            (precision as i32 - exponent - 1).max(0) as usize,
            value
        )
    };
    let exp = text.find('e').unwrap_or(text.len());
    if text[..exp].contains('.') {
        let trimmed = text[..exp]
            .trim_end_matches('0')
            .trim_end_matches('.')
            .len();
        text.replace_range(trimmed..exp, "");
    }
    text
}

pub(crate) fn render_printf(
    ctx: &mut CallCtx<'_>,
    fmt: &str,
    fmt_is_wide: bool,
    arg_start: u32,
) -> Result<String, KernelError> {
    render_printf_arguments(ctx, fmt, fmt_is_wide, arg_start, read_vararg_u32)
}

/// The same formatter for HLE callers with typed argument values. No guest
/// register or scratch-stack mutation is needed to format profile entry names.
pub(crate) fn render_printf_values(
    ctx: &mut CallCtx<'_>,
    fmt: &str,
    fmt_is_wide: bool,
    values: &[u32],
) -> Result<String, KernelError> {
    render_printf_arguments(ctx, fmt, fmt_is_wide, 0, |_, index| {
        values
            .get(index as usize)
            .copied()
            .ok_or_else(|| KernelError::Dispatch("Insufficient typed printf arguments".into()))
    })
}

fn render_printf_arguments(
    ctx: &mut CallCtx<'_>,
    fmt: &str,
    fmt_is_wide: bool,
    arg_start: u32,
    mut argument: impl FnMut(&mut CallCtx<'_>, u32) -> Result<u32, KernelError>,
) -> Result<String, KernelError> {
    let mut out = String::new();
    let mut chars = fmt.chars().peekable();
    let mut next_arg = arg_start;
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        // Flags and width.
        let mut zero_pad = false;
        let mut left_align = false;
        let mut width: usize = 0;
        loop {
            match chars.peek().copied() {
                Some('-') => {
                    left_align = true;
                    chars.next();
                }
                Some('0') if width == 0 => {
                    zero_pad = true;
                    chars.next();
                }
                Some(d) if d.is_ascii_digit() => {
                    width = width
                        .saturating_mul(10)
                        .saturating_add(d as usize - '0' as usize)
                        .min(0x10000);
                    chars.next();
                }
                _ => break,
            }
        }
        if chars.peek() == Some(&'*') {
            chars.next();
            let dynamic = argument(ctx, next_arg)? as i32;
            next_arg += 1;
            left_align |= dynamic < 0;
            width = dynamic.unsigned_abs().min(0x10000) as usize;
        }
        let mut precision = None;
        if chars.peek() == Some(&'.') {
            chars.next();
            let mut digits = 0usize;
            while let Some(d) = chars.peek().copied().filter(|c| c.is_ascii_digit()) {
                digits = digits
                    .saturating_mul(10)
                    .saturating_add(d as usize - '0' as usize);
                chars.next();
            }
            if chars.peek() == Some(&'*') {
                chars.next();
                let dynamic = argument(ctx, next_arg)? as i32;
                next_arg += 1;
                precision = (dynamic >= 0).then_some(dynamic.max(0).min(0x10000) as usize);
            } else {
                precision = Some(digits.min(0x10000));
            }
        }
        let (long, short, integer64) = scan_printf_length(&mut chars);
        let conv = match chars.next() {
            Some(c) => c,
            None => break,
        };
        let mut piece = String::new();
        match conv {
            '%' => piece.push('%'),
            'd' | 'i' | 'u' | 'x' | 'X' if integer64 => {
                let low = argument(ctx, next_arg)?;
                let high = argument(ctx, next_arg + 1)?;
                next_arg += 2;
                let value = u64::from(low) | (u64::from(high) << 32);
                piece = match conv {
                    'd' | 'i' => (value as i64).to_string(),
                    'x' => format!("{value:x}"),
                    'X' => format!("{value:X}"),
                    _ => value.to_string(),
                };
            }

            'd' | 'i' => {
                let v = argument(ctx, next_arg)? as i32;
                next_arg += 1;
                // `%hd` is a short widened to int by the call; narrow it
                // back so a negative short prints as one.
                piece = if short {
                    (v as i16).to_string()
                } else {
                    v.to_string()
                };
            }
            'u' => {
                let v = argument(ctx, next_arg)?;
                next_arg += 1;
                piece = if short {
                    (v as u16).to_string()
                } else {
                    v.to_string()
                };
            }
            'x' => {
                let v = argument(ctx, next_arg)?;
                next_arg += 1;
                piece = format!("{v:x}");
            }
            'X' => {
                let v = argument(ctx, next_arg)?;
                next_arg += 1;
                piece = format!("{v:X}");
            }
            'p' => {
                let v = argument(ctx, next_arg)?;
                next_arg += 1;
                piece = format!("{v:08X}");
            }
            'c' => {
                let v = argument(ctx, next_arg)?;
                next_arg += 1;
                // `%c` follows the format's own width unless a modifier
                // overrides it, matching `%s` below.
                let mask = if pulls_wide_arg(fmt_is_wide, long, short) {
                    0xffff
                } else {
                    0xff
                };
                if mask == 0xff {
                    piece = crate::crt_ansi::decode(&[v as u8]);
                } else if let Some(ch) = char::from_u32(v & mask) {
                    piece.push(ch);
                }
            }
            's' => {
                let p = argument(ctx, next_arg)?;
                next_arg += 1;
                // A wide format takes wide strings, a narrow one narrow
                // strings; `h` and `l`/`w` each override that default.
                let pulls_wide = pulls_wide_arg(fmt_is_wide, long, short);
                if p == 0 {
                    piece.push_str("(null)");
                } else if pulls_wide {
                    let w = read_wstr(ctx, p, 0x10000)?;
                    piece = String::from_utf16_lossy(&w);
                } else {
                    let b = read_crt_cstr(ctx, p)?;
                    piece = crate::crt_ansi::decode(&b);
                }
            }
            'S' => {
                let p = argument(ctx, next_arg)?;
                next_arg += 1;
                let pulls_wide = !fmt_is_wide;
                if p == 0 {
                    piece.push_str("(null)");
                } else if pulls_wide {
                    let w = read_wstr(ctx, p, 0x10000)?;
                    piece = String::from_utf16_lossy(&w);
                } else {
                    let b = read_crt_cstr(ctx, p)?;
                    piece = crate::crt_ansi::decode(&b);
                }
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                // EVC4 WinCE varargs are word aligned: a double can straddle
                // R3 and [SP]. Adding AAPCS 8-byte padding corrupts GPS saves.
                let low = argument(ctx, next_arg)?;
                next_arg += 1;
                let high = argument(ctx, next_arg)?;
                next_arg += 1;
                let value = f64::from_bits(u64::from(low) | (u64::from(high) << 32));
                let digits = precision.unwrap_or(6).min(1024);
                piece = match conv {
                    'e' | 'E' => format!("{value:.digits$e}"),
                    'g' | 'G' => format_general_float(value, digits),
                    _ => format!("{value:.digits$}"),
                };
                if conv.is_ascii_uppercase() {
                    piece.make_ascii_uppercase();
                }
            }
            other => {
                piece.push('%');
                piece.push(other);
            }
        }
        apply_printf_precision(&mut piece, conv, precision);
        let pad = width.saturating_sub(piece.chars().count()).min(0x10000);
        let numeric = matches!(
            conv,
            'd' | 'i' | 'u' | 'x' | 'X' | 'f' | 'F' | 'e' | 'E' | 'g' | 'G'
        );
        if zero_pad
            && numeric
            && !left_align
            && (precision.is_none() || matches!(conv, 'f' | 'F' | 'e' | 'E' | 'g' | 'G'))
        {
            let sign = piece.starts_with('-');
            if sign {
                out.push('-');
            }
            out.extend(std::iter::repeat_n('0', pad));
            out.push_str(if sign { &piece[1..] } else { &piece });
        } else {
            if !left_align {
                out.extend(std::iter::repeat_n(' ', pad));
            }
            out.push_str(&piece);
            if left_align {
                out.extend(std::iter::repeat_n(' ', pad));
            }
        }
    }
    Ok(out)
}

/// `int printf(const char *fmt, ...)`.
pub(super) fn printf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let fmt_p = ctx.arg_u32(0)?;
    let fmt = crate::crt_ansi::decode(&read_crt_cstr(ctx, fmt_p)?);
    let s = render_printf(ctx, &fmt, false, 1)?;
    log::debug!("guest printf: {s}");
    if !console::write_text(ctx, STD_FILE_BASE + 1, &s, false) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    Ok(DispatchOutcome::ReturnedR0(
        crate::crt_ansi::encode(&s).len() as u32,
    ))
}

/// Pseudo-`FILE *` handles handed out by `_getstdfilex(0|1|2)`.
///
/// Games built with Microsoft's CE CRT reach `stdout` / `stderr`
/// through `_getstdfilex`, then log with `fprintf`. Returning NULL
/// (the old stub) silently discarded every diagnostic the game
/// produced — including the messages that explain why it stopped
/// making progress — so hand out recognisable fake streams instead
/// and mirror anything written to them into the emulator log.
pub(super) const STD_FILE_BASE: u32 = 0x5D10_0000;

pub(super) fn std_file_label(h: u32) -> Option<&'static str> {
    match h {
        v if v == STD_FILE_BASE => Some("stdin"),
        v if v == STD_FILE_BASE + 1 => Some("stdout"),
        v if v == STD_FILE_BASE + 2 => Some("stderr"),
        _ => None,
    }
}

pub(super) fn crt_fprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let fmt_p = ctx.arg_u32(1)?;
    let fmt = crate::crt_ansi::decode(&read_crt_cstr(ctx, fmt_p)?);
    let s = render_printf(ctx, &fmt, false, 2)?;
    emit_stream_text(ctx, stream, &s)?;
    Ok(DispatchOutcome::ReturnedR0(
        crate::crt_ansi::encode(&s).len() as u32,
    ))
}

/// `int fwprintf(FILE *stream, const wchar_t *fmt, ...)`.
pub(super) fn crt_fwprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let fmt_ptr = ctx.arg_u32(1)?;
    if fmt_ptr == 0 {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let fmt = String::from_utf16_lossy(&read_wstr(ctx, fmt_ptr, 0x4000)?);
    let text = render_printf(ctx, &fmt, true, 2)?;
    if !console::write_text(ctx, stream, &text, true) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    Ok(DispatchOutcome::ReturnedR0(
        text.encode_utf16().count() as u32
    ))
}

/// Pocket CMD uses the va_list form for command errors and directory listings.
pub(super) fn crt_vfwprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let fmt_ptr = ctx.arg_u32(1)?;
    let arguments = ctx.arg_u32(2)?;
    if fmt_ptr == 0 {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let fmt = String::from_utf16_lossy(&read_wstr(ctx, fmt_ptr, 0x4000)?);
    let text = render_printf_va(ctx, &fmt, true, arguments)?;
    if !console::write_text(ctx, stream, &text, true) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    Ok(DispatchOutcome::ReturnedR0(
        text.encode_utf16().count() as u32
    ))
}

pub(super) fn crt_wprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let format = String::from_utf16_lossy(&read_wstr(ctx, pointer, 0x4000)?);
    let text = render_printf(ctx, &format, true, 1)?;
    if !console::write_text(ctx, STD_FILE_BASE + 1, &text, true) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    Ok(DispatchOutcome::ReturnedR0(
        text.encode_utf16().count() as u32
    ))
}

pub(super) fn get_stdio_path_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let length = ctx.arg_u32(2)?;
    if id > 2
        || length == 0
        || ctx
            .cpu
            .check_guest_access(length, 4, Prot::READ | Prot::WRITE)
            .is_err()
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // SetStdioPathW is process-local; child launch snapshots these guest paths.
    let path = wide_to_bytes(
        &ctx.kernel.console.paths[id as usize]
            .encode_utf16()
            .chain(Some(0))
            .collect::<Vec<_>>(),
    );
    let capacity = ctx.cpu.read_u32_le(length)?;
    let required = path.len() as u32 / 2;
    if output == 0 || capacity < required {
        ctx.cpu.write_mem(length, &required.to_le_bytes())?;
        set_thread_error(ctx, 122);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if ctx
        .cpu
        .check_guest_access(output, path.len() as u32, Prot::WRITE)
        .is_err()
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.write_mem(output, &path)?;
    ctx.cpu.write_mem(length, &required.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `int vfprintf(FILE *stream, const char *fmt, va_list ap)`.
pub(super) fn crt_vfprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let fmt_p = ctx.arg_u32(1)?;
    let va_p = ctx.arg_u32(2)?;
    let fmt = crate::crt_ansi::decode(&read_crt_cstr(ctx, fmt_p)?);
    let s = render_printf_va(ctx, &fmt, false, va_p)?;
    emit_stream_text(ctx, stream, &s)?;
    Ok(DispatchOutcome::ReturnedR0(
        crate::crt_ansi::encode(&s).len() as u32,
    ))
}

/// Route text produced by `fprintf` / `vfprintf` either into the
/// emulator log (std streams) or into the backing VFS file.
pub(super) fn emit_stream_text(
    ctx: &mut CallCtx<'_>,
    stream: u32,
    text: &str,
) -> Result<(), KernelError> {
    if std_file_label(stream).is_some() || console::stream_is_open(ctx.kernel, stream) {
        console::write_text(ctx, stream, text, false);
        if std_file_label(stream) == Some("stderr") && !text.trim().is_empty() {
            let text = text.trim_end_matches(['\r', '\n']);
            log::info!(target: "pockethle_guest_stderr", "{text}");
        }
    } else if ctx.kernel.vfs.is_open(stream) {
        write_stdio_raw(ctx, stream, &crate::crt_ansi::encode(text));
    } else {
        log::debug!("guest fprintf to unknown stream 0x{stream:08x}: {text}");
    }
    Ok(())
}

/// `int sprintf(char *dst, const char *fmt, ...)`.
pub(super) fn sprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let fmt_p = ctx.arg_u32(1)?;
    let fmt = crate::crt_ansi::decode(&read_crt_cstr(ctx, fmt_p)?);
    let s = render_printf(ctx, &fmt, false, 2)?;
    let mut bytes = crate::crt_ansi::encode(&s);
    bytes.push(0);
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(bytes.len() as u32 - 1))
}

/// `int vsprintf(char *dst, const char *fmt, va_list args)`.
/// `va_list` on ARM AAPCS is just a pointer to where varargs are
/// stacked; we treat it as a u32-array. This is good enough for the
/// printf-style callers Pocket PC games use (`int`, `char*`, `void*`,
/// floating point goes through soft-float helpers anyway).
pub(super) fn vsprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let fmt_p = ctx.arg_u32(1)?;
    let va_p = ctx.arg_u32(2)?;
    let fmt = crate::crt_ansi::decode(&read_crt_cstr(ctx, fmt_p)?);
    let s = render_printf_va(ctx, &fmt, false, va_p)?;
    let mut bytes = crate::crt_ansi::encode(&s);
    bytes.push(0);
    if dst != 0 {
        ctx.cpu.write_mem(dst, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(bytes.len() as u32 - 1))
}

/// `int _vsnprintf(char *dst, size_t cap, const char *fmt, va_list args)`.
pub(super) fn vsnprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    format_bounded(ctx, OutputBuffer::Narrow, FormatArgs::List)
}

/// `int _snprintf(char *dst, size_t cap, const char *fmt, ...)`.
pub(super) fn snprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    format_bounded(ctx, OutputBuffer::Narrow, FormatArgs::Inline)
}

#[derive(Clone, Copy)]
enum OutputBuffer {
    Narrow,
    Wide,
    SafeBytes,
    SafeUnits,
}
#[derive(Clone, Copy)]
enum FormatArgs {
    Inline,
    List,
}

fn format_bounded(
    ctx: &mut CallCtx<'_>,
    mode: OutputBuffer,
    args: FormatArgs,
) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let cap = ctx.arg_u32(1)?;
    let fmt_p = ctx.arg_u32(2)?;
    // A va_list pointer is read before touching the format string.
    let va = match args {
        FormatArgs::Inline => None,
        FormatArgs::List => Some(ctx.arg_u32(3)?),
    };
    let wide = !matches!(mode, OutputBuffer::Narrow);
    let fmt = if wide {
        String::from_utf16_lossy(&read_wstr(ctx, fmt_p, 0x4000)?)
    } else {
        crate::crt_ansi::decode(&read_crt_cstr(ctx, fmt_p)?)
    };
    let s = match va {
        Some(p) => render_printf_va(ctx, &fmt, wide, p)?,
        None => render_printf(ctx, &fmt, wide, 3)?,
    };
    match mode {
        OutputBuffer::Narrow => {
            let mut bytes = crate::crt_ansi::encode(&s);
            bytes.push(0);
            if dst != 0 && cap > 0 {
                let n = (bytes.len() as u32).min(cap) as usize;
                ctx.cpu.write_mem(dst, &bytes[..n])?;
            }
            Ok(DispatchOutcome::ReturnedR0(bytes.len() as u32 - 1))
        }
        OutputBuffer::Wide => {
            let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0u16)).collect();
            let bytes = wide_to_bytes(&wide);
            if dst != 0 && cap > 0 {
                let n_chars = (wide.len() as u32).min(cap) as usize;
                ctx.cpu.write_mem(dst, &bytes[..n_chars * 2])?;
            }
            Ok(DispatchOutcome::ReturnedR0(wide.len() as u32 - 1))
        }
        OutputBuffer::SafeBytes | OutputBuffer::SafeUnits => {
            let units = if matches!(mode, OutputBuffer::SafeBytes) {
                cap / 2
            } else {
                cap
            };
            let hr = write_wide_bounded(ctx, dst, units, &s)?;
            if matches!((mode, args), (OutputBuffer::SafeBytes, FormatArgs::Inline)) {
                log::trace!("StringCbPrintfW({fmt:?}) -> {s:?}");
            }
            Ok(DispatchOutcome::ReturnedR0(hr))
        }
    }
}

/// The shared engine behind `sscanf`. `input` is the subject string,
/// `fmt` the format, and `next_arg` yields successive pointer
/// arguments (register args then stack args, exactly like the
/// printf side).
///
/// Returns the number of *assigned* conversions, or `-1` for an early
/// input failure — the same `EOF`-vs-zero distinction real `sscanf`
/// makes, which callers use to tell "nothing matched" from "the string
/// ran out first".
fn scanf_text_limit(src: &[u8], start: usize, width: usize, wide: bool) -> usize {
    if !wide || width == usize::MAX {
        return start.saturating_add(width).min(src.len());
    }
    let mut used = 0;
    let mut end = start;
    for ch in String::from_utf8_lossy(&src[start..]).chars() {
        if used + ch.len_utf16() > width {
            break;
        }
        used += ch.len_utf16();
        end += ch.len_utf8();
    }
    end.min(src.len())
}

pub(super) fn scanf_text_output(
    src: &[u8],
    wide: bool,
    terminate: bool,
    wide_input: bool,
) -> Vec<u8> {
    let mut bytes = if wide {
        (if wide_input {
            String::from_utf8_lossy(src).into_owned()
        } else {
            crate::crt_ansi::decode(src)
        })
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect()
    } else if wide_input {
        crate::crt_ansi::encode(&String::from_utf8_lossy(src))
    } else {
        src.to_vec()
    };
    if terminate {
        bytes.extend(if wide { vec![0, 0] } else { vec![0] });
    }
    bytes
}

struct ScanResult {
    assigned: i32,
    consumed: usize,
    // A successful conversion can still probe past the end of the stream.
    // Reaching a field width, unlike searching for a delimiter, needs no probe.
    eof: bool,
}

fn run_scan_bytes(
    ctx: &mut CallCtx<'_>,
    src: &[u8],
    fmt: &str,
    wide_input: bool,
    mut next_arg: impl FnMut(&mut CallCtx<'_>) -> Result<u32, KernelError>,
) -> Result<ScanResult, KernelError> {
    let f = fmt.as_bytes();
    let mut si = 0usize;
    let mut eof = false;
    let result = (|| -> Result<i32, KernelError> {
        let mut fi = 0usize;
        let mut assigned = 0i32;

        while fi < f.len() {
            let fc = f[fi];

            // Whitespace in the format matches any run of input whitespace,
            // including none at all.
            if fc.is_ascii_whitespace() {
                fi += 1;
                while si < src.len() && src[si].is_ascii_whitespace() {
                    si += 1;
                }
                eof |= si == src.len();
                continue;
            }

            if fc != b'%' {
                // Literal: must match exactly.
                if si >= src.len() {
                    eof = true;
                    return Ok(if assigned == 0 { -1 } else { assigned });
                }
                if src[si] != fc {
                    return Ok(assigned);
                }
                si += 1;
                fi += 1;
                continue;
            }

            fi += 1;
            if fi >= f.len() {
                break;
            }
            if f[fi] == b'%' {
                while si < src.len() && src[si].is_ascii_whitespace() {
                    si += 1;
                }
                eof |= si == src.len();
                if si >= src.len() || src[si] != b'%' {
                    return Ok(if assigned == 0 && si >= src.len() {
                        -1
                    } else {
                        assigned
                    });
                }
                si += 1;
                fi += 1;
                continue;
            }

            // `*` suppresses the assignment: the conversion still happens
            // and still has to succeed, it just consumes no argument.
            let suppress = f[fi] == b'*';
            if suppress {
                fi += 1;
            }

            // Field width.
            let mut width = 0usize;
            while fi < f.len() && f[fi].is_ascii_digit() {
                width = width * 10 + (f[fi] - b'0') as usize;
                fi += 1;
            }
            let width = if width == 0 { usize::MAX } else { width };

            // Length modifiers. `ll` (and the MSVC `I64`) widen to 64 bits;
            // `h` narrows to 16. `l` on a float means `double`.
            let mut short_form = false;
            let mut long_count = 0u32;
            loop {
                match f.get(fi) {
                    Some(b'h') => {
                        short_form = true;
                        fi += 1;
                    }
                    Some(b'l') | Some(b'L') => {
                        long_count += 1;
                        fi += 1;
                    }
                    Some(b'I') if f[fi..].starts_with(b"I64") => {
                        long_count = 2;
                        fi += 3;
                    }
                    _ => break,
                }
            }
            let long_long = long_count >= 2;

            let Some(&conv) = f.get(fi) else { break };
            fi += 1;
            let wide_dest = if short_form {
                false
            } else if long_count != 0 {
                true
            } else if matches!(conv, b'S' | b'C') {
                !wide_input
            } else {
                wide_input
            };
            let conv = match conv {
                b'S' => b's',
                b'C' => b'c',
                other => other,
            };

            // Every conversion except `%c`, `%[` and `%n` skips leading
            // whitespace first.
            if !matches!(conv, b'c' | b'[' | b'n') {
                while si < src.len() && src[si].is_ascii_whitespace() {
                    si += 1;
                }
                eof |= si == src.len();
            }

            match conv {
                b'n' => {
                    // Not a conversion: reports how far we have read. Never
                    // counts toward the return value.
                    if !suppress {
                        let addr = next_arg(ctx)?;
                        let consumed = if wide_input {
                            String::from_utf8_lossy(&src[..si]).encode_utf16().count()
                        } else {
                            si
                        };
                        scanf_store_int(ctx, addr, consumed as i64, short_form, long_long)?;
                    }
                }
                b'd' | b'i' | b'u' | b'x' | b'X' | b'o' | b'p' => {
                    let start = si;
                    let mut neg = false;
                    if si < src.len() && (src[si] == b'+' || src[si] == b'-') {
                        neg = src[si] == b'-';
                        si += 1;
                    }
                    // `%i` sniffs the base from the prefix; `%x` accepts an
                    // optional `0x`; the rest are fixed.
                    let mut radix: u32 = match conv {
                        b'x' | b'X' | b'p' => 16,
                        b'o' => 8,
                        b'i' => 0,
                        _ => 10,
                    };
                    if (radix == 16 || radix == 0)
                        && src.len() > si + 1
                        && src[si] == b'0'
                        && (src[si + 1] | 0x20) == b'x'
                    {
                        si += 2;
                        radix = 16;
                    } else if radix == 0 {
                        radix = if src.get(si) == Some(&b'0') { 8 } else { 10 };
                    }
                    let digits_from = si;
                    let limit = start.saturating_add(width);
                    let mut acc: i64 = 0;
                    let mut any = false;
                    while si < src.len() && si < limit {
                        let Some(d) = (src[si] as char).to_digit(radix) else {
                            break;
                        };
                        acc = acc.wrapping_mul(radix as i64).wrapping_add(d as i64);
                        any = true;
                        si += 1;
                    }
                    eof |= si == src.len() && si < limit;
                    if !any {
                        // A lone `0x` with no hex digits still yields the 0.
                        if radix == 16 && digits_from > start && digits_from - start >= 2 {
                            si = digits_from - 1;
                            acc = 0;
                        } else {
                            return Ok(if assigned == 0 { -1 } else { assigned });
                        }
                    }
                    if neg {
                        acc = acc.wrapping_neg();
                    }
                    if !suppress {
                        let addr = next_arg(ctx)?;
                        scanf_store_int(ctx, addr, acc, short_form, long_long)?;
                        assigned += 1;
                    }
                }
                b'f' | b'e' | b'E' | b'g' | b'G' | b'a' => {
                    let start = si;
                    let limit = start.saturating_add(width);
                    let mut end = si;
                    if end < src.len() && (src[end] == b'+' || src[end] == b'-') {
                        end += 1;
                    }
                    while end < src.len() && end < limit && src[end].is_ascii_digit() {
                        end += 1;
                    }
                    if end < src.len() && end < limit && src[end] == b'.' {
                        end += 1;
                        while end < src.len() && end < limit && src[end].is_ascii_digit() {
                            end += 1;
                        }
                    }
                    // Only accept an exponent if it actually has digits, so
                    // "1e" parses as 1.0 and leaves the 'e' unread.
                    if end < src.len() && end < limit && (src[end] | 0x20) == b'e' {
                        let mut probe = end + 1;
                        if probe < src.len() && (src[probe] == b'+' || src[probe] == b'-') {
                            probe += 1;
                        }
                        if probe < src.len() && src[probe].is_ascii_digit() {
                            while probe < src.len() && probe < limit && src[probe].is_ascii_digit()
                            {
                                probe += 1;
                            }
                            end = probe;
                        }
                    }
                    eof |= end == src.len() && end < limit;
                    let text = std::str::from_utf8(&src[start..end]).unwrap_or("");
                    let Ok(value) = text.parse::<f64>() else {
                        return Ok(if assigned == 0 { -1 } else { assigned });
                    };
                    si = end;
                    if !suppress {
                        let addr = next_arg(ctx)?;
                        if addr != 0 {
                            // Bare `%f` writes a 4-byte float; `%lf` a
                            // double. Getting this backwards silently
                            // corrupts the caller's next field.
                            if long_count >= 1 {
                                ctx.cpu.write_mem(addr, &value.to_bits().to_le_bytes())?;
                            } else {
                                ctx.cpu
                                    .write_mem(addr, &(value as f32).to_bits().to_le_bytes())?;
                            }
                        }
                        assigned += 1;
                    }
                }
                b'c' => {
                    let n = if width == usize::MAX { 1 } else { width };
                    let end = scanf_text_limit(src, si, n, wide_input);
                    let count = if wide_input {
                        String::from_utf8_lossy(&src[si..end])
                            .encode_utf16()
                            .count()
                    } else {
                        end - si
                    };
                    if count < n {
                        eof |= end == src.len();
                        return Ok(if assigned == 0 { -1 } else { assigned });
                    }
                    let bytes = scanf_text_output(&src[si..end], wide_dest, false, wide_input);
                    si = end;
                    if !suppress {
                        let addr = next_arg(ctx)?;
                        if addr != 0 {
                            // `%c` does *not* append a terminator.
                            ctx.cpu.write_mem(addr, &bytes)?;
                        }
                        assigned += 1;
                    }
                }
                b's' => {
                    let start = si;
                    let limit = scanf_text_limit(src, start, width, wide_input);
                    while si < src.len() && si < limit && !src[si].is_ascii_whitespace() {
                        si += 1;
                    }
                    if si == src.len() {
                        let units = if wide_input && width != usize::MAX {
                            String::from_utf8_lossy(&src[start..si])
                                .encode_utf16()
                                .count()
                        } else {
                            si - start
                        };
                        eof |= units < width;
                    }
                    if si == start {
                        return Ok(if assigned == 0 { -1 } else { assigned });
                    }
                    let bytes = scanf_text_output(&src[start..si], wide_dest, true, wide_input);
                    if !suppress {
                        let addr = next_arg(ctx)?;
                        if addr != 0 {
                            ctx.cpu.write_mem(addr, &bytes)?;
                        }
                        assigned += 1;
                    }
                }
                b'[' => {
                    let (negated, members, next_fi) = scanf_scanset(f, fi);
                    fi = next_fi;
                    let start = si;
                    let limit = start.saturating_add(width);
                    while si < src.len() && si < limit {
                        let hit = members.contains(&src[si]);
                        if hit == negated {
                            break;
                        }
                        si += 1;
                    }
                    eof |= si == src.len() && si < limit;
                    if si == start {
                        return Ok(if assigned == 0 { -1 } else { assigned });
                    }
                    let bytes = scanf_text_output(&src[start..si], wide_dest, true, wide_input);
                    if !suppress {
                        let addr = next_arg(ctx)?;
                        if addr != 0 {
                            ctx.cpu.write_mem(addr, &bytes)?;
                        }
                        assigned += 1;
                    }
                }
                other => {
                    log::warn!("sscanf: unsupported conversion %{}", other as char);
                    return Ok(assigned);
                }
            }
        }

        Ok(assigned)
    })();
    result.map(|assigned| ScanResult {
        assigned,
        consumed: si,
        eof,
    })
}

fn run_sscanf(
    ctx: &mut CallCtx<'_>,
    input: &str,
    fmt: &str,
    next_arg: impl FnMut(&mut CallCtx<'_>) -> Result<u32, KernelError>,
) -> Result<i32, KernelError> {
    run_scan_bytes(ctx, input.as_bytes(), fmt, false, next_arg).map(|scan| scan.assigned)
}

/// Share scanf conversions with sscanf, but retain the exact consumed stream
/// position. Read-ahead must never discard the first unmatched byte or later
/// records. Translate CRLF only for a text-mode FILE and map logical offsets
/// back to physical bytes before seeking to the final position.
pub(super) fn fscanf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    scan_stream(ctx, false)
}

pub(super) fn fwscanf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    scan_stream(ctx, true)
}

fn scan_stream(ctx: &mut CallCtx<'_>, wide: bool) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::vfs::SeekKind;
    let handle = ctx.arg_u32(0)?;
    let format = ctx.arg_u32(1)?;
    if format == 0 || !ctx.kernel.vfs.is_open(handle) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let fmt = if wide {
        String::from_utf16_lossy(&read_wstr(ctx, format, 0x4000)?)
    } else {
        String::from_utf8_lossy(&read_crt_cstr(ctx, format)?).into_owned()
    };
    let Some(start) = ctx.kernel.vfs.seek(handle, 0, SeekKind::Current) else {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    };
    let text_mode = ctx.kernel.vfs.is_text_mode(handle);
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match read_stdio_raw(ctx, handle, &mut chunk) {
            Some(0) => break,
            Some(n) => raw.extend_from_slice(&chunk[..n]),
            None => {
                ctx.kernel.vfs.seek(handle, start as i64, SeekKind::Begin);
                return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
            }
        }
    }
    let mut input = Vec::new();
    let pushed = ctx.kernel.crt_pushback.remove(&handle);
    let mut offsets = vec![0usize];
    let mut append = |byte: u8, position: usize| {
        if wide && !byte.is_ascii() {
            let text = crate::crt_ansi::decode(&[byte]);
            input.extend_from_slice(text.as_bytes());
            offsets.resize(input.len() + 1, position);
        } else {
            input.push(byte);
            offsets.push(position);
        }
    };
    if let Some(byte) = pushed {
        append(byte, 0);
    }
    let mut i = 0;
    while i < raw.len() {
        if text_mode && raw[i] == b'\r' && raw.get(i + 1) == Some(&b'\n') {
            i += 2;
            append(b'\n', i);
        } else {
            i += 1;
            append(raw[i - 1], i);
        }
    }
    let mut arg = 2u8;
    let result = run_scan_bytes(ctx, &input, &fmt, wide, |ctx| {
        let pointer = ctx.arg_u32(arg)?;
        arg = arg.saturating_add(1);
        Ok(pointer)
    });
    let used = result
        .as_ref()
        .map(|scan| offsets[scan.consumed])
        .unwrap_or(0);
    ctx.kernel.vfs.seek(
        handle,
        start.saturating_add(used as u64) as i64,
        SeekKind::Begin,
    );
    if result.as_ref().map_or(true, |scan| scan.consumed == 0) {
        if let Some(byte) = pushed {
            ctx.kernel.crt_pushback.insert(handle, byte);
        }
    }
    let scan = result?;
    if scan.eof {
        ctx.kernel.crt_stream_eof.insert(handle);
    }
    Ok(DispatchOutcome::ReturnedR0(scan.assigned as u32))
}

/// `int sscanf(const char *src, const char *fmt, ...)`.
///
/// Games use this to parse their own config and asset text — Call of
/// Duty 2 runs it ~40 times during startup on material and shader
/// definitions. Returning a bogus value here leaves the parsed structs
/// full of stack garbage, so it is worth doing properly.
pub(super) fn sscanf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let src_p = ctx.arg_u32(0)?;
    let fmt_p = ctx.arg_u32(1)?;
    if src_p == 0 || fmt_p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(-1i32 as u32));
    }
    let input = read_cstr_string(ctx, src_p, 0x4000)?;
    let fmt = String::from_utf8_lossy(&read_crt_cstr(ctx, fmt_p)?).into_owned();
    let mut idx = 2u8;
    let n = run_sscanf(ctx, &input, &fmt, move |c| {
        let a = c.arg_u32(idx)?;
        idx += 1;
        Ok(a)
    })?;
    Ok(DispatchOutcome::ReturnedR0(n as u32))
}

/// `int swscanf(const wchar_t *src, const wchar_t *fmt, ...)`.
/// Wide scanning stores %s/%c as UTF-16; %hs/%hc request narrow output.
/// NFS parses its resource INI with this API and compares the tokens as WCHARs.
/// Narrow stores made every keyword fail and produced a NULL asset pointer.
pub(super) fn swscanf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let src_p = ctx.arg_u32(0)?;
    let fmt_p = ctx.arg_u32(1)?;
    if src_p == 0 || fmt_p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(-1i32 as u32));
    }
    let input = String::from_utf16_lossy(&read_wstr(ctx, src_p, 0x4000)?);
    let fmt = String::from_utf16_lossy(&read_wstr(ctx, fmt_p, 0x4000)?);
    let mut idx = 2u8;
    let n = run_scan_bytes(ctx, input.as_bytes(), &fmt, true, move |c| {
        let a = c.arg_u32(idx)?;
        idx += 1;
        Ok(a)
    })?
    .assigned;
    Ok(DispatchOutcome::ReturnedR0(n as u32))
}

/// Store an integer conversion result through a guest pointer,
/// honouring the `h` / `ll` length modifiers that decide how wide the
/// destination actually is.
fn scanf_store_int(
    ctx: &mut CallCtx<'_>,
    addr: u32,
    value: i64,
    short_form: bool,
    long_long: bool,
) -> Result<(), KernelError> {
    if addr == 0 {
        return Ok(());
    }
    if long_long {
        ctx.cpu.write_mem(addr, &(value as u64).to_le_bytes())?;
    } else if short_form {
        ctx.cpu.write_mem(addr, &(value as u16).to_le_bytes())?;
    } else {
        ctx.cpu.write_mem(addr, &(value as u32).to_le_bytes())?;
    }
    Ok(())
}

/// Parse the body of a `%[...]` scanset, starting just past the `[`.
/// Returns `(negated, members, index_of_closing_bracket + 1)`.
///
/// A `]` immediately after `[` or `[^` is a literal member, not the
/// terminator — that is what lets `%[^]]` mean "everything but a
/// bracket".
fn scanf_scanset(fmt: &[u8], mut fi: usize) -> (bool, Vec<u8>, usize) {
    let mut negated = false;
    if fmt.get(fi) == Some(&b'^') {
        negated = true;
        fi += 1;
    }
    let mut members = Vec::new();
    if fmt.get(fi) == Some(&b']') {
        members.push(b']');
        fi += 1;
    }
    while fi < fmt.len() && fmt[fi] != b']' {
        // `a-z` ranges. A trailing `-` is a literal.
        if fmt[fi] == b'-' && fi + 1 < fmt.len() && fmt[fi + 1] != b']' && !members.is_empty() {
            let lo = *members.last().unwrap();
            let hi = fmt[fi + 1];
            for c in lo..=hi {
                members.push(c);
            }
            fi += 2;
            continue;
        }
        members.push(fmt[fi]);
        fi += 1;
    }
    // Step past the `]` if it is there; a malformed set runs to the end.
    (negated, members, (fi + 1).min(fmt.len()))
}

/// `int vswprintf(wchar_t *dst, const wchar_t *fmt, va_list args)`.
pub(super) fn vswprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let fmt_p = ctx.arg_u32(1)?;
    let va_p = ctx.arg_u32(2)?;
    let fmt_w = read_wstr(ctx, fmt_p, 0x4000)?;
    let fmt = String::from_utf16_lossy(&fmt_w);
    let s = render_printf_va(ctx, &fmt, true, va_p)?;
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0u16)).collect();
    let bytes = wide_to_bytes(&wide);
    if dst != 0 {
        ctx.cpu.write_mem(dst, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(wide.len() as u32 - 1))
}

/// `int _vsnwprintf(wchar_t *dst, size_t cap, const wchar_t *fmt, va_list)`.
pub(super) fn vsnwprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    format_bounded(ctx, OutputBuffer::Wide, FormatArgs::List)
}

/// `int _snwprintf(wchar_t *dst, size_t cap, const wchar_t *fmt, ...)`.
pub(super) fn snwprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    format_bounded(ctx, OutputBuffer::Wide, FormatArgs::Inline)
}

/// `S_OK`, and the `STRSAFE_E_INSUFFICIENT_BUFFER` the strsafe
/// functions answer with when the result had to be truncated.
#[cfg(test)]
pub(super) const STRSAFE_E_INSUFFICIENT_BUFFER: u32 = 0x8007_007A;

/// Write `text` into `dst` as a NUL-terminated wide string, truncating
/// to `cap_chars` the way the strsafe family does: the terminator is
/// always written as long as there is room for a single character, and
/// truncation is reported rather than being silently successful.
///
/// This is the one behaviour that separates strsafe from `_snwprintf`,
/// which leaves the buffer unterminated on overflow.
fn write_wide_bounded(
    ctx: &mut CallCtx<'_>,
    dst: u32,
    cap_chars: u32,
    text: &str,
) -> Result<u32, KernelError> {
    strsafe::write(
        ctx,
        dst,
        &text.encode_utf16().collect::<Vec<_>>(),
        cap_chars,
    )
}

/// `_wcslwr` lowercases a NUL-terminated wide string in place.
pub(super) fn wcslwr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    wide_case_string(ctx, p, false)?;
    Ok(DispatchOutcome::ReturnedR0(p))
}

pub(super) fn wcsupr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    wide_case_string(ctx, p, true)?;
    Ok(DispatchOutcome::ReturnedR0(p))
}

/// `HRESULT StringCchPrintfW(LPWSTR dst, size_t cchDest, LPCWSTR fmt, ...)`
/// — capacity counted in *characters*.
pub(super) fn string_cch_printf_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    format_bounded(ctx, OutputBuffer::SafeUnits, FormatArgs::Inline)
}

/// `HRESULT StringCbPrintfW(LPWSTR dst, size_t cbDest, LPCWSTR fmt, ...)`
/// — capacity counted in *bytes*, hence the halving.
pub(super) fn string_cb_printf_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    format_bounded(ctx, OutputBuffer::SafeBytes, FormatArgs::Inline)
}

/// `HRESULT StringCchVPrintfW(LPWSTR, size_t cch, LPCWSTR fmt, va_list)`.
pub(super) fn string_cch_vprintf_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    format_bounded(ctx, OutputBuffer::SafeUnits, FormatArgs::List)
}

/// `HRESULT StringCbVPrintfW(LPWSTR, size_t cb, LPCWSTR fmt, va_list)`.
pub(super) fn string_cb_vprintf_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    format_bounded(ctx, OutputBuffer::SafeBytes, FormatArgs::List)
}

/// `int NKDbgPrintfW(LPCWSTR fmt, ...)` — debug output to the kernel
/// serial port. We render it into the log at trace level and report the
/// character count, which is what the real one returns.
pub(super) fn nk_dbg_printf_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let fmt_p = ctx.arg_u32(0)?;
    let fmt = String::from_utf16_lossy(&read_wstr(ctx, fmt_p, 0x4000)?);
    let text = render_printf(ctx, &fmt, true, 1)?;
    log::trace!("NKDbgPrintfW: {}", text.trim_end());
    Ok(DispatchOutcome::ReturnedR0(text.chars().count() as u32))
}

/// Variant of [`render_printf`] that pulls varargs out of the
/// `va_list` pointer the caller passed instead of the current
/// stack frame.
pub(super) fn render_printf_va(
    ctx: &mut CallCtx<'_>,
    fmt: &str,
    fmt_is_wide: bool,
    va_p: u32,
) -> Result<String, KernelError> {
    render_printf_arguments(ctx, fmt, fmt_is_wide, 0, |ctx, index| {
        let at = index
            .checked_mul(4)
            .and_then(|n| va_p.checked_add(n))
            .ok_or_else(|| KernelError::Dispatch("printf va_list overflow".into()))?;
        Ok(ctx.cpu.read_u32_le(at)?)
    })
}

/// `int swprintf(wchar_t *dst, const wchar_t *fmt, ...)` and
/// `int wsprintfW(LPWSTR dst, LPCWSTR fmt, ...)` (same shape).
pub(super) fn swprintf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let fmt_p = ctx.arg_u32(1)?;
    let fmt_w = read_wstr(ctx, fmt_p, 0x4000)?;
    let fmt = String::from_utf16_lossy(&fmt_w);
    let s = render_printf(ctx, &fmt, true, 2)?;
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0u16)).collect();
    let bytes = wide_to_bytes(&wide);
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(wide.len() as u32 - 1))
}

#[cfg(test)]
mod bounded_format_tests {
    use super::super::advanced_controls_tests::{fixture, value, wide, words};
    use pocket_cpu::Cpu;

    #[test]
    fn byte_and_character_limits_agree_for_inline_and_list_arguments() {
        let (mut cpu, mut kernel, mut dispatcher) = fixture();
        let (dst, fmt, va) = (0x50001000, 0x50001200, 0x50001400);
        wide(&mut cpu, fmt, "%u");
        words(&mut cpu, va, &[123]);
        for (api, limit, arg) in [
            ("StringCbPrintfW", 5, 123),
            ("StringCbVPrintfW", 5, va),
            ("StringCchPrintfW", 2, 123),
            ("StringCchVPrintfW", 2, va),
        ] {
            cpu.write_mem(dst, &[0xaa; 6]).unwrap();
            assert_eq!(
                value(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    api,
                    &[dst, limit, fmt, arg]
                ),
                0x8007_007a,
                "{api}"
            );
            assert_eq!(
                cpu.read_mem(dst, 6).unwrap(),
                [b'1', 0, 0, 0, 0xaa, 0xaa],
                "{api}"
            );
        }
        for (api, arg) in [("_snwprintf", 123), ("_vsnwprintf", va)] {
            cpu.write_mem(dst, &[0xaa; 6]).unwrap();
            assert_eq!(
                value(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    api,
                    &[dst, 2, fmt, arg]
                ),
                3,
                "{api}"
            );
            assert_eq!(
                cpu.read_mem(dst, 6).unwrap(),
                [b'1', 0, b'2', 0, 0xaa, 0xaa],
                "{api}"
            );
        }
    }
}
