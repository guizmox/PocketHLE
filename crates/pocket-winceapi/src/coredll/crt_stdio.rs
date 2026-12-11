//! File streams for the WinCE C runtime.

use super::{
    close_owned_handle, console, emit_stream_text, read_crt_cstr, read_cstr, read_cstr_string,
    read_wstr, std_file_label, vfs_probe_output, wide_to_bytes, INVALID_HANDLE_VALUE,
    STD_FILE_BASE,
};
use crate::CallCtx;
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};

/// `FILE *_getstdfilex(int which)` — 0 = stdin, 1 = stdout, 2 = stderr.
pub(super) fn get_std_file(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let which = ctx.arg_u32(0)?.min(2);
    Ok(DispatchOutcome::ReturnedR0(STD_FILE_BASE + which))
}

/// `FILE *_wfreopen(const wchar_t *path, const wchar_t *mode, FILE *stream)`
///
/// Pocket CMD and games keep their FILE identity while redirecting the
/// underlying stream to a device or VFS file, with real access and offsets.
fn reopen_common(
    ctx: &mut CallCtx<'_>,
    path: &str,
    mode: &str,
    stream: u32,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(result) = console::reopen(ctx, path, mode, stream) {
        return Ok(DispatchOutcome::ReturnedR0(result));
    }
    let h = open_cstr_path(ctx, path, mode);
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn wfreopen(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let path_p = ctx.arg_u32(0)?;
    let mode_p = ctx.arg_u32(1)?;
    let stream = ctx.arg_u32(2)?;
    let path = String::from_utf16_lossy(&read_wstr(ctx, path_p, 260)?);
    let mode = String::from_utf16_lossy(&read_wstr(ctx, mode_p, 8)?);
    reopen_common(ctx, &path, &mode, stream)
}

pub(super) fn freopen(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let path_p = ctx.arg_u32(0)?;
    let mode_p = ctx.arg_u32(1)?;
    let stream = ctx.arg_u32(2)?;
    let path = read_ansi_file_path(ctx, path_p)?;
    let mode = read_cstr_string(ctx, mode_p, 8)?;
    reopen_common(ctx, &path, &mode, stream)
}

/// `int fprintf(FILE *stream, const char *fmt, ...)`.

fn write_wide_character(
    ctx: &mut CallCtx<'_>,
    character: u32,
    stream: u32,
) -> Result<DispatchOutcome, KernelError> {
    if character > u16::MAX as u32 {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let Some(character) = char::from_u32(character) else {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    };
    let text = character.to_string();
    if !console::write_text(ctx, stream, &text, true) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    Ok(DispatchOutcome::ReturnedR0(character as u32))
}
pub(super) fn crt_fputwc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let character = ctx.arg_u32(0)?;
    let stream = ctx.arg_u32(1)?;
    write_wide_character(ctx, character, stream)
}
pub(super) fn crt_putwchar(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let character = ctx.arg_u32(0)?;
    write_wide_character(ctx, character, STD_FILE_BASE + 1)
}

// File APIs using char* take CP_ACP. Keep this separate from the existing
// text helper so this fix does not change scanf or unrelated UI string paths.
fn read_ansi_file_path(ctx: &mut CallCtx<'_>, p: u32) -> Result<String, KernelError> {
    if p == 0 {
        return Ok(String::new());
    }
    Ok(crate::crt_ansi::decode(&read_cstr(ctx, p, 260)?))
}

pub(super) fn open_cstr_path(ctx: &mut CallCtx<'_>, path: &str, mode: &str) -> u32 {
    use pocket_kernel::vfs::Access;
    let access = if mode.contains('+') {
        Access::ReadWrite
    } else if mode.starts_with('w') || mode.starts_with('a') {
        Access::Write
    } else {
        Access::Read
    };
    if !matches!(mode.as_bytes().first(), Some(b'r' | b'w' | b'a')) {
        return 0;
    }
    let create = mode.starts_with('w') || mode.starts_with('a');
    let disposition = if mode.starts_with('w') {
        2
    } else if mode.starts_with('a') {
        4
    } else {
        3
    };
    let append = mode.starts_with('a');
    let bits = match access {
        Access::Read => 1,
        Access::Write => 2,
        Access::ReadWrite => 3,
    };
    // Absolute paths must stay rooted, including writes. Battlestations first
    // tries MyGames/Midway/Midway96.sav, then creates its directories on failure.
    // A basename fallback can falsely succeed at the Flash Disk root, skipping
    // that recovery and leaving a save its rooted reads cannot find. It can
    // also truncate an unrelated save or bypass a read-only card mount.
    // The VFS itself handles wrapped-install suffix lookup for reads only.
    if path.starts_with('\\') || path.starts_with('/') {
        if let Some(handle) = ctx
            .kernel
            .vfs
            .open_file(path, bits, 3, disposition, append, 0)
            .ok()
            .map(|r| r.handle)
        {
            if !mode.contains('b') {
                ctx.kernel.vfs.mark_text_mode(handle);
            }
            log::trace!("fopen({path:?}, {mode:?}) -> 0x{handle:08x}");
            return handle;
        }
        log::trace!("fopen({path:?}, {mode:?}) -> NULL");
        return 0;
    }
    // Pocket PC games sometimes pass `Game/data.bin` without a leading
    // backslash; the VFS expects `\Game\…`. Try both spellings so the
    // ROM lookup succeeds. Try the working-directory path first, as
    // CreateFileW does. RedSector writes a relative temporary JPEG with
    // fopen and reopens it with CreateFileW. Trying the root first puts
    // that file in the Pocket PC object store instead of the game overlay.
    let normalized = path.replace('/', "\\").trim_start_matches('\\').to_string();
    let normalized_lower = normalized.to_ascii_lowercase();
    let without_program_files = normalized
        .get(
            normalized_lower
                .strip_prefix("program files\\")
                .map(|prefix| prefix.len())
                .map(|_| "Program Files\\".len())
                .unwrap_or(0)..,
        )
        .unwrap_or(&normalized);
    let rooted = format!("\\{normalized}");
    let mut candidates = if create {
        vec![
            normalized.clone(),
            rooted.clone(),
            format!("\\{without_program_files}"),
        ]
    } else {
        vec![
            normalized.clone(),
            format!("\\{without_program_files}"),
            rooted.clone(),
        ]
    };
    candidates.extend([
        format!("\\Application\\{normalized}"),
        format!("\\Program Files\\{normalized}"),
        format!("\\Program Files\\OmniGSoft\\MiniKayak1.1\\{normalized}"),
        format!("\\Program Files\\OmniGSoft\\MiniKayak1.1\\resources\\{normalized}"),
        format!("\\Program Files\\Game\\{normalized}"),
        format!("\\Program Files\\Atomic Dreams\\{normalized}"),
    ]);
    // Last resort: look for the bare file name in every mount root.
    //
    // A game usually hard-codes the install directory a real setup.exe
    // would have created -- Asphalt 2 3D opens
    // `\Program Files\Asphalt 2 3D\light.bar` -- while a host that just
    // mounts the extracted cabinet has the file one level up. The CLI
    // works around this by also mounting the `_setup.xml` install dir,
    // but the launcher (and `--rom-dir`) do not, which is why a title
    // could run from `pockethle run game.cab` and fail from the library.
    // Matching on the file name keeps both paths working without
    // hard-coding another per-title prefix.
    if let Some(basename) = normalized.rsplit('\\').next() {
        if basename != normalized && !basename.is_empty() {
            for (prefix, _) in ctx.kernel.vfs.mounts_snapshot() {
                candidates.push(format!("{prefix}{basename}"));
            }
        }
    }
    let text_mode = !mode.contains('b');
    for cand in &candidates {
        if let Some(h) = ctx
            .kernel
            .vfs
            .open_file(cand, bits, 3, disposition, append, 0)
            .ok()
            .map(|r| r.handle)
        {
            if text_mode {
                ctx.kernel.vfs.mark_text_mode(h);
            }
            log::trace!("fopen({cand:?}, {mode:?}) -> 0x{h:08x}");
            return h;
        }
    }
    log::trace!("fopen({path:?}, {mode:?}) -> NULL");
    0
}

pub(super) fn crt_fopen(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name_p = ctx.arg_u32(0)?;
    let mode_p = ctx.arg_u32(1)?;
    let name = read_ansi_file_path(ctx, name_p)?;
    let mode = read_cstr_string(ctx, mode_p, 8)?;
    let h = open_cstr_path(ctx, &name, &mode);
    // Opt-in CoPilot diagnostic: a failed fopen can cause a silent startup exit.
    // The standard trace level hides the requested file and mode.
    // A game that silently gets a NULL `FILE*` usually goes on to spin
    // or bail somewhere far away from here, so say which path missed.
    if h == 0 {
        log::debug!("fopen({name:?}, {mode:?}) -> NULL");
    } else {
        log::trace!("fopen({name:?}, {mode:?}) -> 0x{h:08x}");
    }
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn crt_wfopen(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name_p = ctx.arg_u32(0)?;
    let mode_p = ctx.arg_u32(1)?;
    let name_w = read_wstr(ctx, name_p, 260)?;
    let mode_w = read_wstr(ctx, mode_p, 8)?;
    let name = String::from_utf16_lossy(&name_w);
    let mode = String::from_utf16_lossy(&mode_w);
    let h = open_cstr_path(ctx, &name, &mode);
    // Same reasoning as `crt_fopen`: a NULL `FILE*` surfaces as a hang
    // or a bail-out far from the open, so name the path that missed.
    if h == 0 {
        log::debug!("_wfopen({name:?}, {mode:?}) -> NULL");
    } else {
        log::trace!("_wfopen({name:?}, {mode:?}) -> 0x{h:08x}");
    }
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn crt_fclose(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    let result = if ctx.kernel.vfs.flush(h).is_ok() && close_owned_handle(ctx.kernel, h) {
        0
    } else {
        u32::MAX
    };
    if let Some(id) = console::standard_id(stream) {
        ctx.kernel.console.closed[id] = true;
        ctx.kernel.console.streams[id] = None;
    }
    Ok(DispatchOutcome::ReturnedR0(result))
}

/// `_fcloseall` — flush and close every open stream, returning the count.
///
/// CeGCC's `crt3.c` calls this during teardown, right before
/// `ExitProcess`. MSVC-built games reach `ExitProcess` without it, which
/// is why it only showed up once a mingw32ce binary was loaded.
pub(super) fn crt_fcloseall(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handles = ctx.kernel.vfs.open_handles();
    let closed = handles
        .iter()
        .filter(|&&h| ctx.kernel.vfs.is_open(h))
        .count() as u32;
    for handle in handles {
        if ctx.kernel.vfs.is_open(handle) {
            let _ = ctx.kernel.vfs.flush(handle);
        }
        close_owned_handle(ctx.kernel, handle);
    }
    log::debug!("_fcloseall() -> {closed}");
    Ok(DispatchOutcome::ReturnedR0(closed))
}

pub(super) fn crt_setvbuf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let mode = ctx.arg_u32(2)?;
    // stdio writes already go straight to the VFS. Accept unbuffered
    // mode for both the CE and desktop CRT constant spellings.
    let valid = matches!(mode, 2 | 4)
        && (std_file_label(stream).is_some() || ctx.kernel.vfs.is_open(stream));
    Ok(DispatchOutcome::ReturnedR0(if valid {
        0
    } else {
        u32::MAX
    }))
}

pub(super) fn crt_fflush(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    if stream == 0 {
        let success = ctx
            .kernel
            .vfs
            .open_handles()
            .into_iter()
            .filter(|h| console::stream_is_open(ctx.kernel, *h))
            .collect::<Vec<_>>()
            .into_iter()
            .all(|h| ctx.kernel.vfs.flush(h).is_ok());
        return Ok(DispatchOutcome::ReturnedR0(if success {
            0
        } else {
            u32::MAX
        }));
    }
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    let success = ctx.kernel.vfs.flush(h).is_ok();
    if !success {
        ctx.kernel.crt_stream_errors.insert(stream);
    }
    Ok(DispatchOutcome::ReturnedR0(if success {
        0
    } else {
        u32::MAX
    }))
}

/// Sticky FILE error state is independent of EOF and Win32 LastError.
pub(super) fn read_stdio_raw(
    ctx: &mut CallCtx<'_>,
    stream: u32,
    bytes: &mut [u8],
) -> Option<usize> {
    let handle = console::stream_handle(ctx, stream)?;
    let result = if let Some(console) = ctx.kernel.vfs.console_open(handle) {
        if console.access & 1 != 0
            && !console
                .device
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .input_available()
        {
            // A short console read is not an I/O error or EOF. The next CRT
            // call waits at its own thunk when no committed input remains.
            Some(0)
        } else {
            console::read_bytes(ctx, handle, bytes)
        }
    } else {
        ctx.kernel.vfs.read_stdio(handle, bytes)
    };
    if result.is_none() {
        ctx.kernel.crt_stream_errors.insert(stream);
    }
    result
}
pub(super) fn write_stdio_raw(ctx: &mut CallCtx<'_>, stream: u32, bytes: &[u8]) -> Option<usize> {
    let handle = console::stream_handle(ctx, stream)?;
    let result = if ctx.kernel.vfs.console_open(handle).is_some() {
        console::write_bytes(ctx, handle, bytes)
    } else {
        ctx.kernel.vfs.write(handle, bytes)
    };
    if result.is_none_or(|written| written < bytes.len()) {
        ctx.kernel.crt_stream_errors.insert(stream);
    }
    result
}
pub(super) fn crt_ferror(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let target = console::standard_id(stream).and_then(|i| ctx.kernel.console.streams[i]);
    Ok(DispatchOutcome::ReturnedR0(u32::from(
        ctx.kernel.crt_stream_errors.contains(&stream)
            || target.is_some_and(|h| ctx.kernel.crt_stream_errors.contains(&h)),
    )))
}

/// Read logical CRT bytes while keeping VFS/ReadFile byte-exact. Text-mode
/// CRLF consumes two physical bytes for one LF; a lone CR is preserved.
/// Limit raw read-ahead to the remaining output capacity, and seek back a
/// non-LF lookahead so a later stdio call sees precisely the next byte.
pub(super) fn read_stdio_bytes(ctx: &mut CallCtx<'_>, h: u32, output: &mut [u8]) -> usize {
    use pocket_kernel::vfs::SeekKind;
    if output.is_empty() {
        return 0;
    }
    let mut written = if let Some(byte) = ctx.kernel.crt_pushback.remove(&h) {
        output[0] = byte;
        1
    } else {
        0
    };
    if !ctx.kernel.vfs.is_text_mode(h) {
        return written + read_stdio_raw(ctx, h, &mut output[written..]).unwrap_or(0);
    }
    let mut raw = [0u8; 4096];
    while written < output.len() {
        let capacity = raw.len().min(output.len() - written);
        let count = read_stdio_raw(ctx, h, &mut raw[..capacity]).unwrap_or(0);
        if count == 0 {
            break;
        }
        let mut index = 0;
        while index < count {
            let mut byte = raw[index];
            index += 1;
            if byte == b'\r' {
                if index < count {
                    if raw[index] == b'\n' {
                        byte = b'\n';
                        index += 1;
                    }
                } else {
                    let mut next = [0u8; 1];
                    if read_stdio_raw(ctx, h, &mut next).unwrap_or(0) != 0 {
                        if next[0] == b'\n' {
                            byte = b'\n';
                        } else {
                            ctx.kernel.vfs.seek(h, -1, SeekKind::Current);
                        }
                    }
                }
            }
            output[written] = byte;
            written += 1;
        }
    }
    written
}

pub(super) fn crt_fread(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let buf = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    let stream = ctx.arg_u32(3)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    let Some(mut total) = size.checked_mul(count) else {
        ctx.kernel.crt_stream_errors.insert(stream);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !console::stream_is_open(ctx.kernel, h) || total == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !vfs_probe_output(ctx, buf, total) {
        // A short read at EOF only writes the remaining file bytes. Probe
        // that smaller range before consuming either the file or pushback.
        // Fathammer's loaders request a full block for the final partial one.
        let remaining = ctx.kernel.vfs.size(h).zip(ctx.kernel.vfs.position(h));
        let Some((length, position)) = remaining.filter(|_| buf != 0) else {
            ctx.kernel.crt_stream_errors.insert(stream);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        let pushback = u64::from(ctx.kernel.crt_pushback.contains_key(&h));
        total = length
            .saturating_sub(position)
            .saturating_add(pushback)
            .min(u64::from(total)) as u32;
        if total == 0 {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if !vfs_probe_output(ctx, buf, total) {
            ctx.kernel.crt_stream_errors.insert(stream);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    if let Some(outcome) = console::wait_input(ctx, h)? {
        return Ok(outcome);
    }
    let mut tmp = vec![0u8; total as usize];
    let n = read_stdio_bytes(ctx, h, &mut tmp);
    if buf != 0 && n > 0 {
        ctx.cpu.write_mem(buf, &tmp[..n])?;
    }
    let elements = (n as u32).checked_div(size).unwrap_or(0);
    if total >= 1024 {
        let preview: String = tmp
            .iter()
            .take(32)
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        log::debug!("fread(0x{h:08x}, {size}x{count}) -> {elements} ({n} bytes), data={preview}");
    } else {
        log::trace!("fread(0x{h:08x}, {size}x{count}) -> {elements} ({n} bytes)");
    }
    Ok(DispatchOutcome::ReturnedR0(elements))
}

pub(super) fn crt_fwrite(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let buf = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    let stream = ctx.arg_u32(3)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    let Some(total) = size.checked_mul(count) else {
        ctx.kernel.crt_stream_errors.insert(stream);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !console::stream_is_open(ctx.kernel, h) || total == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if buf == 0 || ctx.cpu.check_guest_access(buf, total, Prot::READ).is_err() {
        ctx.kernel.crt_stream_errors.insert(stream);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = ctx.cpu.read_mem(buf, total)?;
    let n = write_stdio_raw(ctx, h, &bytes).unwrap_or(0);
    let elements = (n as u32).checked_div(size).unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(elements))
}

pub(super) fn crt_fseek(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::vfs::SeekKind;
    let stream = ctx.arg_u32(0)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    let off = ctx.arg_u32(1)? as i32 as i64;
    let whence = ctx.arg_u32(2)?;
    let kind = match whence {
        0 => SeekKind::Begin,
        1 => SeekKind::Current,
        2 => SeekKind::End,
        // Reject before touching the stream: an invalid origin must not
        // become a successful SEEK_SET that changes its current position.
        _ => return Ok(DispatchOutcome::ReturnedR0(u32::MAX)),
    };
    let adjustment = i64::from(whence == 1 && ctx.kernel.crt_pushback.contains_key(&h));
    let r = ctx.kernel.vfs.seek(h, off - adjustment, kind);
    if r.is_some() {
        ctx.kernel.crt_pushback.remove(&h);
    }
    log::trace!("fseek(0x{h:08x}, {off}, {whence}) -> {r:?}");
    Ok(DispatchOutcome::ReturnedR0(if r.is_some() {
        0
    } else {
        u32::MAX
    }))
}

pub(super) fn crt_ftell(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let pos = ctx.kernel.vfs.position(h).unwrap_or(0);
    let pos = pos.saturating_sub(u64::from(ctx.kernel.crt_pushback.contains_key(&h)));
    Ok(DispatchOutcome::ReturnedR0(pos as u32))
}

/// `int fgetpos(FILE *stream, fpos_t *pos)`
///
/// eVC4's `fpos_t` is a 32-bit `long`, but desktop MSVC widened it to
/// `__int64`; games compiled against either header read only as many
/// bytes as their own declaration says. We write the offset as a
/// zero-extended 64-bit little-endian value, which satisfies both, and
/// return 0 for success.
///
/// Sky Force Reloaded sizes `data.pak` with
/// `fseek(f, 0, SEEK_END); fgetpos(f, &size); fclose(f)`. While
/// `fgetpos` was unimplemented the reported size was whatever happened
/// to be on the stack, so the game's archive loader walked off the end
/// of its own tables and faulted before the first frame.
pub(super) fn crt_fgetpos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let Some(pos) = ctx.kernel.vfs.position(h) else {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    };
    let pos = pos.saturating_sub(u64::from(ctx.kernel.crt_pushback.contains_key(&h)));
    if out != 0 {
        ctx.cpu.write_mem(out, &pos.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `int fsetpos(FILE *stream, const fpos_t *pos)` — the inverse of
/// [`crt_fgetpos`]; only the low 32 bits are meaningful for the file
/// sizes a Pocket PC game deals with.
pub(super) fn crt_fsetpos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::vfs::SeekKind;
    let h = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    if src == 0 {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let mut buf = [0u8; 4];
    ctx.cpu.read_mem_into(src, &mut buf)?;
    let pos = u32::from_le_bytes(buf);
    match ctx.kernel.vfs.seek(h, pos as i64, SeekKind::Begin) {
        Some(_) => {
            ctx.kernel.crt_pushback.remove(&h);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
        None => Ok(DispatchOutcome::ReturnedR0(u32::MAX)),
    }
}

pub(super) fn crt_feof(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    if let Some(console) = ctx.kernel.vfs.console_open(h) {
        return Ok(DispatchOutcome::ReturnedR0(u32::from(
            console
                .device
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .at_eof()
                && !ctx.kernel.crt_pushback.contains_key(&h),
        )));
    }
    if ctx.kernel.vfs.has_stdio_read_ahead(h) || ctx.kernel.crt_pushback.contains_key(&h) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let size = ctx.kernel.vfs.size(h).unwrap_or(0);
    let pos = ctx.kernel.vfs.position(h).unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(
        if pos >= size && !ctx.kernel.crt_pushback.contains_key(&h) {
            1
        } else {
            0
        },
    ))
}

pub(super) fn crt_rewind(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::vfs::SeekKind;
    let h = ctx.arg_u32(0)?;
    ctx.kernel.crt_stream_errors.remove(&h);
    if ctx.kernel.vfs.seek(h, 0, SeekKind::Begin).is_some() {
        ctx.kernel.crt_pushback.remove(&h);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// One byte of FILE pushback, independent of the underlying file contents.
/// EOF and a second outstanding pushback fail without altering stream state.
pub(super) fn crt_ungetc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (character, stream) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    let handle = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    if character == u32::MAX
        || !console::stream_is_open(ctx.kernel, handle)
        || ctx.kernel.crt_pushback.contains_key(&handle)
    {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    ctx.kernel.crt_pushback.insert(handle, character as u8);
    Ok(DispatchOutcome::ReturnedR0(character & 0xff))
}

pub(super) fn crt_fgetc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    if !console::stream_is_open(ctx.kernel, h) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    if !ctx.kernel.crt_pushback.contains_key(&h) {
        if let Some(outcome) = console::wait_input(ctx, h)? {
            return Ok(outcome);
        }
    }
    let mut buf = [0u8; 1];
    let n = read_stdio_bytes(ctx, h, &mut buf);
    Ok(DispatchOutcome::ReturnedR0(if n == 0 {
        u32::MAX
    } else {
        buf[0] as u32
    }))
}

pub(super) fn crt_fputc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let c = ctx.arg_u32(0)?;
    let stream = ctx.arg_u32(1)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    if !console::stream_is_open(ctx.kernel, h) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let result = write_stdio_raw(ctx, h, &[c as u8]);
    Ok(DispatchOutcome::ReturnedR0(if result == Some(1) {
        c & 0xFF
    } else {
        u32::MAX
    }))
}

fn read_stdio_line(ctx: &mut CallCtx<'_>, h: u32, max: usize, text_mode: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(max);
    if let Some(byte) = ctx.kernel.crt_pushback.remove(&h) {
        out.push(byte);
        if byte == b'\n' || out.len() + 1 >= max {
            return out;
        }
    }
    let mut byte = [0u8; 1];
    while out.len() + 1 < max {
        let read = read_stdio_raw(ctx, h, &mut byte).unwrap_or(0);
        if read == 0 {
            break;
        }
        if text_mode && byte[0] == b'\r' {
            let mut next = [0u8; 1];
            let peeked = read_stdio_raw(ctx, h, &mut next).unwrap_or(0);
            if peeked == 0 {
                out.push(b'\r');
                break;
            }
            if next[0] == b'\n' {
                out.push(b'\n');
            } else {
                out.push(b'\r');
                out.push(next[0]);
            }
            if next[0] == b'\n' || out.len() + 1 >= max {
                break;
            }
            continue;
        }
        out.push(byte[0]);
        if byte[0] == b'\n' {
            break;
        }
    }
    if out.len() > max - 1 {
        out.truncate(max - 1);
    }
    out
}

pub(super) fn crt_fgets(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let buf = ctx.arg_u32(0)?;
    let n = ctx.arg_u32(1)?;
    let stream = ctx.arg_u32(2)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    if buf == 0 || n <= 1 || !console::stream_is_open(ctx.kernel, h) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !vfs_probe_output(ctx, buf, n) {
        ctx.kernel.crt_stream_errors.insert(stream);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !ctx.kernel.crt_pushback.contains_key(&h) {
        if let Some(outcome) = console::wait_input(ctx, h)? {
            return Ok(outcome);
        }
    }
    let text_mode = ctx.kernel.vfs.is_text_mode(h);
    let mut out = read_stdio_line(ctx, h, n as usize, text_mode);
    if out.is_empty() {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    out.push(0);
    ctx.cpu.write_mem(buf, &out)?;
    Ok(DispatchOutcome::ReturnedR0(buf))
}

pub(super) fn crt_fgetws(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let buf = ctx.arg_u32(0)?;
    let n = ctx.arg_u32(1)?;
    let stream = ctx.arg_u32(2)?;
    if let Some(outcome) = console::read_wide_line(ctx, stream, buf, n)? {
        return Ok(outcome);
    }
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    if buf == 0 || n <= 1 || !ctx.kernel.vfs.is_open(h) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let Some(bytes) = n.checked_mul(2) else {
        ctx.kernel.crt_stream_errors.insert(stream);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if !vfs_probe_output(ctx, buf, bytes) {
        ctx.kernel.crt_stream_errors.insert(stream);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let text_mode = ctx.kernel.vfs.is_text_mode(h);
    let out = read_stdio_line(ctx, h, n as usize, text_mode);
    if out.is_empty() {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // Like fgets, fgetws retains a newline when it fits in the buffer.
    // Dropping it joins lines when guest parsers rewrite property files.
    let wide = wide_to_bytes(
        &crate::crt_ansi::decode(&out)
            .encode_utf16()
            .chain(Some(0))
            .collect::<Vec<_>>(),
    );
    ctx.cpu.write_mem(buf, &wide)?;
    Ok(DispatchOutcome::ReturnedR0(buf))
}

pub(super) fn crt_fputs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let s_p = ctx.arg_u32(0)?;
    let stream = ctx.arg_u32(1)?;
    let h = console::stream_handle(ctx, stream).unwrap_or(INVALID_HANDLE_VALUE);
    if !console::stream_is_open(ctx.kernel, h) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let s = read_cstr(ctx, s_p, 4096)?;
    let n = write_stdio_raw(ctx, h, &s).unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(if n > 0 {
        1
    } else {
        u32::MAX
    }))
}

pub(super) fn crt_fputws(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let text_ptr = ctx.arg_u32(0)?;
    let stream = ctx.arg_u32(1)?;
    if text_ptr == 0 {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let text = String::from_utf16_lossy(&read_wstr(ctx, text_ptr, 4096)?);
    Ok(DispatchOutcome::ReturnedR0(
        if console::write_text(ctx, stream, &text, true) {
            0
        } else {
            u32::MAX
        },
    ))
}

pub(super) fn crt_puts(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let mut bytes = read_crt_cstr(ctx, ptr)?;
    bytes.push(b'\n');
    emit_stream_text(ctx, STD_FILE_BASE + 1, &crate::crt_ansi::decode(&bytes))?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

// FILE* values are VFS handles in this emulator; file descriptors retain that
// identity, while the three standard streams use the CRT descriptor IDs 0..2.
pub(super) fn crt_fileno(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let stream = ctx.arg_u32(0)?;
    let fd = if std_file_label(stream).is_some() {
        stream - STD_FILE_BASE
    } else if console::stream_is_open(ctx.kernel, stream) {
        stream
    } else {
        u32::MAX
    };
    Ok(DispatchOutcome::ReturnedR0(fd))
}
pub(super) fn crt_setmode(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let fd = ctx.arg_u32(0)?;
    let mode = ctx.arg_u32(1)?;
    if !matches!(mode, 0x4000 | 0x8000) {
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let text = mode == 0x4000;
    let old = if fd < 3 {
        Some(std::mem::replace(
            &mut ctx.kernel.vfs.stdio_text_modes[fd as usize],
            text,
        ))
    } else {
        ctx.kernel.vfs.set_text_mode(fd, text)
    };
    Ok(DispatchOutcome::ReturnedR0(match old {
        Some(true) => 0x4000,
        Some(false) => 0x8000,
        None => u32::MAX,
    }))
}
