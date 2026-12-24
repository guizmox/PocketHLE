//! Windows Mobile shell vibration, NLED API and the VIB1 stream-driver ABI from the Gizmondo SDK.
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{
    vibration::{Service, Settings},
    DispatchOutcome, KernelError,
};
pub fn register(d: &mut WinCeDispatcher) {
    // Windows Mobile 5 ARM aygshell.lib exports ordinals 2015 through 2017.
    for name in [
        "VibrateGetDeviceCaps",
        "?VibrateGetDeviceCaps@@YAHW4VIBRATEDEVICECAPS@@@Z",
    ] {
        d.register_handler("aygshell.dll", name, vibrate_caps);
    }
    for name in ["Vibrate", "?Vibrate@@YAJKPBUVIBRATENOTE@@HK@Z"] {
        d.register_handler("aygshell.dll", name, vibrate);
    }
    for name in ["VibrateStop", "?VibrateStop@@YAJXZ"] {
        d.register_handler("aygshell.dll", name, vibrate_stop);
    }
    d.register_handler("coredll.dll", "NLedGetDeviceInfo", get);
    d.register_handler("coredll.dll", "NLedSetDevice", set);
}
// The emulated NLED motor has binary amplitude and no tunable frequency.
fn vibrate_caps(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(match ctx.arg_u32(0)? {
        0 | 1 => 1,
        _ => u32::MAX,
    }))
}

const INVALID_ARG: u32 = 0x8007_0057;
const MAX_NOTES: u32 = 1024;

// VIBRATENOTE is a little-endian WORD duration (ms), amplitude and frequency.
// A level of 0xff selects the default. Quantize nonzero levels to on and
// merge adjacent equal states. Both hosts repeat even-length off/on pairs.
fn note_pattern(bytes: &[u8]) -> Option<(Vec<i64>, u32)> {
    let mut timings = vec![0i64];
    let mut duration = 0u32;
    for note in bytes.chunks_exact(4) {
        let ms = u16::from_le_bytes([note[0], note[1]]);
        if !matches!(note[2], 0..=7 | 255) || !matches!(note[3], 0..=7 | 255) {
            return None;
        }
        if ms == 0 {
            continue;
        }
        duration = duration.checked_add(u32::from(ms))?;
        let on = note[2] != 0;
        if on != timings.len().is_multiple_of(2) {
            timings.push(0);
        }
        *timings.last_mut()? += i64::from(ms);
    }
    if duration == 0 {
        return None;
    }
    if !timings.len().is_multiple_of(2) {
        timings.push(0);
    }
    Some((timings, duration))
}

fn vibrate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let count = ctx.arg_u32(0)?;
    let notes = ctx.arg_u32(1)?;
    let repeat = ctx.arg_u32(2)? != 0;
    let timeout = ctx.arg_u32(3)?;
    let service = ctx.kernel.vfs.vibration_service();
    if count == 0 && notes == 0 {
        return match timeout {
            u32::MAX if repeat => shell_result(service.set_continuous(true)),
            u32::MAX => Ok(DispatchOutcome::ReturnedR0(INVALID_ARG)),
            ms => shell_result(service.play_pattern(&[0, i64::from(ms)], Some(ms))),
        };
    }
    if count == 0
        || count > MAX_NOTES
        || !crate::guest_memory::access(ctx, notes, count * 4, Prot::READ)?
    {
        return Ok(DispatchOutcome::ReturnedR0(INVALID_ARG));
    }
    let bytes = ctx.cpu.read_mem(notes, count * 4)?;
    let Some((mut timings, duration)) = note_pattern(&bytes) else {
        return Ok(DispatchOutcome::ReturnedR0(INVALID_ARG));
    };
    let limit = if repeat {
        (timeout != u32::MAX).then_some(timeout)
    } else {
        // Hosts loop waveforms. Keep the motor silent at the end of a
        // one-shot even if the cancellation worker is scheduled late.
        timings.extend([i64::from(u32::MAX), 0]);
        Some(timeout.min(duration))
    };
    shell_result(service.play_pattern(&timings, limit))
}

fn vibrate_stop(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    shell_result(ctx.kernel.vfs.vibration_service().set_continuous(false))
}

fn shell_result(result: Result<(), u32>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(match result {
        Ok(()) => 0,
        Err(error) if (error as i32) < 0 => error,
        Err(error) => 0x8007_0000 | (error & 0xffff),
    }))
}

fn finish(ctx: &mut CallCtx<'_>, result: Result<(), u32>) -> Result<DispatchOutcome, KernelError> {
    match result {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(e) => {
            crate::coredll::set_thread_error(ctx, e);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}
fn probe(ctx: &mut CallCtx<'_>, p: u32, n: u32, prot: Prot) -> bool {
    p != 0 && p.checked_add(n).is_some() && ctx.cpu.check_guest_access(p, n, prot).is_ok()
}
fn get_info(
    ctx: &mut CallCtx<'_>,
    s: &Service,
    id: u32,
    p: u32,
    led: Option<u32>,
) -> Result<(), u32> {
    let size = match id {
        0 => 4,
        1 | 2 => 28,
        _ => return Err(87),
    };
    if !probe(ctx, p, size, Prot::WRITE) {
        return Err(87);
    }
    if id != 0 {
        let led = if let Some(v) = led {
            v
        } else {
            if !probe(ctx, p, 4, Prot::READ) {
                return Err(87);
            }
            ctx.cpu.read_u32_le(p).map_err(|_| 87u32)?
        };
        if led != 0 {
            return Err(87);
        }
    }
    let values = match id {
        0 => vec![1],
        1 => vec![0, 1000, 1, 1, 1, 1, 1],
        _ => {
            let v = s.settings();
            vec![
                0,
                v.mode,
                v.total as u32,
                v.on as u32,
                v.off as u32,
                v.meta_on as u32,
                v.meta_off as u32,
            ]
        }
    };
    ctx.cpu
        .write_mem(
            p,
            &values
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .map_err(|_| 87u32)
}
fn set_info(ctx: &mut CallCtx<'_>, s: &Service, id: u32, p: u32) -> Result<(), u32> {
    if id != 2 || !probe(ctx, p, 28, Prot::READ) {
        return Err(87);
    }
    let b = ctx.cpu.read_mem(p, 28).map_err(|_| 87u32)?;
    let word = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    if word(0) != 0 {
        return Err(87);
    }
    s.set(Settings {
        mode: word(1),
        total: word(2) as i32,
        on: word(3) as i32,
        off: word(4) as i32,
        meta_on: word(5) as i32,
        meta_off: word(6) as i32,
    })
}
fn get(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(1)?;
    let s = ctx.kernel.vfs.vibration_service();
    let result = get_info(ctx, &s, id, p, None);
    finish(ctx, result)
}
fn set(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(1)?;
    let s = ctx.kernel.vfs.vibration_service();
    let result = set_info(ctx, &s, id, p);
    finish(ctx, result)
}
pub(crate) fn control(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let id = ctx.arg_u32(1)?;
    let input = ctx.arg_u32(2)?;
    let ilen = ctx.arg_u32(3)?;
    let output = ctx.arg_u32(4)?;
    let olen = ctx.arg_u32(5)?;
    let returned = ctx.arg_u32(6)?;
    let overlapped = ctx.arg_u32(7)?;
    if returned != 0 {
        if !probe(ctx, returned, 4, Prot::WRITE) {
            return finish(ctx, Err(87));
        }
        ctx.cpu.write_mem(returned, &0u32.to_le_bytes())?;
    }
    if overlapped != 0 {
        return finish(ctx, Err(50));
    }
    let Some(open) = ctx.kernel.vfs.vibration_open(h) else {
        return finish(ctx, Err(6));
    };
    if id == 2 && ![0, 4, 28].contains(&ilen) {
        return finish(ctx, Err(87));
    }
    let result = if id == 2 && ilen == 28 {
        if open.access & 2 == 0 {
            Err(5)
        } else {
            set_info(ctx, &open.service, id, input)
        }
    } else {
        let size = match id {
            0 => 4,
            1 | 2 => 28,
            _ => return finish(ctx, Err(50)),
        };
        if open.access & 1 == 0 {
            Err(5)
        } else if olen < size {
            Err(122)
        } else {
            let led = if id != 0 && ilen != 0 {
                if ilen < 4 || !probe(ctx, input, 4, Prot::READ) {
                    return finish(ctx, Err(87));
                }
                Some(ctx.cpu.read_u32_le(input)?)
            } else {
                None
            };
            let r = get_info(ctx, &open.service, id, output, led);
            if r.is_ok() && returned != 0 {
                ctx.cpu.write_mem(returned, &size.to_le_bytes())?;
            }
            r
        }
    };
    finish(ctx, result)
}
pub(crate) fn unsupported_stream(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    finish(ctx, Err(50))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    fn value(v: DispatchOutcome) -> u32 {
        let DispatchOutcome::ReturnedR0(v) = v else {
            panic!("unexpected outcome")
        };
        v
    }
    #[test]
    fn shell_notes_merge_adjacent_levels_and_preserve_silence() {
        assert_eq!(
            note_pattern(&[10, 0, 1, 1, 20, 0, 255, 255, 5, 0, 0, 0, 1, 1, 7, 1]),
            Some((vec![0, 30, 5, 257], 292))
        );
        assert_eq!(
            note_pattern(&[2, 0, 0, 0, 3, 0, 0, 0]),
            Some((vec![5, 0], 5))
        );
        assert_eq!(note_pattern(&[1, 0, 8, 1]), None);
        assert_eq!(note_pattern(&[1, 0, 1, 8]), None);
        assert_eq!(note_pattern(&[0, 0, 1, 1]), None);
    }

    #[test]
    fn shell_vibration_supports_capabilities_timers_notes_and_stop() {
        let (mut cpu, mut k, mut d) = setup();
        let service = k.vfs.vibration_service();
        macro_rules! invoke {
            ($name:expr,$args:expr) => {
                value(call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "aygshell.dll",
                    $name,
                    &$args,
                ))
            };
        }
        assert_eq!(invoke!("ord:2017", [0]), 1);
        assert_eq!(invoke!("VibrateGetDeviceCaps", [1]), 1);
        assert_eq!(invoke!("#2017", [2]), u32::MAX);
        cpu.write_mem(0x1100, &[255, 255, 1, 1, 10, 0, 0, 0])
            .unwrap();
        for (start, stop) in [
            ("ord:2015", "ord:2016"),
            ("#2015", "#2016"),
            ("Vibrate", "VibrateStop"),
            ("?Vibrate@@YAJKPBUVIBRATENOTE@@HK@Z", "?VibrateStop@@YAJXZ"),
        ] {
            for args in [
                [0, 0, 1, u32::MAX],
                [0, 0, 0, 5000],
                [2, 0x1100, 0, u32::MAX],
                [2, 0x1100, 1, 5000],
                [2, 0x1100, 1, u32::MAX],
            ] {
                assert_eq!(invoke!(start, args), 0);
                assert_eq!(service.settings().mode, 1);
                for bad in [
                    [1, 0, 1, 1],
                    [MAX_NOTES + 1, 0x1100, 1, 1],
                    [1, 0xffff_fffe, 0, 1],
                ] {
                    assert_eq!(invoke!(start, bad), INVALID_ARG);
                    assert_eq!(service.settings().mode, 1);
                }
                for _ in 0..2 {
                    assert_eq!(invoke!(stop, []), 0);
                    assert_eq!(service.settings().mode, 0);
                }
            }
        }
    }

    #[test]
    fn sdk_device_and_nled_share_state_close_does_not_stop_motor() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.write_mem(
            0x1000,
            &"VIB1:"
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        macro_rules! api {
            ($n:expr,$a:expr) => {
                call(&mut cpu, &mut k, &mut d, "coredll.dll", $n, $a)
            };
        }
        let h = value(api!("CreateFileW", &[0x1000, 0xc0000000, 0, 0, 3, 0, 0]));
        assert_ne!(h, u32::MAX);
        assert_eq!(
            value(api!("DeviceIoControl", &[h, 0, 0, 0, 0x1100, 4, 0x1200, 0])),
            1
        );
        assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 1);
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 4);
        let settings = [0u32, 2, 4000000, 2000000, 2000000, 0, 0];
        cpu.write_mem(
            0x1300,
            &settings
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            value(api!("DeviceIoControl", &[h, 2, 0x1300, 28, 0, 0, 0, 0])),
            1
        );
        assert_eq!(value(api!("CloseHandle", &[h])), 1);
        cpu.write_mem(0x1400, &[0; 28]).unwrap();
        assert_eq!(value(api!("NLedGetDeviceInfo", &[2, 0x1400])), 1);
        assert_eq!(cpu.read_u32_le(0x1404).unwrap(), 2);
        cpu.write_mem(0x1304, &0u32.to_le_bytes()).unwrap();
        assert_eq!(value(api!("NLedSetDevice", &[2, 0x1300])), 1);
        assert_eq!(k.vfs.vibration_service().settings().mode, 0);
        cpu.write_mem(0x1300, &1u32.to_le_bytes()).unwrap();
        assert_eq!(value(api!("NLedSetDevice", &[2, 0x1300])), 0);
        assert_eq!(value(api!("GetLastError", &[])), 87);
        assert_eq!(value(api!("NLedGetDeviceInfo", &[0, 0])), 0);
        assert_eq!(value(api!("NLedSetDevice", &[1, 0x1300])), 0);
    }
    #[test]
    fn cross_process_duplication_preserves_sharing_lease_and_access() {
        let mut a = pocket_kernel::vfs::Vfs::new();
        let mut b = pocket_kernel::vfs::Vfs::new();
        b.attach_shared_context(a.shared_context());
        let h = a.open_file("VIB1:", 1, 0, 3, false, 0).unwrap().handle;
        let object = a.export_handle(h).unwrap();
        assert!(b.import_handle(99, object));
        assert!(a.close(h));
        assert_eq!(a.open_file("VIB1:", 1, 0, 3, false, 0), Err(32));
        assert_eq!(b.vibration_open(99).unwrap().access, 1);
        assert!(b.close(99));
        assert!(a.open_file("VIB1:", 1, 0, 3, false, 0).is_ok());
    }
    #[test]
    fn errors_preserve_settings_and_success_preserves_last_error() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.write_mem(
            0x1000,
            &"VIB1:"
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        macro_rules! api {
            ($n:expr,$a:expr) => {
                call(&mut cpu, &mut k, &mut d, "coredll.dll", $n, $a)
            };
        }
        let h = value(api!("CreateFileW", &[0x1000, 0x80000000, 0, 0, 3, 0, 0]));
        let settings = [0u32, 1, 0, 0, 0, 0, 0];
        cpu.write_mem(
            0x1300,
            &settings
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            value(api!("DeviceIoControl", &[h, 2, 0x1300, 28, 0, 0, 0, 0])),
            0
        );
        assert_eq!(value(api!("GetLastError", &[])), 5);
        assert_eq!(k.vfs.vibration_service().settings().mode, 0);
        assert_eq!(
            value(api!("DeviceIoControl", &[h, 0, 0, 0, 0x1100, 3, 0x1200, 0])),
            0
        );
        assert_eq!(value(api!("GetLastError", &[])), 122);
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0);
        assert_eq!(
            value(api!("DeviceIoControl", &[h, 0, 0, 0, 0x1100, 4, 0x1200, 1])),
            0
        );
        assert_eq!(value(api!("GetLastError", &[])), 50);
        api!("SetLastError", &[1234]);
        assert_eq!(value(api!("NLedGetDeviceInfo", &[0, 0x1100])), 1);
        assert_eq!(value(api!("GetLastError", &[])), 1234);
        assert_eq!(value(api!("CloseHandle", &[h])), 1);
        assert!(k.vfs.open_handles().is_empty());
    }
}
