//! WinCE kernel and device control dispatch, including driver-backed streams.

use super::*;

/// `BOOL DeviceIoControl(HANDLE h, DWORD code, void* in, DWORD in_len,
///                       void* out, DWORD out_len, DWORD* returned,
///                       OVERLAPPED* overlapped)`
///
/// Only volume handles are answered — see `Vfs::volume`. Ball Busters
/// opens `\SD Card\Vol:` during startup and polls it with two storage
/// IOCTLs; a `FALSE` from either one is how it decides the card was
/// ejected, and it then sits on its "SD card removed" screen forever
/// instead of booting. Everything else keeps falling through to the
/// unimplemented-call warning, which is where a real missing IOCTL
/// should show up.
/// MAS1 is a double-buffered stream. OEMINC.H / Examples/MASG return
/// an auto-reset event from START and signal it after each buffer swap.
/// Interstellar Flames 2 guards WaitForSingleObject with `handle != 0`;
/// returning zero bypassed its refill path entirely (0x3a5d4..0x3a5fc).
pub(super) fn service_mas_audio(kernel: &mut KernelState) {
    for handle in kernel.vfs.mp3_decoder_handles() {
        let cursor = kernel
            .audio
            .mas_playback_cursor(kernel.vfs.mp3_stream_key(handle));
        if let Some((callback, _completed)) = kernel.vfs.service_mp3_decoder(handle, cursor) {
            let key = callback;
            if let Some(mut event) = kernel.events.get_mut(&key) {
                event.signalled = true;
            }
        }
    }
}

pub(super) fn submit_mas_buffer(ctx: &mut CallCtx<'_>, handle: u32, data: &[u8]) {
    let _ = ctx.kernel.vfs.feed_mp3_decoder_data(handle, data);
    let mut end_cursor = ctx
        .kernel
        .audio
        .mas_written_samples(ctx.kernel.vfs.mp3_stream_key(handle));
    if let Some((sample_rate, channels, samples)) = ctx.kernel.vfs.take_mp3_decoder_pcm(handle) {
        let format = pocket_kernel::audio::GuestFormat {
            sample_rate,
            channels,
            bits_per_sample: 16,
        };
        end_cursor = ctx.kernel.audio.queue_mas_samples(
            ctx.kernel.vfs.mp3_stream_key(handle),
            format,
            &samples,
        );
        if ctx.kernel.vfs.mp3_decoder_paused(handle) {
            ctx.kernel
                .audio
                .pause_mas_stream(ctx.kernel.vfs.mp3_stream_key(handle), true);
        }
        // Unit tests drain the tap explicitly; never open real audio hardware.
        #[cfg(not(test))]
        ctx.kernel.audio.start();
    }
    ctx.kernel.vfs.queue_mp3_buffer(handle, end_cursor);
}

pub(super) fn write_ioctl_output(
    cpu: &mut dyn pocket_cpu::Cpu,
    address: u32,
    len: u32,
    prefix: &[u8],
) -> Result<(), KernelError> {
    if address == 0 || len == 0 {
        return Ok(());
    }
    debug_assert!(prefix.len() <= len as usize);
    cpu.prepare_guest_write(address, len)?;
    if !prefix.is_empty() {
        cpu.write_mem(address, prefix)?;
    }
    const ZEROES: [u8; 4096] = [0; 4096];
    let mut offset = prefix.len() as u32;
    while offset < len {
        let chunk = (len - offset).min(ZEROES.len() as u32);
        cpu.write_mem(address + offset, &ZEROES[..chunk as usize])?;
        offset += chunk;
    }
    Ok(())
}
fn storage_identification(serial: u32) -> Vec<u8> {
    let mfr = b"PocketHLE\0";
    let serial_text = format!("{serial}\0").into_bytes();
    let total = 16 + mfr.len() + serial_text.len();
    let mut reply = Vec::with_capacity(total);
    reply.extend_from_slice(&(total as u32).to_le_bytes());
    // `dwFlags` stays 0. Bit 0 is "manufacturer ID invalid" and bit 1
    // "serial number invalid"; Ball Busters tests bit 1 before it
    // trusts the offsets and gives up on the card when it is set.
    reply.extend_from_slice(&0u32.to_le_bytes());
    reply.extend_from_slice(&16u32.to_le_bytes());
    reply.extend_from_slice(&(16 + mfr.len() as u32).to_le_bytes());
    reply.extend_from_slice(mfr);
    reply.extend_from_slice(&serial_text);
    reply
}

fn control_decoder(
    ctx: &mut CallCtx<'_>,
    handle: u32,
    code: u32,
    in_len: u32,
    out_buf: u32,
    out_len: u32,
    returned_p: u32,
) -> Result<DispatchOutcome, KernelError> {
    const MASG_START: u32 = 0x001d_0ff0;
    const MASG_WRITE: u32 = 0x001d_0ff4;
    const MASG_STOP: u32 = 0x001d_0ff8;
    const MASG_PAUSE: u32 = 0x001d_1000;
    const MASG_RESUME: u32 = 0x001d_1008;
    const MASG_STATE: u32 = 0x001d_1010;
    const MASG_GET_POSITION: u32 = 0x001d_1018;
    const MASG_GET_VOLUME: u32 = 0x001d_1020;
    const MASG_SET_VOLUME: u32 = 0x001d_1028;
    const MASG_HAS_MP3: u32 = 0x001d_1030;
    let input_buf = ctx.arg_u32(2)?;
    service_mas_audio(ctx.kernel);
    let mut start_callback = 0;
    if code == MASG_START {
        // MAS_IOControl reads the HANDLE supplied in the output
        // buffer and MASG::Start retains it. It is an in/out parameter,
        // not a request to allocate a replacement notification event.
        let supplied_callback = if out_buf != 0 && out_len >= 4 {
            ctx.cpu.read_u32_le(out_buf)?
        } else {
            0
        };
        let old_callback = ctx.kernel.vfs.mp3_callback_event(handle);
        let callback =
            if supplied_callback != 0 && event_key(ctx.kernel, supplied_callback) != u32::MAX {
                supplied_callback
            } else if old_callback != 0 && ctx.kernel.events.contains_key(&old_callback) {
                if event_key(ctx.kernel, old_callback) == old_callback {
                    old_callback
                } else {
                    ctx.kernel
                        .object_handles
                        .duplicate(HandleObject::Event(old_callback))
                        .ok_or_else(|| KernelError::Loader("event handle space exhausted".into()))?
                }
            } else {
                let event_handle =
                    ctx.kernel.object_handles.reserve().ok_or_else(|| {
                        KernelError::Loader("event handle space exhausted".into())
                    })?;
                ctx.kernel
                    .object_handles
                    .bind(event_handle, HandleObject::Event(event_handle));
                event_handle
            };
        // Preserve the caller's event kind/state. Only the legacy
        // zero-handle compatibility path needs a new event object.
        let key = event_key(ctx.kernel, callback);
        ctx.kernel.events.insert_if_absent(
            key,
            pocket_kernel::EventObject {
                manual_reset: false,
                signalled: false,
            },
        );
        ctx.kernel
            .audio
            .stop_mas_stream(ctx.kernel.vfs.mp3_stream_key(handle));
        start_callback = callback;
        ctx.kernel.vfs.start_mp3_decoder(handle, key);
    }
    if (code == MASG_START || code == MASG_WRITE) && in_len > 0 {
        let data = ctx.cpu.read_mem(input_buf, in_len)?;
        submit_mas_buffer(ctx, handle, &data);
    } else if code == MASG_STOP {
        ctx.kernel.vfs.stop_mp3_decoder(handle);
        ctx.kernel
            .audio
            .stop_mas_stream(ctx.kernel.vfs.mp3_stream_key(handle));
        let callback = ctx.kernel.vfs.mp3_callback_event(handle);
        let key = callback;
        if let Some(mut event) = ctx.kernel.events.get_mut(&key) {
            event.signalled = true;
        }
    } else if code == MASG_PAUSE || code == MASG_RESUME {
        let paused = code == MASG_PAUSE;
        ctx.kernel.vfs.pause_mp3_decoder(handle, paused);
        ctx.kernel
            .audio
            .pause_mas_stream(ctx.kernel.vfs.mp3_stream_key(handle), paused);
    } else if code == MASG_SET_VOLUME && in_len >= 4 {
        let value =
            u32::from_le_bytes(ctx.cpu.read_mem(input_buf, 4)?.try_into().unwrap_or([0; 4]));
        ctx.kernel.vfs.set_mp3_decoder_volume(handle, value);
        ctx.kernel
            .audio
            .set_mas_volume(ctx.kernel.vfs.mp3_stream_key(handle), value);
    }
    // The Micronas capability query accepts the call but only writes
    // its DWORD when the output size is exactly four. In particular,
    // a caller's one-byte default must remain untouched.
    let writes_reply = code != MASG_HAS_MP3 || out_len == 4;
    if out_buf != 0 && out_len > 0 && writes_reply {
        let mut reply = ctx
            .kernel
            .vfs
            .mp3_decoder_reply(handle, code, out_len as usize);
        if code == MASG_START && out_len >= 4 {
            reply[..4].copy_from_slice(&start_callback.to_le_bytes());
        }
        ctx.cpu.write_mem(out_buf, &reply)?;
    }
    if returned_p != 0 {
        let returned = if matches!(
            code,
            MASG_START | MASG_STATE | MASG_GET_POSITION | MASG_GET_VOLUME
        ) {
            out_len.min(4)
        } else {
            0
        };
        ctx.cpu.write_mem(returned_p, &returned.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn device_io_control(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = console::control(ctx)? {
        return Ok(outcome);
    }
    /// `CTL_CODE(FILE_DEVICE_DISK, 0x709, METHOD_BUFFERED, FILE_READ_ACCESS)`
    const IOCTL_DISK_GET_STORAGEID: u32 = 0x0007_1c24;
    let handle = ctx.arg_u32(0)?;
    // CAMTEST probes a closed CAM1 handle after an unsupported IOCTL. Without
    // validation here, the generic fallback preserves ERROR_NOT_SUPPORTED (50)
    // instead of reporting ERROR_INVALID_HANDLE (6). Validate before reading
    // stack arguments or touching buffers; this also covers other VFS devices.
    if ctx.kernel.object_handles.is_closed(handle) || !ctx.kernel.vfs.is_handle(handle) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if let Some(open) = ctx.kernel.vfs.pal_open(handle) {
        return crate::pal::control(ctx, &open);
    }
    let code = ctx.arg_u32(1)?;
    let in_len = ctx.arg_u32(3)?;
    let out_buf = ctx.arg_u32(4)?;
    let out_len = ctx.arg_u32(5)?;
    let returned_p = ctx.arg_u32(6)?;

    if ctx.kernel.vfs.is_htc_sensor(handle) {
        return crate::htcsensor::stream_control(ctx);
    }
    if ctx.kernel.vfs.bluetooth_driver_open(handle).is_some() {
        return crate::bluetooth::driver_control(ctx);
    }
    if ctx.kernel.vfs.vibration_open(handle).is_some() {
        return crate::vibration::control(ctx);
    }
    if ctx.kernel.vfs.gps_open(handle).is_some() {
        return crate::gps::control(ctx);
    }
    if ctx.kernel.vfs.camera_open(handle).is_some() {
        return crate::camera::control(ctx);
    }
    if ctx.kernel.vfs.is_registration_service(handle) {
        write_ioctl_output(ctx.cpu, out_buf, out_len, &[])?;
        if returned_p != 0 {
            ctx.cpu.write_mem(returned_p, &0u32.to_le_bytes())?;
        }
        log::debug!(
            "DeviceIoControl(REG1: h=0x{handle:08x}, code=0x{code:08x}, in_len={in_len}, out_len={out_len}) -> TRUE"
        );
        return Ok(DispatchOutcome::ReturnedR0(1));
    }

    let Some(volume) = ctx.kernel.vfs.volume(handle) else {
        // MAS1 is the Gizmondo's hardware MP3 decoder. The official SDK
        // defines these as FILE_DEVICE_SOUND IOCTLs (0x1d), not as disk
        // controls. Decode the submitted chunks into the same PCM engine
        // used by waveOut so every frontend can play the card's music.
        if ctx.kernel.vfs.is_mp3_decoder(handle) {
            return control_decoder(ctx, handle, code, in_len, out_buf, out_len, returned_p);
        }
        log::debug!(
            "DeviceIoControl(h=0x{handle:08x}, code=0x{code:08x}, in_len={in_len}, \
             out_len={out_len}) -> FALSE (not a volume handle)"
        );
        return Ok(DispatchOutcome::ReturnedR0(0));
    };

    // `IOCTL_DISK_GET_STORAGEID` fills a `STORAGE_IDENTIFICATION`: a
    // four-DWORD header — size, flags, then *byte offsets from the start
    // of the header* to a manufacturer and a serial string — followed by
    // the strings themselves. Ball Busters reads its card's serial with
    // `strtoul((char *)id + id->dwSerialNumOffset, NULL, 10)`, so the
    // reply has to carry a real decimal string at a real offset;
    // answering with a zeroed buffer left the offset at 0 and parsed
    // serial 0, which the game read as an empty slot and showed
    // "SD card removed" for.
    if code == IOCTL_DISK_GET_STORAGEID {
        let prefix = volume.prefix.clone();
        // Gizmondo's writable SD-card overlay must not replace the imported
        // medium's identity: SDK SD protection still checks its original marker.
        // Keep the established PocketPC storage-ID path unchanged.
        let serial = if ctx.kernel.is_gizmondo() {
            ctx.kernel
                .vfs
                .volume_backing_serial(handle)
                .unwrap_or_else(|| volume.serial())
        } else {
            volume.serial()
        };
        let reply = storage_identification(serial);

        // The strings do not fit in the bare header, so the first call —
        // which is the only size a caller can guess — has to fail with
        // the required size in `dwSize` rather than truncate. Ball
        // Busters expects exactly that: it reallocates to `dwSize` and
        // asks again, and a truncated decimal serial would parse as a
        // different, wrong number.
        if (out_len as usize) < reply.len() {
            log::debug!(
                "DeviceIoControl(volume {prefix:?}, IOCTL_DISK_GET_STORAGEID, out_len={out_len}) \
                 -> FALSE (needs {} bytes)",
                reply.len()
            );
            if out_buf != 0 && out_len >= 4 {
                ctx.cpu
                    .write_mem(out_buf, &(reply.len() as u32).to_le_bytes())?;
            }
            if returned_p != 0 {
                ctx.cpu.write_mem(returned_p, &0u32.to_le_bytes())?;
            }
            // The required size remains in dwSize for the caller's retry.
            set_thread_error(ctx, 122); // ERROR_INSUFFICIENT_BUFFER
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        log::debug!(
            "DeviceIoControl(volume {prefix:?}, IOCTL_DISK_GET_STORAGEID, out_len={out_len}) \
             -> TRUE (serial {serial})"
        );
        write_ioctl_output(ctx.cpu, out_buf, out_len, &reply)?;
        if returned_p != 0 {
            ctx.cpu
                .write_mem(returned_p, &(reply.len() as u32).to_le_bytes())?;
        }
        return Ok(DispatchOutcome::ReturnedR0(1));
    }

    log::debug!(
        "DeviceIoControl(volume {:?}, code=0x{code:08x}, in_len={in_len}, out_buf=0x{out_buf:08x}, \
         out_len={out_len}) -> TRUE",
        volume.prefix
    );
    // The guest sized the buffer, so zero it and report it filled: a
    // query answered with success but stale stack contents is worse
    // than one answered with zeroes.
    write_ioctl_output(ctx.cpu, out_buf, out_len, &[])?;
    if returned_p != 0 {
        ctx.cpu.write_mem(returned_p, &out_len.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}
/// PROCESSOR_INFO: WORDs and UTF-16 arrays, DWORD-aligned tail (576 bytes).
fn ioctl_processor_information(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(profile) = ctx.kernel.pocketpc_processor else {
        return vfs_api_bool(ctx, Err(50));
    };
    if ctx.arg_u32(1)? != 0 || ctx.arg_u32(2)? != 0 {
        return vfs_api_bool(ctx, Err(87));
    }
    let out = ctx.arg_u32(3)?;
    let size = ctx.arg_u32(4)?;
    let returned = ctx.arg_u32(5)?;
    if returned != 0 && !vfs_probe_output(ctx, returned, 4) {
        return vfs_api_bool(ctx, Err(87));
    }
    if size < 576 {
        if returned != 0 {
            ctx.cpu.write_mem(returned, &576u32.to_le_bytes())?;
        }
        return vfs_api_bool(ctx, Err(122));
    }
    if out == 0 || !vfs_probe_output(ctx, out, 576) {
        return vfs_api_bool(ctx, Err(87));
    }
    let data = profile.encode(ctx.cpu.arch());
    ctx.cpu.write_mem(out, &data)?;
    if returned != 0 {
        ctx.cpu.write_mem(returned, &576u32.to_le_bytes())?;
    }
    vfs_api_bool(ctx, Ok(()))
}

pub(super) fn kernel_io_control(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if std::env::var_os("POCKETHLE_NE2000_PROBE").is_some() {
        match ctx.arg_u32(0)? {
            ne2000_probe::IOCTL_HAL_DDK_CALL => return ne2000_probe::translate_bus_address(ctx),
            ne2000_probe::IOCTL_HAL_REQUEST_SYSINTR => return ne2000_probe::request_sysintr(ctx),
            _ => {}
        }
    }
    const IOCTL_PROCESSOR_INFORMATION: u32 = 0x0101_0064;
    if ctx.arg_u32(0)? == IOCTL_PROCESSOR_INFORMATION {
        return ioctl_processor_information(ctx);
    }
    const IOCTL_HAL_GET_DEVICEID: u32 = 0x0101_0054;
    if ctx.arg_u32(0)? != IOCTL_HAL_GET_DEVICEID {
        return vfs_api_bool(ctx, Err(50)); // ERROR_NOT_SUPPORTED
    }
    if ctx.arg_u32(1)? != 0 || ctx.arg_u32(2)? != 0 {
        return vfs_api_bool(ctx, Err(87));
    }
    let out = ctx.arg_u32(3)?;
    let capacity = ctx.arg_u32(4)?;
    let returned = ctx.arg_u32(5)?;
    if out == 0 || (returned != 0 && !vfs_probe_output(ctx, returned, 4)) {
        return vfs_api_bool(ctx, Err(87));
    }
    if capacity < 4 {
        return vfs_api_bool(ctx, Err(122));
    }
    if !vfs_probe_output(ctx, out, 4) || ctx.cpu.check_guest_access(out, 4, Prot::READ).is_err() {
        return vfs_api_bool(ctx, Err(87));
    }
    let supplied_size = ctx.cpu.read_u32_le(out)?;
    let identity = match pocket_kernel::device_identity::DeviceIdentity::load_or_create(
        &mut ctx.kernel.registry,
    ) {
        Ok(id) => id,
        Err(e) => {
            log::warn!("Cannot obtain emulated device identity: {e}");
            return vfs_api_bool(ctx, Err(31));
        }
    };
    if supplied_size == 16 && identity.platform.len() == 16 {
        if capacity < 16 {
            return vfs_api_bool(ctx, Err(122));
        }
        if !vfs_probe_output(ctx, out, 16) {
            return vfs_api_bool(ctx, Err(87));
        }
        ctx.cpu.write_mem(out, &identity.platform)?;
        if returned != 0 {
            ctx.cpu.write_mem(returned, &16u32.to_le_bytes())?;
        }
        set_thread_error(ctx, 0);
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let data = match identity.encode() {
        Ok(data) => data,
        Err(_) => return vfs_api_bool(ctx, Err(31)),
    };
    let required = data.len() as u32;
    if supplied_size == 0 || (supplied_size == 20 && capacity == 20) {
        // The documented zero-size query updates dwSize, not lpBytesReturned.
        // Also accept a header-only DEVICE_ID probe used by CE applications;
        // preserve all payload bytes until they retry with an allocated buffer.
        ctx.cpu.write_mem(out, &required.to_le_bytes())?;
        return vfs_api_bool(ctx, Err(122));
    }
    if capacity < required {
        return vfs_api_bool(ctx, Err(122));
    }
    if supplied_size < required {
        ctx.cpu.write_mem(out, &required.to_le_bytes())?;
        return vfs_api_bool(ctx, Err(122));
    }
    if !vfs_probe_output(ctx, out, required) {
        return vfs_api_bool(ctx, Err(87));
    }
    ctx.cpu.write_mem(out, &data)?;
    if returned != 0 {
        ctx.cpu.write_mem(returned, &required.to_le_bytes())?;
    }
    // Do not leave the size probe's insufficient-buffer status after success.
    set_thread_error(ctx, 0);
    Ok(DispatchOutcome::ReturnedR0(1))
}

#[cfg(test)]
mod storage_tests {
    use super::*;
    #[test]
    fn storage_strings_are_addressed_relative_to_the_header() {
        for serial in [0, 1, 1234567, u32::MAX] {
            let reply = storage_identification(serial);
            let word =
                |offset| u32::from_le_bytes(reply[offset..offset + 4].try_into().unwrap()) as usize;
            assert_eq!(word(0), reply.len());
            assert_eq!(word(4), 0);
            assert_eq!(&reply[word(8)..word(12)], b"PocketHLE\0");
            assert_eq!(&reply[word(12)..], format!("{serial}\0").as_bytes());
        }
    }
}
