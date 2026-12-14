//! WinCE file APIs over the shared VFS, including device and console stream dispatch.

use super::*;

pub(super) fn get_store_information(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let info = ctx.arg_u32(0)?;
    if info == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if let Some(division) = &ctx.kernel.memory_division {
        let snapshot = division.snapshot();
        ctx.cpu.write_mem(
            info,
            &(snapshot.store_pages * division.page_size()).to_le_bytes(),
        )?;
        ctx.cpu.write_mem(
            info + 4,
            &(snapshot.store_free() * division.page_size()).to_le_bytes(),
        )?;
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    ctx.cpu
        .write_mem(info, &(64u32 * 1024 * 1024).to_le_bytes())?;
    ctx.cpu
        .write_mem(info + 4, &(48u32 * 1024 * 1024).to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn ce_get_volume_info(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const SIZE: u32 = 144;
    let level = ctx.arg_u32(1)?;
    let output = ctx.arg_u32(2)?;
    if level != 0 || !vfs_probe_output(ctx, output, SIZE) || ctx.cpu.read_u32_le(output)? != SIZE {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (name, attributes) =
        match vfs_api_path(ctx, 0)?.and_then(|path| ctx.kernel.vfs.volume_info(&path)) {
            Ok(info) => info,
            Err(error) => {
                set_thread_error(ctx, error);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        };
    let mut info = [0; SIZE as usize];
    info[..4].copy_from_slice(&SIZE.to_le_bytes());
    info[4..8].copy_from_slice(&attributes.to_le_bytes());
    info[12..16].copy_from_slice(&512u32.to_le_bytes());
    for (unit, bytes) in name
        .encode_utf16()
        .take(31)
        .zip(info[16..80].chunks_exact_mut(2))
    {
        bytes.copy_from_slice(&unit.to_le_bytes());
    }
    ctx.cpu.write_mem(output, &info)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn get_disk_free_space_ex_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let outputs = [ctx.arg_u32(1)?, ctx.arg_u32(2)?, ctx.arg_u32(3)?];
    let path = if ptr == 0 {
        Ok("\\".to_string())
    } else {
        vfs_api_path(ctx, 0)?
    };
    let result = path.and_then(|p| ctx.kernel.vfs.disk_space(&p));
    match result {
        Err(e) => {
            set_thread_error(ctx, e);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
        Ok((total, free)) => {
            for p in outputs {
                if p != 0 && !vfs_probe_output(ctx, p, 8) {
                    set_thread_error(ctx, 87);
                    return Ok(DispatchOutcome::ReturnedR0(0));
                }
            }
            for (p, n) in outputs.into_iter().zip([free, total, free]) {
                if p != 0 {
                    ctx.cpu.write_mem(p, &n.to_le_bytes())?;
                }
            }
            Ok(DispatchOutcome::ReturnedR0(1))
        }
    }
}

// ---------- file I/O ----------

/// `HANDLE CreateFileW(LPCWSTR name, DWORD access, DWORD share, ...,
///                     DWORD creation, DWORD flags, HANDLE template)`
///
/// Open modes, guest access and sharing are enforced by the shared VFS domain.
pub(super) fn create_file_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let flags = ctx.arg_u32(1)?;
    let share = ctx.arg_u32(2)?;
    let disposition = ctx.arg_u32(4)?;
    let attributes = ctx.arg_u32(5)?;
    let name = vfs_api_path(ctx, 0)?;
    let access = u32::from(flags & 0x80000000 != 0) | (u32::from(flags & 0x40000000 != 0) << 1);
    if name
        .as_ref()
        .is_ok_and(|name| name.trim_matches(['\\', '/']).eq_ignore_ascii_case("PAL1:"))
        && ctx.kernel.is_gizmondo()
    {
        return match ctx.kernel.vfs.open_pal(access, share, disposition) {
            Ok(handle) => Ok(DispatchOutcome::ReturnedR0(handle)),
            Err(error) => {
                set_thread_error(ctx, error);
                Ok(DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE))
            }
        };
    }
    if name
        .as_ref()
        .is_ok_and(|n| n.trim_matches(['\\', '/']).eq_ignore_ascii_case("COM8:"))
    {
        return crate::serial::open(ctx);
    }
    if let Ok(name) = &name {
        use pocket_kernel::vfs::AccelerometerStream;
        let name = name.trim_matches(['\\', '/']);
        let stream = if name.eq_ignore_ascii_case("SEN0:") {
            Some(AccelerometerStream::Sen0)
        } else if name.eq_ignore_ascii_case("ACC1:") {
            Some(AccelerometerStream::Acc1)
        } else {
            None
        };
        if let Some(stream) = stream {
            return Ok(crate::htcsensor::open_stream(ctx, disposition, stream));
        }
    }
    log::debug!("CreateFileW path={name:?} access={flags:#x} disposition={disposition}");
    let result = name.and_then(|name| {
        let file =
            ctx.kernel
                .vfs
                .open_file(&name, access, share, disposition, false, attributes)
.inspect_err(|error|crate::startup_trace::note(format_args!("CreateFileW {name:?} access={flags:#x} disposition={disposition} error={error}")))?;
        if matches!(disposition, 1 | 2 | 4 | 5)
            && ctx.kernel.object_handles.services.has_file_callback()
            && ctx
                .kernel
                .vfs
                .attributes(&name)
                .is_ok_and(|flags| flags & 0x10 == 0)
        {
            if !file.existed {
                crate::ce_file_changes::enqueue(ctx, 2, &name, None);
            } else if matches!(disposition, 2 | 5) {
                crate::ce_file_changes::enqueue(ctx, 0x2000, &name, None);
            }
        }
        Ok(file)
    });
    match result {
        Ok(r) => {
            if ctx.kernel.vfs.console_open(r.handle).is_some() {
                ctx.kernel.ensure_console_window()?;
            }
            if disposition == 2 || disposition == 4 {
                set_thread_error(ctx, if r.existed { 183 } else { 0 });
            }
            Ok(DispatchOutcome::ReturnedR0(r.handle))
        }
        Err(e) => {
            set_thread_error(ctx, e);
            Ok(DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE))
        }
    }
}

/// `BOOL ReadFile(HANDLE h, void* buf, DWORD count, DWORD* read,
///                LPOVERLAPPED ov)`
pub(super) fn read_file(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let serial_handle = ctx.arg_u32(0)?;
    if ctx.kernel.serial_ports.contains_key(&serial_handle) {
        return crate::serial::read(ctx);
    }
    let bt_handle = ctx.arg_u32(0)?;
    if ctx.kernel.vfs.pal_open(bt_handle).is_some() {
        return crate::pal::unsupported_stream(ctx);
    }
    if ctx.kernel.vfs.bluetooth_driver_open(bt_handle).is_some() {
        return crate::bluetooth::driver_unsupported_stream(ctx);
    }
    if ctx.kernel.vfs.vibration_open(bt_handle).is_some() {
        return crate::vibration::unsupported_stream(ctx);
    }
    if ctx.kernel.vfs.gps_open(bt_handle).is_some() {
        return crate::gps::read_file(ctx);
    }
    if ctx.kernel.vfs.bluetooth_open(bt_handle).is_some() {
        return crate::bluetooth::read_file(ctx);
    }
    let original = ctx.arg_u32(0)?;
    let handle = console::file_handle(ctx, original).unwrap_or(INVALID_HANDLE_VALUE);
    let buf_p = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    let out_read_p = ctx.arg_u32(3)?;
    if !console::stream_is_open(ctx.kernel, handle) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if (count != 0 && (!vfs_probe_output(ctx, buf_p, count)))
        || (out_read_p != 0 && !vfs_probe_output(ctx, out_read_p, 4))
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if count != 0 {
        if let Some(outcome) = console::wait_input(ctx, handle)? {
            return Ok(outcome);
        }
    }
    let mut buf = Vec::new();
    if buf.try_reserve_exact(count as usize).is_err() {
        set_thread_error(ctx, 8);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    buf.resize(count as usize, 0);
    let read = if ctx.kernel.vfs.console_open(handle).is_some() {
        console::read_bytes(ctx, handle, &mut buf)
    } else {
        ctx.kernel.vfs.read(handle, &mut buf)
    };
    let Some(n) = read else {
        set_thread_error(ctx, ctx.kernel.vfs.read_failure_error(handle));
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if buf_p != 0 && n > 0 {
        if ctx.cpu.write_mem(buf_p, &buf[..n]).is_err() {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    if out_read_p != 0 {
        if ctx
            .cpu
            .write_mem(out_read_p, &(n as u32).to_le_bytes())
            .is_err()
        {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn set_end_of_file(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if !ctx.kernel.vfs.is_open(handle) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !ctx.kernel.vfs.set_end_of_file(handle) {
        let error = ctx.kernel.vfs.write_failure_error(handle);
        set_thread_error(ctx, error);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL WriteFile(HANDLE h, const void* buf, DWORD count, DWORD* written, ...)`
pub(super) fn write_file(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let serial_handle = ctx.arg_u32(0)?;
    if ctx.kernel.serial_ports.contains_key(&serial_handle) {
        return crate::serial::write(ctx);
    }
    let driver_handle = ctx.arg_u32(0)?;
    if ctx.kernel.vfs.pal_open(driver_handle).is_some() {
        return crate::pal::unsupported_stream(ctx);
    }
    if ctx
        .kernel
        .vfs
        .bluetooth_driver_open(driver_handle)
        .is_some()
    {
        return crate::bluetooth::driver_unsupported_stream(ctx);
    }
    let bt_handle = ctx.arg_u32(0)?;
    if ctx.kernel.vfs.vibration_open(bt_handle).is_some() {
        return crate::vibration::unsupported_stream(ctx);
    }
    if ctx.kernel.vfs.gps_open(bt_handle).is_some() {
        return crate::gps::write_file(ctx);
    }
    if ctx.kernel.vfs.bluetooth_open(bt_handle).is_some() {
        return crate::bluetooth::write_file(ctx);
    }
    let original = ctx.arg_u32(0)?;
    let handle = console::file_handle(ctx, original).unwrap_or(INVALID_HANDLE_VALUE);
    let buf_p = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    let out_written_p = ctx.arg_u32(3)?;
    let mas_decoder = ctx.kernel.vfs.is_mp3_decoder(handle);
    if !mas_decoder && !console::stream_is_open(ctx.kernel, handle) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if (count != 0 && !crate::guest_memory::access(ctx, buf_p, count, Prot::READ)?)
        || (out_written_p != 0 && !crate::guest_memory::access(ctx, out_written_p, 4, Prot::WRITE)?)
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut bytes = Vec::new();
    if count != 0 {
        if bytes.try_reserve_exact(count as usize).is_err() {
            set_thread_error(ctx, 8); // ERROR_NOT_ENOUGH_MEMORY
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        bytes.resize(count as usize, 0);
        match ctx.cpu.read_mem_into(buf_p, &mut bytes) {
            Ok(()) => {}
            Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => return Err(error.into()),
            Err(_) => {
                set_thread_error(ctx, ERROR_INVALID_PARAMETER);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        }
    }
    let written = if mas_decoder {
        submit_mas_buffer(ctx, handle, &bytes);
        Some(bytes.len())
    } else if count == 0 {
        Some(0)
    } else if ctx.kernel.vfs.console_open(handle).is_some() {
        console::write_bytes(ctx, handle, &bytes)
    } else {
        ctx.kernel.vfs.write(handle, &bytes)
    };
    let Some(n) = written else {
        let error = ctx.kernel.vfs.write_failure_error(handle);
        set_thread_error(ctx, error);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if out_written_p != 0 {
        match ctx.cpu.write_mem(out_written_p, &(n as u32).to_le_bytes()) {
            Ok(()) => {}
            Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => return Err(error.into()),
            Err(_) => {
                set_thread_error(ctx, ERROR_INVALID_PARAMETER);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn flush_file_buffers(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let original = ctx.arg_u32(0)?;
    let handle = console::file_handle(ctx, original).unwrap_or(INVALID_HANDLE_VALUE);
    if !console::stream_is_open(ctx.kernel, handle) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let ok = ctx.kernel.vfs.flush(handle).is_ok();
    if !ok {
        set_thread_error(ctx, 29);
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(ok)))
}

/// `DWORD GetFileSize(HANDLE h, DWORD* high)`
pub(super) fn get_file_size(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let high_p = ctx.arg_u32(1)?;
    let Some(size) = ctx.kernel.vfs.size(handle) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    };
    if high_p != 0 {
        if !vfs_probe_output(ctx, high_p, 4) {
            set_thread_error(ctx, 87);
            return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
        }
        if ctx
            .cpu
            .write_mem(high_p, &((size >> 32) as u32).to_le_bytes())
            .is_err()
        {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(size as u32))
}

// Filesystem handlers preserve LastError on ordinary success and expose failures
// as WinCE return values, without leaking CPU memory errors into the run loop.
// Validate output permissions before consuming file bytes or changing its contents.
pub(super) fn vfs_probe_output(ctx: &mut CallCtx<'_>, ptr: u32, len: u32) -> bool {
    ptr != 0 && ctx.cpu.check_guest_access(ptr, len, Prot::WRITE).is_ok()
}

pub(super) fn vfs_api_path(
    ctx: &mut CallCtx<'_>,
    index: u8,
) -> Result<Result<String, u32>, KernelError> {
    let pointer = ctx.arg_u32(index)?;
    Ok(crate::guest_memory::text(ctx, pointer, 260)?
        .filter(|path| !path.is_empty())
        .ok_or(ERROR_INVALID_PARAMETER))
}

pub(super) fn vfs_api_bool(
    ctx: &mut CallCtx<'_>,
    result: Result<(), u32>,
) -> Result<DispatchOutcome, KernelError> {
    match result {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(e) => {
            set_thread_error(ctx, e);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}

pub(super) fn get_temp_path_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let capacity = ctx.arg_u32(0)?;
    let buffer = ctx.arg_u32(1)?;
    // The Pocket PC object store provisions this guest directory.
    const PATH: &str = r"\Temp\";
    let path: Vec<u16> = PATH.encode_utf16().chain(std::iter::once(0)).collect();
    let required = path.len() as u32;
    if capacity < required {
        return Ok(DispatchOutcome::ReturnedR0(required));
    }
    if buffer == 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.write_mem(buffer, &wide_to_bytes(&path))?;
    Ok(DispatchOutcome::ReturnedR0(required - 1))
}

pub(super) fn create_directory_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = vfs_api_path(ctx, 0)?.and_then(|p| {
        ctx.kernel.vfs.create_directory(&p)?;
        crate::ce_file_changes::enqueue(ctx, 8, &p, None);
        Ok(())
    });
    vfs_api_bool(ctx, result)
}

pub(super) fn delete_file_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = vfs_api_path(ctx, 0)?.and_then(|p| {
        ctx.kernel.vfs.delete(&p)?;
        crate::ce_file_changes::enqueue(ctx, 4, &p, None);
        Ok(())
    });
    vfs_api_bool(ctx, result)
}

pub(super) fn move_file_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let from = vfs_api_path(ctx, 0)?;
    let to = vfs_api_path(ctx, 1)?;
    let result = from.and_then(|from| {
        to.and_then(|to| {
            ctx.kernel.vfs.move_guest_file(&from, &to)?;
            if ctx.kernel.object_handles.services.has_file_callback() {
                let folder = ctx
                    .kernel
                    .vfs
                    .attributes(&to)
                    .is_ok_and(|flags| flags & 0x10 != 0);
                crate::ce_file_changes::enqueue(
                    ctx,
                    if folder { 0x20000 } else { 1 },
                    &from,
                    Some(&to),
                );
            }
            Ok(())
        })
    });
    vfs_api_bool(ctx, result)
}

pub(super) fn copy_file_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let fail_if_exists = ctx.arg_u32(2)? != 0;
    let from = vfs_api_path(ctx, 0)?;
    let to = vfs_api_path(ctx, 1)?;
    let result = from.and_then(|from| {
        to.and_then(|to| {
            let existed = ctx.kernel.object_handles.services.has_file_callback()
                && ctx.kernel.vfs.attributes(&to).is_ok();
            ctx.kernel.vfs.copy_file(&from, &to, fail_if_exists)?;
            crate::ce_file_changes::enqueue(ctx, if existed { 0x2000 } else { 2 }, &to, None);
            Ok(())
        })
    });
    vfs_api_bool(ctx, result)
}

pub(super) fn remove_directory_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = vfs_api_path(ctx, 0)?.and_then(|p| {
        ctx.kernel.vfs.remove_directory(&p)?;
        crate::ce_file_changes::enqueue(ctx, 16, &p, None);
        Ok(())
    });
    vfs_api_bool(ctx, result)
}

pub(super) fn get_file_attributes_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    match vfs_api_path(ctx, 0)?.and_then(|p| ctx.kernel.vfs.attributes(&p)) {
        Ok(a) => Ok(DispatchOutcome::ReturnedR0(a)),
        Err(e) => {
            set_thread_error(ctx, e);
            Ok(DispatchOutcome::ReturnedR0(u32::MAX))
        }
    }
}

/// GetFileExInfoStandard returns WIN32_FILE_ATTRIBUTE_DATA (36 bytes on CE).
pub(super) fn get_file_attributes_ex_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let level = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    if level != 0 || !vfs_probe_output(ctx, out, 36) {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let info = match vfs_api_path(ctx, 0)?.and_then(|path| ctx.kernel.vfs.file_information(&path)) {
        Ok(info) => info,
        Err(error) => {
            set_thread_error(ctx, error);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    let mut data = [0u8; 36];
    data[..4].copy_from_slice(&info.attributes.to_le_bytes());
    for (index, time) in info.times.iter().enumerate() {
        data[4 + index * 8..12 + index * 8].copy_from_slice(&time.to_le_bytes());
    }
    data[28..32].copy_from_slice(&((info.size >> 32) as u32).to_le_bytes());
    data[32..36].copy_from_slice(&(info.size as u32).to_le_bytes());
    if ctx.cpu.write_mem(out, &data).is_err() {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `DWORD SetFilePointer(HANDLE h, LONG distance, LONG* hi, DWORD whence)`
pub(super) fn set_file_pointer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::vfs::SeekKind;
    let handle = ctx.arg_u32(0)?;
    let distance = ctx.arg_u32(1)? as i32 as i64;
    let high = ctx.arg_u32(2)?;
    if high != 0
        && (!vfs_probe_output(ctx, high, 4)
            || ctx
                .cpu
                .read_mem(high, 4)
                .ok()
                .is_none_or(|b| b != [0, 0, 0, 0]))
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let whence = ctx.arg_u32(3)?;
    let kind = match whence {
        0 => SeekKind::Begin,
        1 => SeekKind::Current,
        2 => SeekKind::End,
        _ => {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
        }
    };
    if !ctx.kernel.vfs.is_open(handle) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let Some(pos) = ctx.kernel.vfs.seek(handle, distance, kind) else {
        set_thread_error(ctx, 131);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    };
    if high != 0 {
        ctx.cpu.write_mem(high, &0u32.to_le_bytes())?;
    }
    if pos == u32::MAX as u64 {
        set_thread_error(ctx, 0);
    }
    Ok(DispatchOutcome::ReturnedR0(pos.min(u32::MAX as u64) as u32))
}

pub(super) fn read_guest_file(ctx: &mut CallCtx<'_>, path: &str) -> Option<Vec<u8>> {
    ctx.kernel.vfs.read_file_bytes(path, 64 * 1024 * 1024).ok()
}

/// Read a guest file by path. Shared with `hss.dll`, which loads its
/// clips the same way `PlaySound` does.
pub(crate) fn read_guest_file_for(ctx: &mut CallCtx<'_>, path: &str) -> Option<Vec<u8>> {
    read_guest_file(ctx, path)
}

pub(super) fn set_file_attributes_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let flags = ctx.arg_u32(1)?;
    let result = vfs_api_path(ctx, 0)?.and_then(|p| ctx.kernel.vfs.set_attributes(&p, flags));
    vfs_api_bool(ctx, result)
}

pub(super) fn delete_and_rename_file(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    // CE's first argument is the old destination; the second is the new file.
    let destination = vfs_api_path(ctx, 0)?;
    let source = vfs_api_path(ctx, 1)?;
    let result = destination.and_then(|destination| {
        source.and_then(|source| ctx.kernel.vfs.replace_file(&destination, &source))
    });
    vfs_api_bool(ctx, result)
}
