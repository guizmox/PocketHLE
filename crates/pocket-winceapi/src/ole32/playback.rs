//! IWMPPlayer local audio transport. The guest heap holds the COM state and
//! the regular mixer snapshot owns the decoded PCM and fractional cursor.
use super::*;
use pocket_kernel::VoiceParams;

pub(super) const CONTROLS: u32 = u32::from_le_bytes(*b"WCT1");
pub(super) const SETTINGS: u32 = u32::from_le_bytes(*b"WST1");
const OWNER: u32 = TAIL + 8;
const AUTO: u32 = TAIL + 8;
const VOLUME: u32 = AUTO + 4;
const LOOP: u32 = VOLUME + 4;
const STATE: u32 = LOOP + 4;
const RATE: u32 = STATE + 4;
const PATH: u32 = RATE + 4;
const UNITS: u32 = 512;
const SIZE: u32 = PATH + 2 * UNITS;
const STOPPED: u32 = 1;
const PAUSED: u32 = 2;
const PLAYING: u32 = 3;
const ENDED: u32 = 8;
const E_FAIL: u32 = 0x8000_4005;

pub(super) fn valid_size(kind: u32, size: u32) -> bool {
    match kind {
        PLAYER => size == SIZE || size == TAIL + 8,
        CHILD => size == TAIL + 8,
        CONTROLS | SETTINGS => size == TAIL + 12,
        _ => false,
    }
}

pub(super) fn tail(kind: u32, owner: u32, methods: &mut [&str]) -> Vec<u8> {
    // Reuse the existing thunk for each slot, dispatching by interface tag.
    // This keeps the export set and thunk numbering stable across saves.
    let slots: &[usize] = match kind {
        CONTROLS => &[8, 9, 10, 14],
        SETTINGS => &[8, 9, 24, 25, 27],
        _ => &[],
    };
    for &i in slots {
        methods[i] = WMP_METHODS[i];
    }
    let mut bytes = Vec::new();
    for word in [kind, 1] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    if kind == PLAYER {
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&100u32.to_le_bytes());
        bytes.resize((SIZE - TAIL) as usize, 0);
    } else if !slots.is_empty() {
        bytes.extend_from_slice(&owner.to_le_bytes());
    }
    bytes
}

fn tag(ctx: &mut CallCtx<'_>, p: u32) -> Result<Option<u32>, KernelError> {
    let Some(size) = ctx.kernel.heap.msize(p) else {
        return Ok(None);
    };
    if (size != SIZE && size != TAIL + 12) || ctx.cpu.read_u32_le(p)? != p + 4 {
        return Ok(None);
    }
    let kind = ctx.cpu.read_u32_le(p + TAIL)?;
    Ok((valid_size(kind, size) && ctx.cpu.read_u32_le(p + TAIL + 4)? != 0).then_some(kind))
}

fn group(p: u32) -> u32 {
    p | 0x8000_0000
}

pub(super) fn dispose(ctx: &mut CallCtx<'_>, p: u32, kind: u32) -> Result<(), KernelError> {
    if kind == PLAYER {
        ctx.kernel.audio.stop_voice_group(group(p));
    } else if matches!(kind, CONTROLS | SETTINGS) {
        let parent = ctx.cpu.read_u32_le(p + OWNER)?;
        if tag(ctx, parent)? == Some(PLAYER) {
            let refs = ctx.cpu.read_u32_le(parent + TAIL + 4)?;
            if refs == 1 {
                ctx.kernel.audio.stop_voice_group(group(parent));
                ctx.kernel.heap.free(parent);
            } else {
                write(ctx, parent + TAIL + 4, refs - 1)?;
            }
        }
    }
    ctx.kernel.heap.free(p);
    Ok(())
}

fn write(ctx: &mut CallCtx<'_>, addr: u32, v: u32) -> Result<(), KernelError> {
    ctx.cpu.write_mem(addr, &v.to_le_bytes())?;
    Ok(())
}

fn output(ctx: &mut CallCtx<'_>, data: &[u8]) -> Result<u32, KernelError> {
    let out = ctx.arg_u32(1)?;
    if !access(ctx, out, data.len() as u32, Prot::WRITE)? {
        return Ok(E_POINTER);
    }
    ctx.cpu.write_mem(out, data)?;
    Ok(0)
}

fn params(ctx: &mut CallCtx<'_>, p: u32) -> Result<VoiceParams, KernelError> {
    Ok(VoiceParams {
        group: group(p),
        volume: ctx.cpu.read_u32_le(p + VOLUME)?.min(100) as f32 / 100.0,
        looped: ctx.cpu.read_u32_le(p + LOOP)? != 0,
    })
}

fn load(ctx: &mut CallCtx<'_>, p: u32, url: u32, play: bool) -> Result<u32, KernelError> {
    let Some(path) = crate::guest_memory::text(ctx, url, UNITS)? else {
        return Ok(E_POINTER);
    };
    if path.is_empty() || path.contains("://") {
        return Ok(E_INVALIDARG);
    }
    let Ok(bytes) = ctx.kernel.vfs.read_file_bytes(&path, 8 * 1024 * 1024) else {
        return Ok(E_FAIL);
    };
    let settings = params(ctx, p)?;
    let Some(rate) = ctx
        .kernel
        .audio
        .replace_media_voice(&bytes, settings, !play)
    else {
        return Ok(E_FAIL);
    };
    let encoded: Vec<_> = path
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    ctx.cpu.write_mem(p + PATH, &encoded)?;
    write(ctx, p + RATE, rate)?;
    write(ctx, p + STATE, if play { PLAYING } else { STOPPED })?;
    if play {
        ctx.kernel.audio.start();
    }
    Ok(0)
}

fn configure(ctx: &mut CallCtx<'_>, p: u32, frame: Option<u64>) -> Result<(), KernelError> {
    let v = params(ctx, p)?;
    let rate = ctx.cpu.read_u32_le(p + RATE)?;
    ctx.kernel
        .audio
        .configure_voice_group(v.group, v.volume, rate, 0.5, frame, v.looped);
    Ok(())
}

fn child_call(ctx: &mut CallCtx<'_>, kind: u32, p: u32, slot: usize) -> Result<u32, KernelError> {
    let audio_group = group(p);
    match (kind, slot) {
        (CONTROLS, 8) => {
            if !ctx.kernel.audio.has_voice_group(audio_group) {
                return load(ctx, p, p + PATH, true);
            }
            ctx.kernel.audio.pause_voice_group(audio_group, false);
            ctx.kernel.audio.start();
            write(ctx, p + STATE, PLAYING)?;
        }
        (CONTROLS, 9 | 10) => {
            if ctx.kernel.audio.has_voice_group(audio_group) {
                ctx.kernel.audio.pause_voice_group(audio_group, true);
                if slot == 9 {
                    configure(ctx, p, Some(0))?;
                    write(ctx, p + STATE, STOPPED)?;
                } else if ctx.cpu.read_u32_le(p + STATE)? == PLAYING {
                    write(ctx, p + STATE, PAUSED)?;
                }
            }
        }
        (CONTROLS, 14) => {
            let lo = ctx.arg_u32(1)?;
            let hi = ctx.arg_u32(2)?;
            let seconds = f64::from_bits(u64::from(lo) | (u64::from(hi) << 32));
            if !seconds.is_finite() || seconds < 0.0 {
                return Ok(E_INVALIDARG);
            }
            let rate = ctx.cpu.read_u32_le(p + RATE)?;
            configure(ctx, p, Some((seconds * f64::from(rate)) as u64))?;
        }
        (SETTINGS, 8) => {
            let enabled = ctx.cpu.read_u32_le(p + AUTO)? != 0;
            return output(ctx, &if enabled { u16::MAX } else { 0 }.to_le_bytes());
        }
        (SETTINGS, 9) => {
            let on = ctx.arg_u32(1)? as u16 != 0;
            write(ctx, p + AUTO, u32::from(on))?;
        }
        (SETTINGS, 24) => {
            let volume = ctx.cpu.read_u32_le(p + VOLUME)?;
            return output(ctx, &volume.to_le_bytes());
        }
        (SETTINGS, 25) => {
            let volume = ctx.arg_u32(1)?;
            if volume > 100 {
                return Ok(E_INVALIDARG);
            }
            write(ctx, p + VOLUME, volume)?;
            configure(ctx, p, None)?;
        }
        (SETTINGS, 27) => {
            let key = ctx.arg_u32(1)?;
            let Some(mode) = crate::guest_memory::text(ctx, key, 32)? else {
                return Ok(E_POINTER);
            };
            if !mode.eq_ignore_ascii_case("loop") {
                return Ok(E_NOTIMPL);
            }
            let on = ctx.arg_u32(2)? as u16 != 0;
            write(ctx, p + LOOP, u32::from(on))?;
            configure(ctx, p, None)?;
        }
        _ => return Ok(E_NOTIMPL),
    }
    Ok(0)
}

pub(super) fn dispatch(
    ctx: &mut CallCtx<'_>,
    method: &str,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let Some(slot) = WMP_METHODS.iter().position(|&s| s == method) else {
        return Ok(None);
    };
    if slot < 7 {
        return Ok(None);
    }
    let p = ctx.arg_u32(0)?;
    let Some(kind) = tag(ctx, p)? else {
        return Ok(None);
    };
    let result = if kind != PLAYER {
        let owner = ctx.cpu.read_u32_le(p + OWNER)?;
        if tag(ctx, owner)? != Some(PLAYER) {
            E_POINTER
        } else {
            child_call(ctx, kind, owner, slot)?
        }
    } else {
        match method {
            "wmp_get_controls" | "wmp_get_settings" => {
                let out = ctx.arg_u32(1)?;
                let child = if slot == 12 { CONTROLS } else { SETTINGS };
                let Some(refs) = ctx.cpu.read_u32_le(p + TAIL + 4)?.checked_add(1) else {
                    return Ok(Some(DispatchOutcome::ReturnedR0(E_OUTOFMEMORY)));
                };
                let result = publish_owned(ctx, out, child, p)?;
                if matches!(result, DispatchOutcome::ReturnedR0(0)) {
                    write(ctx, p + TAIL + 4, refs)?;
                }
                return Ok(Some(result));
            }
            "wmp_close" => {
                ctx.kernel.audio.stop_voice_group(group(p));
                write(ctx, p + STATE, 0)?;
                write(ctx, p + RATE, 0)?;
                write(ctx, p + PATH, 0)?;
                0
            }
            "wmp_get_url" => {
                let out = ctx.arg_u32(1)?;
                if !access(ctx, out, 4, Prot::WRITE)? {
                    return Ok(Some(DispatchOutcome::ReturnedR0(E_POINTER)));
                }
                let Some(path) = crate::guest_memory::text(ctx, p + PATH, UNITS)? else {
                    return Ok(Some(DispatchOutcome::ReturnedR0(E_POINTER)));
                };
                let bstr = crate::msxml::alloc_bstr(ctx, &path)?;
                if let Err(e) = write(ctx, out, bstr) {
                    if bstr != 0 {
                        crate::msxml::free_bstr(ctx, bstr)?;
                    }
                    return Err(e);
                }
                if bstr == 0 {
                    E_OUTOFMEMORY
                } else {
                    0
                }
            }
            "wmp_put_url" => {
                let path = ctx.arg_u32(1)?;
                let auto = ctx.cpu.read_u32_le(p + AUTO)? != 0;
                load(ctx, p, path, auto)?
            }
            "wmp_get_play_state" => {
                let mut state = ctx.cpu.read_u32_le(p + STATE)?;
                if state == PLAYING && !ctx.kernel.audio.has_voice_group(group(p)) {
                    state = ENDED;
                }
                output(ctx, &state.to_le_bytes())?
            }
            "wmp_get_open_state" => {
                let state = if ctx.cpu.read_u32_le(p + RATE)? != 0 {
                    13u32
                } else {
                    0
                };
                output(ctx, &state.to_le_bytes())?
            }
            _ => return Ok(None),
        }
    };
    Ok(Some(DispatchOutcome::ReturnedR0(result)))
}
