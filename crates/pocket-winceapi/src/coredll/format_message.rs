//! Format message templates from guest strings, PE resources or known system errors.
//! Allocated results use the existing guest heap and belong to LocalFree.
//! See the [FormatMessageW contract](https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-formatmessagew).
use super::*;
use pocket_cpu::CpuError;

const ALLOCATE: u32 = 0x100;
const IGNORE_INSERTS: u32 = 0x200;
const FROM_STRING: u32 = 0x400;
const FROM_MODULE: u32 = 0x800;
const FROM_SYSTEM: u32 = 0x1000;
const ARGUMENT_ARRAY: u32 = 0x2000;
const MAX_CHARS: usize = 32768;

enum Failure {
    Api(u32),
    Cpu(CpuError),
}
type FormatResult<T> = std::result::Result<T, Failure>;

pub(super) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", "FormatMessageW", wide);
    d.register_handler("coredll.dll", "FormatMessageA", ansi);
}

fn memory_error(error: CpuError) -> Failure {
    match error {
        error @ CpuError::ImageOutOfMemory { .. } => Failure::Cpu(error),
        _ => Failure::Api(87),
    }
}

fn read(ctx: &mut CallCtx<'_>, address: u32, size: u32) -> FormatResult<Vec<u8>> {
    if address == 0 || address.checked_add(size).is_none() {
        return Err(Failure::Api(87));
    }
    ctx.cpu
        .check_guest_access(address, size, Prot::READ)
        .map_err(memory_error)?;
    ctx.cpu.read_mem(address, size).map_err(memory_error)
}

fn read_text(ctx: &mut CallCtx<'_>, pointer: u32, wide: bool) -> FormatResult<String> {
    let stride = if wide { 2 } else { 1 };
    let mut bytes = Vec::new();
    let mut unit = [0; 2];
    // CRT readers intentionally tolerate truncated strings; message templates
    // must instead reject inaccessible input without manufacturing a result.
    for index in 0..MAX_CHARS as u32 {
        let address = pointer
            .checked_add(index * stride)
            .ok_or(Failure::Api(87))?;
        ctx.cpu
            .check_guest_access(address, stride, Prot::READ)
            .map_err(memory_error)?;
        ctx.cpu
            .read_mem_into(address, &mut unit[..stride as usize])
            .map_err(memory_error)?;
        if unit[..stride as usize].iter().all(|&byte| byte == 0) {
            return Ok(if wide {
                String::from_utf16_lossy(
                    &bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| u16::from_le_bytes(*b))
                        .collect::<Vec<_>>(),
                )
            } else {
                crate::crt_ansi::decode(&bytes)
            });
        }
        bytes.extend_from_slice(&unit[..stride as usize]);
    }
    Err(Failure::Api(87))
}

fn table_message(bytes: &[u8], id: u32) -> FormatResult<Option<String>> {
    let word = |offset: usize| -> FormatResult<u32> {
        Ok(u32::from_le_bytes(
            bytes
                .get(offset..)
                .and_then(|tail| tail.get(..4))
                .ok_or(Failure::Api(13))?
                .try_into()
                .unwrap(),
        ))
    };
    let count = word(0)? as usize;
    if count > 4096
        || count
            .checked_mul(12)
            .and_then(|n| n.checked_add(4))
            .is_none_or(|n| n > bytes.len())
    {
        return Err(Failure::Api(13));
    }
    for block in 0..count {
        let offset = 4 + block * 12;
        let (low, high) = (word(offset)?, word(offset + 4)?);
        if id < low || id > high {
            continue;
        }
        let mut entry = word(offset + 8)? as usize;
        for current in low..=id {
            let header = bytes
                .get(entry..)
                .and_then(|tail| tail.get(..4))
                .ok_or(Failure::Api(13))?;
            let length = u16::from_le_bytes([header[0], header[1]]) as usize;
            let flags = u16::from_le_bytes([header[2], header[3]]);
            if length < 4 || flags & !1 != 0 {
                return Err(Failure::Api(13));
            }
            let end = entry.checked_add(length).ok_or(Failure::Api(13))?;
            let record = bytes.get(entry + 4..end).ok_or(Failure::Api(13))?;
            if current == id {
                return Ok(Some(if flags & 1 != 0 {
                    if record.len() % 2 != 0 {
                        return Err(Failure::Api(13));
                    }
                    let units: Vec<_> = record
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| u16::from_le_bytes(*b))
                        .take_while(|&unit| unit != 0)
                        .collect();
                    String::from_utf16_lossy(&units)
                } else {
                    crate::crt_ansi::decode(record.split(|&b| b == 0).next().unwrap_or_default())
                }));
            }
            entry = end;
        }
    }
    Ok(None)
}

fn module_message(ctx: &mut CallCtx<'_>, module: u32, id: u32) -> FormatResult<Option<String>> {
    let (base, resources) =
        if module == 0 || module == FAKE_MODULE_HANDLE || module == ctx.kernel.image_base {
            (ctx.kernel.image_base, &ctx.kernel.resources)
        } else {
            let loaded = ctx
                .kernel
                .loaded_modules()
                .iter()
                .find(|m| m.base == module)
                .ok_or(Failure::Api(6))?;
            (loaded.base, &loaded.resources)
        };
    // Retain only message-table ranges while borrowing guest memory below.
    let ranges: Vec<_> = resources
        .iter()
        .filter(|r| r.ty == ResourceKey::Id(11))
        .map(|r| (r.data_rva, r.size))
        .collect();
    if ranges.is_empty() {
        return Err(Failure::Api(1813));
    }
    for (rva, size) in ranges {
        if size > 1024 * 1024 {
            return Err(Failure::Api(13));
        }
        let address = base.checked_add(rva).ok_or(Failure::Api(13))?;
        if let Some(message) = table_message(&read(ctx, address, size)?, id)? {
            return Ok(Some(message));
        }
    }
    Ok(None)
}

fn system_message(id: u32) -> Option<&'static str> {
    Some(match id {
        0 => "The operation completed successfully.\r\n",
        2 => "The system cannot find the file specified.\r\n",
        3 => "The system cannot find the path specified.\r\n",
        5 => "Access is denied.\r\n",
        6 => "The handle is invalid.\r\n",
        8 | 14 => "Not enough memory is available to complete this operation.\r\n",
        17 => "The system cannot move the file to a different volume.\r\n",
        29 => "The system cannot write to the specified device.\r\n",
        32 => "The file is being used by another process.\r\n",
        50 => "The request is not supported.\r\n",
        87 => "The parameter is incorrect.\r\n",
        112 => "There is not enough space on the disk.\r\n",
        122 => "The data area passed to a system call is too small.\r\n",
        123 => "The filename, directory name, or volume label syntax is incorrect.\r\n",
        183 => "Cannot create a file when that file already exists.\r\n",
        267 => "The directory name is invalid.\r\n",
        995 => "The I/O operation has been aborted.\r\n",
        997 => "Overlapped I/O operation is in progress.\r\n",
        _ => return None,
    })
}

fn insert(
    ctx: &mut CallCtx<'_>,
    arguments: u32,
    array: bool,
    index: u32,
    spec: &str,
    wide: bool,
) -> FormatResult<String> {
    let conversion = spec.chars().last().ok_or(Failure::Api(87))?;
    if !matches!(
        conversion,
        'd' | 'i' | 'u' | 'x' | 'X' | 'c' | 'C' | 's' | 'S' | 'p'
    ) {
        return Err(Failure::Api(87));
    }
    let prefix = &spec[..spec.len() - conversion.len_utf8()];
    let split = prefix.find(['h', 'l', 'w', 'I']).unwrap_or(prefix.len());
    let (format, modifier) = prefix.split_at(split);
    // Stay within the existing CE formatter's supported argument widths.
    // In particular, accepting I64/ll would silently format only the low word.
    if !matches!(modifier, "" | "h" | "l" | "w") {
        return Err(Failure::Api(87));
    }
    let bytes = format.as_bytes();
    let mut at = usize::from(bytes.first() == Some(&b'-'));
    while bytes.get(at).is_some_and(u8::is_ascii_digit) {
        at += 1;
    }
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
    }
    if at != bytes.len()
        || matches!(conversion, 'x' | 'X' | 'p') && modifier == "h"
        || !matches!(conversion, 's' | 'S' | 'c' | 'C') && modifier == "w"
    {
        return Err(Failure::Api(87));
    }
    let base = if array {
        arguments
    } else {
        u32::from_le_bytes(read(ctx, arguments, 4)?.try_into().unwrap())
    };
    let address = base.checked_add((index - 1) * 4).ok_or(Failure::Api(87))?;
    let value = read(ctx, address, 4)?;
    let canonical = if matches!(conversion, 's' | 'S' | 'c' | 'C') {
        let argument_wide = match modifier {
            "l" | "w" => true,
            "h" => false,
            _ => wide != matches!(conversion, 'S' | 'C'),
        };
        if matches!(conversion, 's' | 'S') {
            let pointer = u32::from_le_bytes(value.try_into().unwrap());
            if pointer != 0 {
                read_text(ctx, pointer, argument_wide)?;
            }
        }
        format!(
            "{format}{}{}",
            if argument_wide { 'l' } else { 'h' },
            if matches!(conversion, 's' | 'S') {
                's'
            } else {
                'c'
            }
        )
    } else {
        spec.to_owned()
    };
    match render_printf_va(ctx, &format!("%{canonical}"), wide, address) {
        Ok(text) => Ok(text),
        Err(KernelError::Cpu(error)) => Err(memory_error(error)),
        Err(_) => Err(Failure::Api(87)),
    }
}

fn render(
    ctx: &mut CallCtx<'_>,
    template: &str,
    flags: u32,
    arguments: u32,
    wide: bool,
) -> FormatResult<String> {
    let mut out = String::new();
    let mut units = 0;
    let mut chars = template.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '%' {
            if flags & 0xff != 0 && matches!(character, '\r' | '\n') {
                if character == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            } else {
                out.push(character);
            }
            units += character.len_utf16();
            if units >= MAX_CHARS {
                return Err(Failure::Api(122));
            }
            continue;
        }
        let before = out.len();
        let next = chars.next().ok_or(Failure::Api(87))?;
        match next {
            '0' => break,
            '%' => out.push('%'),
            'n' => out.push_str("\r\n"),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push(' '),
            '1'..='9' => {
                let mut index = next as u32 - '0' as u32;
                if chars.peek().is_some_and(char::is_ascii_digit) {
                    index = index * 10 + chars.next().unwrap() as u32 - '0' as u32;
                }
                let mut spec = None;
                if chars.peek() == Some(&'!') {
                    chars.next();
                    let mut value = String::new();
                    loop {
                        match chars.next() {
                            Some('!') => break,
                            Some(c) if value.len() < 64 => value.push(c),
                            _ => return Err(Failure::Api(87)),
                        }
                    }
                    spec = Some(value);
                }
                if flags & IGNORE_INSERTS != 0 {
                    out.push_str(&format!("%{index}"));
                    if let Some(spec) = spec {
                        out.push_str(&format!("!{spec}!"));
                    }
                } else {
                    out.push_str(&insert(
                        ctx,
                        arguments,
                        flags & ARGUMENT_ARRAY != 0,
                        index,
                        spec.as_deref().unwrap_or("s"),
                        wide,
                    )?);
                }
            }
            _ => return Err(Failure::Api(87)),
        }
        units += out[before..].encode_utf16().count();
        if units >= MAX_CHARS {
            return Err(Failure::Api(122));
        }
    }
    let width = flags & 0xff;
    if width != 0 && width != 0xff {
        let mut wrapped = String::new();
        for (index, line) in out.split("\r\n").enumerate() {
            if index != 0 {
                wrapped.push_str("\r\n");
            }
            let mut column = 0;
            for word in line.split_whitespace() {
                let length = word.encode_utf16().count() as u32;
                if column != 0 {
                    if column + length + 1 > width {
                        wrapped.push_str("\r\n");
                        column = 0;
                    } else {
                        wrapped.push(' ');
                        column += 1;
                    }
                }
                wrapped.push_str(word);
                column += length;
            }
        }
        out = wrapped;
    }
    Ok(out)
}

fn wide(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    format_message(ctx, true)
}
fn ansi(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    format_message(ctx, false)
}

fn format_message(
    ctx: &mut CallCtx<'_>,
    wide: bool,
) -> std::result::Result<DispatchOutcome, KernelError> {
    let (flags, source, id, language, output, capacity, arguments) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
        ctx.arg_u32(4)?,
        ctx.arg_u32(5)?,
        ctx.arg_u32(6)?,
    );
    let result = (|| -> FormatResult<u32> {
        if flags & !0x3fff != 0
            || flags & (FROM_STRING | FROM_MODULE | FROM_SYSTEM) == 0
            || flags & FROM_STRING != 0 && flags & (FROM_MODULE | FROM_SYSTEM) != 0
            || output == 0
        {
            return Err(Failure::Api(87));
        }
        // The current resource model retains the selected language leaf, not
        // LANGIDs. Do not silently claim to have resolved an arbitrary language.
        if flags & FROM_STRING == 0
            && language != 0
            && (flags & FROM_MODULE != 0 || language != 0x0409)
        {
            return Err(Failure::Api(1815));
        }
        let template = if flags & FROM_STRING != 0 {
            read_text(ctx, source, wide)?
        } else {
            let from_module = if flags & FROM_MODULE != 0 {
                match module_message(ctx, source, id) {
                    Err(Failure::Api(1813)) if flags & FROM_SYSTEM != 0 => None,
                    result => result?,
                }
            } else {
                None
            };
            from_module
                .or_else(|| {
                    if flags & FROM_SYSTEM != 0 {
                        system_message(id).map(str::to_string)
                    } else {
                        None
                    }
                })
                .ok_or(Failure::Api(317))?
        };
        let text = render(ctx, &template, flags, arguments, wide)?;
        let mut bytes = if wide {
            text.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        } else {
            crate::crt_ansi::encode(&text)
        };
        let stride = if wide { 2 } else { 1 };
        let length = bytes.len() as u32 / stride;
        if length as usize >= MAX_CHARS {
            return Err(Failure::Api(122));
        }
        bytes.extend(std::iter::repeat_n(0, stride as usize));
        if flags & ALLOCATE != 0 {
            ctx.cpu
                .check_guest_access(output, 4, Prot::WRITE)
                .map_err(memory_error)?;
            let size = capacity
                .max(length + 1)
                .checked_mul(stride)
                .filter(|&size| size <= 1024 * 1024)
                .ok_or(Failure::Api(87))?;
            let allocated = ctx.kernel.heap.alloc(size).ok_or(Failure::Api(8))?;
            let written = ctx
                .cpu
                .check_guest_access(allocated, bytes.len() as u32, Prot::WRITE)
                .and_then(|()| ctx.cpu.write_mem(allocated, &bytes))
                .and_then(|()| ctx.cpu.write_mem(output, &allocated.to_le_bytes()));
            if let Err(error) = written {
                ctx.kernel.heap.free(allocated);
                return Err(memory_error(error));
            }
        } else {
            if capacity <= length {
                return Err(Failure::Api(122));
            }
            ctx.cpu
                .check_guest_access(output, bytes.len() as u32, Prot::WRITE)
                .map_err(memory_error)?;
            ctx.cpu.write_mem(output, &bytes).map_err(memory_error)?;
        }
        Ok(length)
    })();
    match result {
        Ok(length) => Ok(DispatchOutcome::ReturnedR0(length)),
        Err(Failure::Api(error)) => {
            set_thread_error(ctx, error);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
        Err(Failure::Cpu(error)) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests;
