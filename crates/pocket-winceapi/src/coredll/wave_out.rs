//! WinCE wave output exports, guest buffer retirement and callbacks.
use super::{event_key, mixer, service_mas_audio, zero_returning};
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Prot};
use pocket_kernel::{DispatchOutcome, KernelError, KernelState, WaveCallbackKind};
use std::collections::VecDeque;

pub(super) fn register(d: &mut WinCeDispatcher, dll: &str) {
    // Real-time audio backend (cpal). When the host has no output
    // device or the `audio-cpal` feature is disabled these silently
    // act as no-ops, so games keep running. Otherwise PCM samples
    // submitted via `waveOutWrite` actually reach the speaker.
    d.register_handler(dll, "waveOutGetVolume", wave_out_get_volume);
    d.register_handler(dll, "waveOutSetVolume", wave_out_set_volume);
    d.register_handler(dll, "waveOutOpen", wave_out_open);
    d.register_handler(dll, "waveOutClose", wave_out_close);
    mixer::register(d, dll);
    d.register_handler(dll, "waveOutWrite", wave_out_write);
    d.register_handler(dll, "waveOutReset", wave_out_reset);
    d.register_handler(dll, "waveOutBreakLoop", wave_out_break_loop);
    d.register_handler(dll, "waveOutPause", wave_out_pause);
    d.register_handler(dll, "waveOutRestart", wave_out_restart);
    d.register_handler(dll, "waveOutPrepareHeader", wave_out_prepare_header);
    d.register_handler(dll, "waveOutUnprepareHeader", wave_out_unprepare_header);
    d.register_handler(dll, "waveOutGetNumDevs", wave_out_get_num_devs);
    d.register_handler(dll, "waveOutGetDevCaps", wave_out_get_dev_caps);
    d.register_handler(dll, "waveOutGetDevCapsW", wave_out_get_dev_caps);
    d.register_handler(dll, "waveOutGetPosition", wave_out_get_position);
    d.register_handler(dll, "waveOutGetPlaybackRate", wave_out_get_playback_rate);
    d.register_handler(dll, "waveOutSetPlaybackRate", wave_out_set_playback_rate);
    d.register_handler(dll, "waveOutGetID", wave_out_get_id);
    d.register_constant(dll, "waveOutMessage", 0, zero_returning);
}

// ---------- Audio: waveOut* ---------------------------------------
//
// `waveOutOpen`/`waveOutWrite`/`waveOutClose` are the legacy Win32
// MM API the Pocket PC ships. Callbacks come in through a small
// number of formats — we only support PCM (`wFormatTag == 1`),
// which covers every Pocket PC game we've seen. Everything else is
// reported as success so the game proceeds; the audio just stays
// silent for the unsupported chunk.

#[cfg(test)]
pub(super) const FAKE_HWAVEOUT: u32 = 0xDEAD_4001;
const FIRST_HWAVEOUT: u32 = 0xDEAD_4100;
const MMSYSERR_NOERROR: u32 = 0;

/// `WAVEHDR.dwFlags` bits we care about.
pub(super) const WHDR_DONE: u32 = 0x1;
pub(super) const WHDR_INQUEUE: u32 = 0x10;
const WHDR_BEGINLOOP: u32 = 0x4;
const WHDR_ENDLOOP: u32 = 0x8;
pub(super) const WAVERR_STILLPLAYING: u32 = 33;
/// `MM_WOM_DONE` — "a wave-out buffer finished playing", posted to a
/// window or thread queue depending on how `waveOutOpen` was called.
pub(super) const MM_WOM_OPEN: u32 = 0x3BB;
pub(super) const MM_WOM_CLOSE: u32 = 0x3BC;
pub(super) const MM_WOM_DONE: u32 = 0x3BD;
/// Guest stack we reserve to call `waveOutProc`: four bytes for
/// `dwParam2`, which is the one argument AAPCS passes on the stack, and
/// four more to keep SP 8-byte aligned.
pub(super) const WAVE_PROC_STACK_BYTES: u32 = 8;

/// If a `CALLBACK_FUNCTION` notification is due, redirect the CPU into
/// the guest's `waveOutProc` and arrange for it to land back in
/// `thunk_va` when it returns.
///
/// `waveOutProc(HWAVEOUT hwo, UINT uMsg, DWORD_PTR dwInstance,
/// DWORD_PTR dwParam1, DWORD_PTR dwParam2)` takes five arguments, so
/// the fifth goes on the guest stack per AAPCS. The interrupted call's
/// R0..R3 / LR / SP are stashed in [`pocket_kernel::GuestCallFrame`] and restored
/// on re-entry, which makes the detour invisible to the caller.
pub(super) fn wave_out_enter_callback(
    ctx: &mut CallCtx<'_>,
    thunk_va: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if let Some((thread, return_thunk, frame)) = ctx.kernel.wave_out.function_frame {
        // SP comparisons are only meaningful within the interrupted thread.
        // A different runnable thread may call Sleep or pump messages while
        // this callback is parked; its registers must remain untouched.
        if thread != ctx.kernel.current_thread || return_thunk != thunk_va {
            return Ok(None);
        }
        // Zuma's `waveOutProc` calls `Sleep(0)` before it acknowledges a
        // stop request, and `sleep` is one of the handlers that delivers
        // these callbacks — so a re-entry is not proof the callback
        // returned. Use the same test as `create_window_ex_w`: a nested
        // call runs on a deeper stack, and only SP back at its saved
        // value (less the stack argument we reserved) means
        // `waveOutProc` has actually popped its frame. Restoring on a
        // nested call would move SP out from under the running callback.
        if ctx.cpu.read_reg(ArmReg::Sp)? < frame.sp.wrapping_sub(WAVE_PROC_STACK_BYTES) {
            return Ok(None);
        }
        // `waveOutProc` just returned — undo the detour.
        ctx.kernel.wave_out.function_frame = None;
        ctx.cpu.write_reg(ArmReg::Sp, frame.sp)?;
        ctx.cpu.write_reg(ArmReg::R0, frame.args[0])?;
        ctx.cpu.write_reg(ArmReg::R1, frame.args[1])?;
        ctx.cpu.write_reg(ArmReg::R2, frame.args[2])?;
        ctx.cpu.write_reg(ArmReg::R3, frame.args[3])?;
        ctx.cpu.write_reg(ArmReg::Lr, frame.lr)?;
        return Ok(None);
    }
    let Some((callback_handle, message, param1, param2)) =
        ctx.kernel.wave_out.function_done.pop_front()
    else {
        return Ok(None);
    };
    let Some(device) = ctx
        .kernel
        .wave_out
        .devices
        .get(&callback_handle)
        .copied()
        .or_else(|| crate::wavein::callback_device(callback_handle, message))
    else {
        return Ok(None);
    };
    let proc_va = device.callback_target;
    if proc_va == 0 {
        return Ok(None);
    }
    let args = [
        ctx.cpu.read_reg(ArmReg::R0)?,
        ctx.cpu.read_reg(ArmReg::R1)?,
        ctx.cpu.read_reg(ArmReg::R2)?,
        ctx.cpu.read_reg(ArmReg::R3)?,
    ];
    let lr = ctx.cpu.read_reg(ArmReg::Lr)?;
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let new_sp = sp.wrapping_sub(WAVE_PROC_STACK_BYTES);
    ctx.cpu.write_mem(new_sp, &param2.to_le_bytes())?;
    ctx.cpu.write_reg(ArmReg::Sp, new_sp)?;
    ctx.cpu.write_reg(ArmReg::R0, callback_handle)?;
    ctx.cpu.write_reg(ArmReg::R1, message)?;
    ctx.cpu.write_reg(ArmReg::R2, device.instance)?;
    ctx.cpu.write_reg(ArmReg::R3, param1)?;
    ctx.cpu.write_reg(ArmReg::Lr, thunk_va)?;
    ctx.kernel.wave_out.function_frame = Some((
        ctx.kernel.current_thread,
        thunk_va,
        pocket_kernel::GuestCallFrame { args, lr, sp },
    ));
    log::trace!(
        "waveOutProc(0x{proc_va:08x}) h=0x{callback_handle:08x} msg=0x{message:04x} param1=0x{param1:08x}"
    );
    Ok(Some(DispatchOutcome::JumpTo(proc_va)))
}

/// `MMRESULT waveOutGetNumDevs(void)` — number of host wave-out
/// devices. We always claim one so games that probe before opening
/// don't fall back to a "no audio" code path.
fn wave_out_get_num_devs(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn wave_out_get_dev_caps(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let caps = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    if caps != 0 && size != 0 {
        let mut buf = vec![0u8; (size as usize).min(84)];
        let name: Vec<u16> = "PocketHLE Wave Output".encode_utf16().collect();
        for (index, ch) in name.into_iter().take(31).enumerate() {
            let offset = 8 + index * 2;
            if offset + 2 <= buf.len() {
                buf[offset..offset + 2].copy_from_slice(&ch.to_le_bytes());
            }
        }
        if buf.len() >= 76 {
            // PCM 8/16-bit, mono/stereo at 11.025, 22.05 and 44.1 kHz.
            // All twelve standard formats are handled by the wave mixer.
            buf[72..76].copy_from_slice(&0x0fffu32.to_le_bytes());
        }
        if buf.len() >= 78 {
            buf[76..78].copy_from_slice(&2u16.to_le_bytes());
        }
        if buf.len() >= 84 {
            // WAVECAPS_PLAYBACKRATE | WAVECAPS_VOLUME | WAVECAPS_LRVOLUME
            buf[80..84].copy_from_slice(&14u32.to_le_bytes());
        }
        ctx.cpu.write_mem(caps, &buf)?;
    }
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

fn wave_out_get_playback_rate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let Some(rate) = ctx.kernel.audio.wave_playback_rate(handle) else {
        return Ok(DispatchOutcome::ReturnedR0(5)); // MMSYSERR_INVALHANDLE
    };
    if output == 0 || ctx.cpu.check_guest_access(output, 4, Prot::WRITE).is_err() {
        return Ok(DispatchOutcome::ReturnedR0(11)); // MMSYSERR_INVALPARAM
    }
    ctx.cpu.write_mem(output, &rate.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

fn wave_out_set_playback_rate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let rate = ctx.arg_u32(1)?;
    if (rate as i32) <= 0 {
        return Ok(DispatchOutcome::ReturnedR0(11)); // MMSYSERR_INVALPARAM
    }
    if !ctx.kernel.audio.set_wave_playback_rate(handle, rate) {
        return Ok(DispatchOutcome::ReturnedR0(5)); // MMSYSERR_INVALHANDLE
    }
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// Device ID 0 selects the shared output; an open handle selects one stream.
fn wave_out_get_volume(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let Some(volume) = ctx.kernel.audio.wave_volume(handle) else {
        return Ok(DispatchOutcome::ReturnedR0(5)); // MMSYSERR_INVALHANDLE
    };
    if out == 0 {
        return Ok(DispatchOutcome::ReturnedR0(11)); // MMSYSERR_INVALPARAM
    }
    ctx.cpu.write_mem(out, &volume.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

fn wave_out_set_volume(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let volume = ctx.arg_u32(1)?;
    let applied = ctx.kernel.audio.set_wave_volume(handle, volume);
    log::debug!("waveOutSetVolume(0x{handle:08x}, 0x{volume:08x}) applied={applied}");
    Ok(DispatchOutcome::ReturnedR0(if applied {
        MMSYSERR_NOERROR
    } else {
        5
    }))
}

pub(super) fn wave_out_notify(
    ctx: &mut CallCtx<'_>,
    handle: u32,
    message: u32,
    param1: u32,
    param2: u32,
) {
    let Some(device) = ctx.kernel.wave_out.devices.get(&handle).copied() else {
        return;
    };
    match device.callback_kind {
        WaveCallbackKind::Window => {
            ctx.kernel
                .posted_messages
                .push_back((device.callback_target, message, handle, param1));
        }
        WaveCallbackKind::Thread => {
            if let Some(thread) = ctx
                .kernel
                .threads
                .iter_mut()
                .find(|thread| thread.id == device.callback_target && !thread.finished)
            {
                if thread.messages.len() < 256 {
                    thread.messages.push_back((message, handle, param1));
                }
            } else if ctx.kernel.posted_messages.len() < 256 {
                ctx.kernel
                    .posted_messages
                    .push_back((0, message, handle, param1));
            }
        }
        WaveCallbackKind::Function => {
            ctx.kernel
                .wave_out
                .function_done
                .push_back((handle, message, param1, param2));
        }
        WaveCallbackKind::Event => {
            // CE signals this event only when buffers are returned. OPEN and
            // CLOSE are notifications for function/window/thread callbacks,
            // not evidence that a queued header is available for reuse.
            if message == MM_WOM_DONE {
                let key = event_key(ctx.kernel, device.callback_target);
                if let Some(mut event) = ctx.kernel.events.get_mut(&key) {
                    if !event.manual_reset && event.signalled {
                        // The host may return several headers in one audio
                        // block. Deliver their notifications separately so a
                        // mixer waiting once per header can refill them all.
                        ctx.kernel.wave_out.event_done.push_back(handle);
                    } else {
                        event.signalled = true;
                    }
                }
            }
        }
        WaveCallbackKind::None => {}
    }
}

/// `MMRESULT waveOutOpen(LPHWAVEOUT phwo, UINT uDeviceID,
///                       LPCWAVEFORMATEX pwfx, DWORD_PTR dwCallback,
///                       DWORD_PTR dwInstance, DWORD fdwOpen)`
///
/// Reads the requested format from `pwfx`, snapshots it for the
/// audio engine, and opens the host audio device. Stores the fake
/// handle into `*phwo` if the caller asked for it, then returns
/// MMSYSERR_NOERROR. The caller's `WAVE_FORMAT_QUERY` flag (`0x1`)
/// asks us to *check* whether the format is supported without
/// opening — we report success either way.
pub(super) fn wave_out_open(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let phwo = ctx.arg_u32(0)?;
    let _device_id = ctx.arg_u32(1)?;
    let pwfx = ctx.arg_u32(2)?;
    let callback = ctx.arg_u32(3)?;
    let instance = ctx.arg_u32(4)?;
    let flags = ctx.arg_u32(5)?;

    let fmt = if pwfx != 0 {
        let hdr = ctx.cpu.read_mem(pwfx, 18)?;
        let format_tag = u16::from_le_bytes([hdr[0], hdr[1]]);
        let channels = u16::from_le_bytes([hdr[2], hdr[3]]);
        let sample_rate = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let bits = u16::from_le_bytes([hdr[14], hdr[15]]);
        let fmt = pocket_kernel::audio::GuestFormat {
            sample_rate: sample_rate.max(1),
            channels: channels.max(1),
            bits_per_sample: bits.max(8),
        };
        log::debug!("waveOutOpen tag={format_tag} {sample_rate} Hz / {channels} ch / {bits}-bit, flags=0x{flags:08x}");
        fmt
    } else {
        ctx.kernel.wave_out_format
    };

    if flags & 0x1 != 0 {
        return Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR));
    }

    // Queries check the format even when the explicit compatibility budget is
    // exhausted. Reject before allocating a handle, touching *phwo, opening a
    // mixer stream or publishing WOM_OPEN. The default remains unbounded.
    if ctx
        .kernel
        .wave_out
        .open_handle_limit
        .is_some_and(|limit| ctx.kernel.wave_out.devices.len() >= limit)
    {
        return Ok(DispatchOutcome::ReturnedR0(4)); // MMSYSERR_ALLOCATED
    }
    let kind = match flags & 0x0007_0000 {
        0x0001_0000 => WaveCallbackKind::Window,
        0x0002_0000 => WaveCallbackKind::Thread,
        0x0003_0000 => WaveCallbackKind::Function,
        0x0005_0000 => WaveCallbackKind::Event,
        _ => WaveCallbackKind::None,
    };
    let handle = if ctx.kernel.wave_out.next_handle < FIRST_HWAVEOUT {
        FIRST_HWAVEOUT
    } else {
        ctx.kernel.wave_out.next_handle
    };
    ctx.kernel.wave_out.next_handle = handle.wrapping_add(1).max(FIRST_HWAVEOUT);
    ctx.kernel.wave_out.devices.insert(
        handle,
        pocket_kernel::WaveOutDevice {
            callback_kind: kind,
            callback_target: callback,
            instance,
            owner_thread: ctx.kernel.current_thread,
            format: fmt,
            paused: false,
        },
    );
    ctx.kernel.wave_out.handle = handle;
    ctx.kernel.wave_out.callback_kind = kind;
    ctx.kernel.wave_out.callback_target = callback;
    ctx.kernel.wave_out.instance = instance;
    ctx.kernel.wave_out.owner_thread = ctx.kernel.current_thread;
    ctx.kernel.wave_out_format = fmt;
    ctx.kernel.audio.start();
    ctx.kernel.audio.open_wave_stream(handle, fmt);
    if phwo != 0 {
        ctx.cpu.write_mem(phwo, &handle.to_le_bytes())?;
    }
    wave_out_notify(ctx, handle, MM_WOM_OPEN, 0, 0);
    log::debug!(
        "waveOutOpen -> 0x{handle:08x} ({:?}), open={}",
        kind,
        ctx.kernel.wave_out.devices.len()
    );
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// `MMRESULT waveOutClose(HWAVEOUT)` — stop the host stream and
/// flush any remaining samples.
pub(super) fn wave_out_close(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    ctx.kernel.wave_out.live_loops.remove(&h);
    ctx.kernel.wave_out.loop_pcm_bytes.remove(&h);
    retire_wave_buffers_for(ctx, h)?;
    ctx.kernel.audio.close_wave_stream(h);
    wave_out_notify(ctx, h, MM_WOM_CLOSE, 0, 0);
    ctx.kernel.wave_out.devices.remove(&h);
    ctx.kernel.wave_out.event_done.retain(|handle| *handle != h);
    if ctx.kernel.wave_out.devices.is_empty() {
        ctx.kernel.audio.flush_wave_out();
    }
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// Finish the current repetition without discarding queued audio or reporting
/// its WAVEHDR complete before the playback cursor actually reaches its end.
pub(super) fn wave_out_break_loop(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if !ctx.kernel.wave_out.devices.contains_key(&handle) {
        return Ok(DispatchOutcome::ReturnedR0(5)); // MMSYSERR_INVALHANDLE
    }
    if let Some(source) = ctx.kernel.wave_out.live_loops.get(&handle) {
        if source.hdr != 0 {
            let flags = ctx.cpu.read_u32_le(source.hdr + 16)?;
            // A shared backing for ordinary headers is not a WinMM loop.
            if flags & (WHDR_BEGINLOOP | WHDR_ENDLOOP) != (WHDR_BEGINLOOP | WHDR_ENDLOOP) {
                return Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR));
            }
        }
    }
    if let Some((old_end, new_end)) = ctx.kernel.audio.break_wave_loop(handle) {
        let removed = old_end - new_end;
        for pending in &mut ctx.kernel.wave_out.pending {
            if pending.handle == handle && pending.end_cursor >= old_end {
                pending.end_cursor -= removed;
            }
        }
    }
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// `MMRESULT waveOutReset(HWAVEOUT)` — discard any queued samples.
pub(super) fn wave_out_reset(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    ctx.kernel.wave_out.live_loops.remove(&h);
    ctx.kernel.wave_out.loop_pcm_bytes.remove(&h);
    ctx.kernel.audio.reset_wave_stream(h);
    if let Some(d) = ctx.kernel.wave_out.devices.get_mut(&h) {
        d.paused = false;
    }
    // MSDN: reset only this HWAVEOUT and report its queued buffers done.
    retire_wave_buffers_for(ctx, h)?;
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// `MMRESULT waveOutPause(HWAVEOUT)` — stop advancing the playback
/// cursor. Buffers stay queued; nothing is reported as finished until
/// `waveOutRestart`.
fn wave_out_pause(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    if let Some(d) = ctx.kernel.wave_out.devices.get_mut(&h) {
        d.paused = true;
    }
    ctx.kernel.audio.pause_wave_stream(h, true);
    log::debug!("waveOutPause");
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// `MMRESULT waveOutRestart(HWAVEOUT)` — resume after a pause.
fn wave_out_restart(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    if let Some(d) = ctx.kernel.wave_out.devices.get_mut(&h) {
        d.paused = false;
    }
    ctx.kernel.audio.pause_wave_stream(h, false);
    log::debug!("waveOutRestart");
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// `MMRESULT waveOutGetPosition(HWAVEOUT, LPMMTIME pmmt, UINT cbmmt)`
///
/// `MMTIME` is `{ UINT wType; union { DWORD ms; DWORD sample;
/// DWORD cb; ... } u; }`. Games use it to pace streaming, so report
/// the real playback cursor instead of a constant zero. If we cannot
/// honour the requested unit we answer in bytes and say so in
/// `wType`, which is what the API expects.
pub(super) fn wave_out_get_position(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    service_wave_out(ctx)?;
    let h = ctx.arg_u32(0)?;

    let pmmt = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    if pmmt == 0 || size < 8 {
        return Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR));
    }
    let want = u32::from_le_bytes(ctx.cpu.read_mem(pmmt, 4)?.try_into().unwrap_or([0; 4]));
    let fmt = ctx
        .kernel
        .wave_out
        .devices
        .get(&h)
        .map(|d| d.format)
        .unwrap_or(ctx.kernel.wave_out_format);
    let channels = u64::from(fmt.channels.max(1));
    let rate = u64::from(fmt.sample_rate.max(1));
    let played = ctx.kernel.audio.wave_playback_cursor(h);
    // TIME_MS = 1, TIME_SAMPLES = 2, TIME_BYTES = 4.
    let (ty, value) = match want {
        1 => (1u32, played.saturating_mul(1000) / (rate * channels)),
        2 => (2u32, played / channels),
        _ => (
            4u32,
            played.saturating_mul(u64::from(fmt.bits_per_sample.max(8)) / 8),
        ),
    };
    ctx.cpu.write_mem(pmmt, &ty.to_le_bytes())?;
    ctx.cpu.write_mem(pmmt + 4, &(value as u32).to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// `MMRESULT waveOutPrepareHeader(HWAVEOUT, LPWAVEHDR, UINT cbwh)`.
/// Real implementations would page-lock the buffer; we just clear
/// the WHDR_DONE flag so the guest's `dwFlags` ends up `WHDR_PREPARED`
/// (`0x2`).
fn wave_out_prepare_header(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let _h = ctx.arg_u32(0)?;
    let p_hdr = ctx.arg_u32(1)?;
    let _cb = ctx.arg_u32(2)?;
    if p_hdr != 0 {
        // WAVEHDR.dwFlags is at offset 16. Set WHDR_PREPARED (0x2).
        let cur = ctx.cpu.read_mem(p_hdr + 16, 4)?;
        let mut flags = u32::from_le_bytes([cur[0], cur[1], cur[2], cur[3]]);
        flags = (flags & !0x1) | 0x2;
        ctx.cpu.write_mem(p_hdr + 16, &flags.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// `MMRESULT waveOutUnprepareHeader(HWAVEOUT, LPWAVEHDR, UINT)` —
/// clear WHDR_PREPARED.
pub(super) fn wave_out_unprepare_header(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let _h = ctx.arg_u32(0)?;
    let p_hdr = ctx.arg_u32(1)?;
    let _cb = ctx.arg_u32(2)?;
    if p_hdr != 0 {
        let cur = ctx.cpu.read_mem(p_hdr + 16, 4)?;
        let mut flags = u32::from_le_bytes([cur[0], cur[1], cur[2], cur[3]]);
        if flags & WHDR_INQUEUE != 0 {
            return Ok(DispatchOutcome::ReturnedR0(WAVERR_STILLPLAYING));
        }
        flags &= !0x2;
        ctx.cpu.write_mem(p_hdr + 16, &flags.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

fn wave_pcm_samples(bytes: &[u8], bits: u16) -> Vec<i16> {
    match bits {
        16 => bytes
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect(),
        8 => bytes.iter().map(|&b| ((b as i16) - 128) << 8).collect(),
        _ => Vec::new(),
    }
}

/// Copy live mixer memory only on the emulator thread. cpal/Android render
/// host-owned PCM and never touch Cpu or guest pointers from their threads.
pub(crate) fn refresh_wave_loops(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    let wave = &mut ctx.kernel.wave_out;
    for (&handle, source) in &wave.live_loops {
        let Some(device) = wave.devices.get(&handle) else {
            continue;
        };
        let bits = device.format.bits_per_sample;
        wave.loop_pcm_readback.resize(source.bytes as usize, 0);
        ctx.cpu
            .read_mem_into(source.data, &mut wave.loop_pcm_readback)?;
        let previous = wave.loop_pcm_bytes.entry(handle).or_default();
        // Still inspect every byte on every poll: mixers can overwrite DMA
        // rings without another waveOut call (including silence to stop a SFX).
        // Only decoding/replacing identical host PCM is redundant.
        if *previous != wave.loop_pcm_readback {
            let samples = wave_pcm_samples(&wave.loop_pcm_readback, bits);
            ctx.kernel.audio.update_wave_loop(handle, samples);
            std::mem::swap(previous, &mut wave.loop_pcm_readback);
        }
    }
    Ok(())
}

/// `MMRESULT waveOutWrite(HWAVEOUT, LPWAVEHDR, UINT cbwh)`. Reads
/// the PCM payload from `lpData` / `dwBufferLength` and pushes it
/// into [`pocket_kernel::audio::AudioEngine`] in i16 samples. The header's
/// `WHDR_DONE` (`0x1`) flag is set when this handle finishes playback
/// (or is reset), and its requested callback is delivered.
pub(super) fn wave_out_write(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let p_hdr = ctx.arg_u32(1)?;
    let cb = ctx.arg_u32(2)?;
    if p_hdr == 0 {
        return Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR));
    }
    // WAVEHDR layout (Win32):
    //   +0   LPSTR  lpData
    //   +4   DWORD  dwBufferLength
    //   +8   DWORD  dwBytesRecorded
    //   +12  DWORD_PTR dwUser
    //   +16  DWORD  dwFlags
    let hdr = ctx.cpu.read_mem(p_hdr, 20)?;
    let p_data = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let n_bytes = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let mut flags = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
    if flags & WHDR_INQUEUE != 0 {
        return Ok(DispatchOutcome::ReturnedR0(WAVERR_STILLPLAYING));
    }
    let looped = flags & (WHDR_BEGINLOOP | WHDR_ENDLOOP) == (WHDR_BEGINLOOP | WHDR_ENDLOOP);
    let repeats = if looped && cb >= 24 {
        u32::from_le_bytes(
            ctx.cpu
                .read_mem(p_hdr + 20, 4)?
                .try_into()
                .unwrap_or([0; 4]),
        )
        .max(1)
    } else {
        1
    };
    if p_data != 0 && n_bytes > 0 {
        let bytes = ctx.cpu.read_mem(p_data, n_bytes)?;
        let fmt = ctx
            .kernel
            .wave_out
            .devices
            .get(&h)
            .map(|d| d.format)
            .unwrap_or(ctx.kernel.wave_out_format);
        let samples = wave_pcm_samples(&bytes, fmt.bits_per_sample);
        if looped {
            if !ctx.kernel.audio.queue_wave_loop(h, samples, repeats) {
                return Ok(DispatchOutcome::ReturnedR0(WAVERR_STILLPLAYING));
            }
            ctx.kernel.wave_out.live_loops.insert(
                h,
                pocket_kernel::LiveWaveLoop {
                    hdr: p_hdr,
                    data: p_data,
                    bytes: n_bytes,
                },
            );
            ctx.kernel.wave_out.loop_pcm_bytes.insert(h, bytes);
        } else if !crate::wave_alias::queue(ctx, h, p_hdr, p_data, &bytes, &samples)? {
            ctx.kernel.audio.push_wave_samples(h, &samples);
        }
    }

    // The buffer is now queued, not finished. It is retired once the
    // playback cursor reaches the end of the samples we just pushed —
    // see `service_wave_out`.
    flags = (flags & !WHDR_DONE) | WHDR_INQUEUE;
    ctx.cpu.write_mem(p_hdr + 16, &flags.to_le_bytes())?;
    let end_cursor = ctx.kernel.audio.wave_written_samples(h);
    log::debug!(
        "waveOutWrite hdr=0x{p_hdr:08x} bytes={n_bytes} end_cursor={end_cursor} paused={}",
        ctx.kernel.wave_out.paused
    );
    ctx.kernel
        .wave_out
        .pending
        .push_back(pocket_kernel::PendingWaveBuffer {
            handle: h,
            hdr: p_hdr,
            end_cursor,
        });
    service_wave_out(ctx)?;
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}

/// Mark `hdr` as played and tell the guest about it the way it asked
/// at `waveOutOpen` time.
pub(super) fn retire_wave_buffer(
    ctx: &mut CallCtx<'_>,
    handle: u32,
    hdr: u32,
) -> Result<(), KernelError> {
    let Some(device) = ctx.kernel.wave_out.devices.get(&handle).copied() else {
        return Ok(());
    };
    log::debug!(
        "retire h=0x{handle:08x} hdr=0x{hdr:08x} kind={:?}",
        device.callback_kind
    );
    if hdr != 0 {
        let cur = ctx.cpu.read_mem(hdr + 16, 4)?;
        let flags = u32::from_le_bytes([cur[0], cur[1], cur[2], cur[3]]);
        let flags = (flags & !WHDR_INQUEUE) | WHDR_DONE;
        ctx.cpu.write_mem(hdr + 16, &flags.to_le_bytes())?;
    }
    wave_out_notify(ctx, handle, MM_WOM_DONE, hdr, 0);
    Ok(())
}

/// Retire every buffer whose samples the playback cursor has passed.
/// Called from `waveOutWrite`, from the message pump, and from `Sleep`
/// — the three places a guest gives us the CPU back, and so the three
/// places a game waiting on `MM_WOM_DONE` or a `waveOutProc` call can
/// notice one.
pub(super) fn service_wave_out(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    service_mas_audio(ctx.kernel);
    crate::directshow::service(ctx)?;
    crate::wavein::service(ctx)?;
    refresh_wave_loops(ctx)?;
    retire_completed_wave_buffers(ctx)
}

/// Only poll after the worker quantum expires. Leave retirement and guest
/// entry to the normal message pump, preserving the interrupted worker.
pub(super) fn function_callback_due(kernel: &KernelState) -> bool {
    let wave = &kernel.wave_out;
    // Buffers retire in submission order per handle. Read the host
    // playback cursor only once per active function device.
    !wave.function_done.is_empty()
        || wave.devices.iter().any(|(&handle, device)| {
            device.callback_kind == WaveCallbackKind::Function
                && !device.paused
                && wave
                    .pending
                    .iter()
                    .find(|buffer| buffer.handle == handle)
                    .is_some_and(|buffer| {
                        buffer.end_cursor <= kernel.audio.wave_playback_cursor(handle)
                    })
        })
}

/// Publish host-consumed buffers without media decoding, live-loop copies or
/// guest callback entry. Safe to poll at the existing scheduling boundaries.
pub(super) fn retire_completed_wave_buffers(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    deliver_wave_event_completions(ctx.kernel);
    // A paused or long-running handle must not block completion on another.
    let mut keep = VecDeque::new();
    while let Some(buffer) = ctx.kernel.wave_out.pending.pop_front() {
        let paused = ctx
            .kernel
            .wave_out
            .devices
            .get(&buffer.handle)
            .map(|d| d.paused)
            .unwrap_or(false);
        let cursor = ctx.kernel.audio.wave_playback_cursor(buffer.handle);
        if !paused && buffer.end_cursor <= cursor {
            if ctx
                .kernel
                .wave_out
                .live_loops
                .get(&buffer.handle)
                .map(|v| v.hdr)
                == Some(buffer.hdr)
            {
                ctx.kernel.wave_out.live_loops.remove(&buffer.handle);
                ctx.kernel.wave_out.loop_pcm_bytes.remove(&buffer.handle);
            }
            retire_wave_buffer(ctx, buffer.handle, buffer.hdr)?;
        } else {
            keep.push_back(buffer);
        }
    }
    ctx.kernel.wave_out.pending = keep;
    Ok(())
}

pub(super) fn deliver_wave_event_completions(kernel: &mut KernelState) {
    let mut keep = VecDeque::new();
    while let Some(handle) = kernel.wave_out.event_done.pop_front() {
        let Some(device) = kernel.wave_out.devices.get(&handle) else {
            continue;
        };
        let key = event_key(kernel, device.callback_target);
        if let Some(mut event) = kernel.events.get_mut(&key) {
            if !event.signalled {
                event.signalled = true;
            } else {
                keep.push_back(handle);
            }
        }
    }
    kernel.wave_out.event_done = keep;
}

/// `waveOutReset` / `waveOutClose` semantics: everything still queued
/// is reported as finished right away.
fn retire_wave_buffers_for(ctx: &mut CallCtx<'_>, handle: u32) -> Result<(), KernelError> {
    let mut keep = VecDeque::new();
    while let Some(front) = ctx.kernel.wave_out.pending.pop_front() {
        if front.handle == handle {
            retire_wave_buffer(ctx, handle, front.hdr)?;
        } else {
            keep.push_back(front);
        }
    }
    ctx.kernel.wave_out.pending = keep;
    Ok(())
}

pub(super) fn wave_out_get_id(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    if !ctx.kernel.wave_out.devices.contains_key(&handle) {
        return Ok(DispatchOutcome::ReturnedR0(5)); // MMSYSERR_INVALHANDLE
    }
    if output == 0 || ctx.cpu.check_guest_access(output, 4, Prot::WRITE).is_err() {
        return Ok(DispatchOutcome::ReturnedR0(11)); // MMSYSERR_INVALPARAM
    }
    // waveOutGetNumDevs advertises a single concrete output, ID 0. An open
    // through WAVE_MAPPER resolves to that same concrete output.
    if ctx.cpu.write_mem(output, &0u32.to_le_bytes()).is_err() {
        return Ok(DispatchOutcome::ReturnedR0(11));
    }
    Ok(DispatchOutcome::ReturnedR0(MMSYSERR_NOERROR))
}
