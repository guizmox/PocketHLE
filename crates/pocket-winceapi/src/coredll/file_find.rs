//! WinCE file enumeration, storage-card searches and directory notifications.

use super::{
    close_handle, event_key, process_handles, reset_event, set_thread_error, vfs_api_bool,
    vfs_api_path, vfs_probe_output, Prot, ERROR_INVALID_PARAMETER, INVALID_HANDLE_VALUE,
};
use crate::CallCtx;
use pocket_kernel::handles::HandleObject;
use pocket_kernel::{DispatchOutcome, KernelError};

/// First handle handed out by [`find_first_file_w`].
const FIND_HANDLE_BASE: u32 = 0xDEAD_F000;

/// Offset of `cFileName` inside Windows CE's `WIN32_FIND_DATAW`.
///
/// CE's layout is *not* the desktop one: it stores a single `dwOID` at
/// offset 36 where desktop Win32 has `dwReserved0` + `dwReserved1`, so
/// the name starts at 40 rather than 44.
pub(super) const FIND_DATA_NAME_OFF: u32 = 40;
/// `sizeof(WIN32_FIND_DATAW)` on CE: 40 + MAX_PATH (260) wide chars.
const FIND_DATA_BYTES: usize = 40 + 260 * 2;

/// `*` / `?` glob match, case-insensitive, as `FindFirstFile` does it.
///
/// `*.*` is special-cased to "everything" to match Win32 semantics
/// (it also matches names without a dot).
pub(super) fn wildcard_match(pattern: &str, name: &str) -> bool {
    if pattern.is_empty() || pattern == "*" || pattern == "*.*" {
        return true;
    }
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let n: Vec<char> = name.to_ascii_lowercase().chars().collect();
    // Iterative glob with backtracking — no recursion, no allocation
    // per candidate beyond the two char vectors above.
    let (mut pi, mut ni) = (0usize, 0usize);
    let (mut star, mut star_ni) = (usize::MAX, 0usize);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = pi;
            star_ni = ni;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            star_ni += 1;
            ni = star_ni;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Split `\Path\To\*.pdb` into (`\Path\To`, `*.pdb`).
fn split_search_pattern(path: &str) -> (String, String) {
    match path.rfind(['\\', '/']) {
        Some(0) => (path[..1].to_string(), path[1..].to_string()),
        Some(idx) => (path[..idx].to_string(), path[idx + 1..].to_string()),
        None => (".".to_string(), path.to_string()),
    }
}

fn write_find_data(
    ctx: &mut CallCtx<'_>,
    out: u32,
    entry: &pocket_kernel::vfs::FindEntry,
) -> Result<(), KernelError> {
    if out == 0 {
        return Ok(());
    }
    let name = &entry.name;
    let size = entry.info.size;
    let attrs = entry.info.attributes;
    let mut buf = vec![0u8; FIND_DATA_BYTES];
    // Enumeration and GetFileAttributesW must describe the same object.
    buf[0..4].copy_from_slice(&attrs.to_le_bytes());
    buf[28..32].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
    buf[32..36].copy_from_slice(&(size as u32).to_le_bytes());
    for (i, time) in entry.info.times.iter().enumerate() {
        buf[4 + i * 8..12 + i * 8].copy_from_slice(&time.to_le_bytes());
    }
    let name_off = FIND_DATA_NAME_OFF as usize;
    for (index, unit) in name.encode_utf16().take(259).enumerate() {
        let at = name_off + index * 2;
        buf[at..at + 2].copy_from_slice(&unit.to_le_bytes());
    }
    ctx.cpu.write_mem(out, &buf)?;
    Ok(())
}

/// `HANDLE FindFirstFileW(LPCWSTR lpFileName, LPWIN32_FIND_DATAW lpFindFileData)`
///
/// Astraware's Bejeweled enumerates `*.pdb` next to its executable to
/// find its resource databases; with the old stub returning
/// `INVALID_HANDLE_VALUE` it wrote a settings file and exited before
/// ever drawing a frame.
/// NOTE_PRJ search handles share FindClose/FindNextFile's lifetime rules.
pub(super) fn find_first_flash_card(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(0)?;
    if !vfs_probe_output(ctx, out, FIND_DATA_BYTES as u32) {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE));
    }
    let mut entries: std::collections::VecDeque<_> = ctx
        .kernel
        .vfs
        .storage_cards()
        .into_iter()
        .map(|name| pocket_kernel::vfs::FindEntry {
            name,
            info: pocket_kernel::vfs::FileInfo {
                attributes: 0x110,
                times: [0; 3],
                size: 0,
            },
        })
        .collect();
    let Some(first) = entries.pop_front() else {
        set_thread_error(ctx, 18);
        return Ok(DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE));
    };
    write_find_data(ctx, out, &first)?;
    let handle = FIND_HANDLE_BASE.saturating_add(ctx.kernel.next_find_handle);
    ctx.kernel.next_find_handle = ctx.kernel.next_find_handle.wrapping_add(1);
    ctx.kernel.find_handles.insert(handle, entries);
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(super) fn find_first_file_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    let pattern = match vfs_api_path(ctx, 0)? {
        Ok(p) => p,
        Err(e) => {
            set_thread_error(ctx, e);
            return Ok(DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE));
        }
    };
    if !vfs_probe_output(ctx, out, FIND_DATA_BYTES as u32) {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE));
    }
    if !pattern.contains('*') && !pattern.contains('?') {
        if let Ok(info) = ctx.kernel.vfs.file_information(&pattern) {
            let name = pattern
                .rsplit(['\\', '/'])
                .next()
                .filter(|n| !n.is_empty())
                .unwrap_or(".")
                .to_string();
            let entry = pocket_kernel::vfs::FindEntry { name, info };
            write_find_data(ctx, out, &entry)?;
            let handle = FIND_HANDLE_BASE.saturating_add(ctx.kernel.next_find_handle);
            ctx.kernel.next_find_handle = ctx.kernel.next_find_handle.wrapping_add(1);
            ctx.kernel
                .find_handles
                .insert(handle, std::collections::VecDeque::new());
            return Ok(DispatchOutcome::ReturnedR0(handle));
        }
    }
    let (dir, mask) = split_search_pattern(&pattern);
    let mut matches = match ctx
        .kernel
        .vfs
        .find_directory_entries(&dir, |name| wildcard_match(&mask, name))
    {
        Ok(entries) => entries,
        Err(code) => {
            log::debug!("FindFirstFileW({pattern:?}) -> error {code} in {dir:?}");
            set_thread_error(ctx, code);
            return Ok(DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE));
        }
    };
    let Some(first) = matches.pop_front() else {
        set_thread_error(ctx, 2);
        log::debug!("FindFirstFileW({pattern:?}) -> INVALID_HANDLE_VALUE");
        return Ok(DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE));
    };
    write_find_data(ctx, out, &first)?;
    let handle = FIND_HANDLE_BASE.saturating_add(ctx.kernel.next_find_handle);
    ctx.kernel.next_find_handle = ctx.kernel.next_find_handle.wrapping_add(1);
    log::debug!(
        "FindFirstFileW({pattern:?}) -> 0x{handle:08x} first={:?} ({} more)",
        first.name,
        matches.len()
    );
    ctx.kernel.find_handles.insert(handle, matches);
    Ok(DispatchOutcome::ReturnedR0(handle))
}

/// `BOOL FindNextFileW(HANDLE hFindFile, LPWIN32_FIND_DATAW lpFindFileData)`
pub(super) fn find_next_file_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    if !ctx.kernel.find_handles.contains_key(&handle) {
        set_thread_error(ctx, 6);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !vfs_probe_output(ctx, out, FIND_DATA_BYTES as u32) {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let next = ctx
        .kernel
        .find_handles
        .get(&handle)
        .and_then(|entries| entries.front().cloned());
    match next {
        Some(entry) => {
            write_find_data(ctx, out, &entry)?;
            ctx.kernel
                .find_handles
                .get_mut(&handle)
                .unwrap()
                .pop_front();
            Ok(DispatchOutcome::ReturnedR0(1))
        }
        None => {
            set_thread_error(ctx, 18);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}

/// `BOOL FindClose(HANDLE hFindFile)`
pub(super) fn find_close(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    if ctx.kernel.find_handles.remove(&h).is_some() {
        Ok(DispatchOutcome::ReturnedR0(1))
    } else {
        set_thread_error(ctx, 6);
        Ok(DispatchOutcome::ReturnedR0(0))
    }
}

pub(super) fn find_first_change_notification_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let subtree = ctx.arg_u32(1)? != 0;
    let filter = ctx.arg_u32(2)?;
    let result = vfs_api_path(ctx, 0)?.and_then(|path| {
        if filter & 0x7fff_ffff == 0 {
            return Err(87);
        }
        if ctx.kernel.vfs.list_dir(&path).is_none() {
            return Err(3);
        }
        let handle = ctx.kernel.object_handles.reserve().ok_or(8u32)?;
        ctx.kernel
            .object_handles
            .bind(handle, HandleObject::Event(handle));
        ctx.kernel.events.insert(
            handle,
            pocket_kernel::EventObject {
                manual_reset: true,
                signalled: false,
            },
        );
        if let Err(e) = ctx.kernel.watch_directory(handle, &path, subtree, filter) {
            process_handles::close_owned_handle(ctx.kernel, handle);
            return Err(e);
        }
        Ok(handle)
    });
    Ok(DispatchOutcome::ReturnedR0(result.unwrap_or_else(|e| {
        set_thread_error(ctx, e);
        u32::MAX
    })))
}

/// A zero-length query reports the pending size without consuming records.
/// Only complete, DWORD-aligned FILE_NOTIFY_INFORMATION entries are returned.
pub(super) fn get_file_notification_info(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    let buffer = ctx.arg_u32(2)?;
    let capacity = ctx.arg_u32(3)?;
    let returned = ctx.arg_u32(4)?;
    let available = ctx.arg_u32(5)?;
    if flags != 0
        || (capacity != 0 && !crate::guest_memory::access(ctx, buffer, capacity, Prot::WRITE)?)
        || (returned != 0 && !crate::guest_memory::access(ctx, returned, 4, Prot::WRITE)?)
        || (available != 0 && !crate::guest_memory::access(ctx, available, 4, Prot::WRITE)?)
    {
        return vfs_api_bool(ctx, Err(ERROR_INVALID_PARAMETER));
    }
    let key = event_key(ctx.kernel, handle);
    let (data, remaining) = match ctx.kernel.read_directory_changes(key, capacity) {
        Ok(v) => v,
        Err(e) => return vfs_api_bool(ctx, Err(e)),
    };
    if returned != 0 {
        ctx.cpu
            .write_mem(returned, &(data.len() as u32).to_le_bytes())?;
    }
    if available != 0 {
        ctx.cpu.write_mem(available, &remaining.to_le_bytes())?;
    }
    if !data.is_empty() {
        ctx.cpu.write_mem(buffer, &data)?;
    }
    if remaining != 0 && buffer != 0 {
        if data.is_empty() {
            return vfs_api_bool(ctx, Err(122));
        }
        set_thread_error(ctx, 234);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn find_next_change_notification(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    reset_event(ctx)
}

pub(super) fn find_close_change_notification(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    close_handle(ctx)
}
