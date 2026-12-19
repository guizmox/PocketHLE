use super::*;
#[test]
fn null_sound_stops_playback_even_with_playback_flags() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut k, mut d) = setup();
    for api in ["sndPlaySoundW", "sndPlaySoundA", "PlaySoundW", "PlaySoundA"] {
        for flags in [0, 1, 2, 3, 0x0b, 0x40] {
            let stream = pocket_kernel::system_sound::PLAY_SOUND_STREAM;
            k.audio.open_wave_stream(
                stream,
                pocket_kernel::audio::GuestFormat {
                    sample_rate: 8000,
                    channels: 1,
                    bits_per_sample: 16,
                },
            );
            k.audio.push_wave_samples(stream, &[1234; 8]);
            let args = if api.starts_with("snd") {
                vec![0, flags, 0xdeadbeef]
            } else {
                vec![0, 0, flags]
            };
            assert!(matches!(
                call(&mut cpu, &mut k, &mut d, "coredll.dll", api, &args),
                DispatchOutcome::ReturnedR0(1)
            ));
            assert_eq!(
                k.audio.wave_written_samples(stream),
                0,
                "{api}, flags={flags:#x}"
            );
        }
    }
}
#[test]
fn legacy_sound_uses_two_arguments_and_memory_wav_is_not_a_resource() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    let (mut cpu, mut k, mut d) = setup();
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&40u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&4u32.to_le_bytes());
    wav.extend_from_slice(&12345i16.to_le_bytes());
    wav.extend_from_slice(&(-12345i16).to_le_bytes());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("select.wav"), &wav).unwrap();
    // Capture submitted PCM: CPAL builds queue voices separately from the
    // raw ring used by AudioTap, so draining that ring is not a sound test.
    let capture = dir.path().join("submitted.wav");
    k.audio.capture_to(&capture).unwrap();
    let assert_pcm = |plays: usize| {
        let bytes = std::fs::read(&capture).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 8000);
        assert_eq!(&bytes[44..], wav[44..].repeat(plays));
    };

    k.vfs.mount("\\", dir.path());
    cpu.write_mem(
        0x1000,
        &"\\select.wav"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    cpu.write_mem(0x1800, &wav).unwrap();
    // R2 contains unrelated caller data: sndPlaySound must never read it as flags.
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "sndPlaySoundW",
            &[0x1000, 3, 0x40004]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_pcm(1);
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "PlaySoundW",
            &[0x1800, 0, 5]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_pcm(2);
    cpu.write_mem(0x1000, b"\\select.wav\0").unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "sndPlaySoundA",
            &[0x1000, 3, 0x40004]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_pcm(3);
}
#[test]
fn wtol_reads_windows_ce_hex_dwords_and_decimal_prefixes() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (text, value) in [
        ("0xFFFDFFFD", 0xFFFD_FFFD),
        ("  0X13B113B1;", 0x13B1_13B1),
        ("0x3", 3),
        ("Xf", 15),
        ("100%", 100),
        ("  -75%", (-75i32) as u32),
        ("4294967296", 0),
    ] {
        let input: Vec<_> = text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1000, &input).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "_wtol",
                &[0x1000],
            ),
            DispatchOutcome::ReturnedR0(value),
            "{text}"
        );
    }
}

#[test]
fn narrow_long_stops_at_separators_and_keeps_byte_offsets() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    let (mut cpu, mut k, mut d) = setup();
    cpu.write_mem(0x1000, b"0,104,255\x80\0").unwrap();
    cpu.write_mem(0x1100, b"  +x\0").unwrap();
    cpu.write_mem(0x1200, b"4294967296!\0").unwrap();
    for (name, ptr, value, end) in [
        ("strtol", 0x1000, 0, 0x1001),
        ("strtol", 0x1002, 104, 0x1005),
        ("strtol", 0x1006, 255, 0x1009),
        ("strtol", 0x1100, 0, 0x1100),
        ("strtol", 0x1200, i32::MAX as u32, 0x120a),
        ("strtoul", 0x1200, u32::MAX, 0x120a),
    ] {
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                name,
                &[ptr, 0x1800, 10]
            ),
            DispatchOutcome::ReturnedR0(value)
        );
        assert_eq!(cpu.read_u32_le(0x1800).unwrap(), end);
    }
}

#[test]
fn wide_long_obeys_bases_limits_and_exact_end_pointer() {
    for (text, base, value, end) in [
        ("  -75%", 10, -75, 5),
        ("0x2a!", 0, 42, 4),
        ("0779", 0, 63, 3),
        ("xyz", 10, 0, 0),
        (" +", 10, 0, 0),
        ("0x", 0, 0, 1),
        ("12", 1, 0, 0),
        ("2147483648!", 10, i32::MAX, 10),
        ("-2147483649x", 10, i32::MIN, 11),
        ("z!", 36, 35, 1),
    ] {
        assert_eq!(
            parse_long(&text.encode_utf16().collect::<Vec<_>>(), base, false),
            (value as u32, end),
            "{text}"
        );
    }
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    let (mut cpu, mut k, mut d) = setup();
    cpu.write_mem(
        0x1000,
        &" 75%"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "wcstol",
            &[0x1000, 0x1800, 10]
        ),
        DispatchOutcome::ReturnedR0(75)
    );
    assert_eq!(cpu.read_u32_le(0x1800).unwrap(), 0x1006);
    cpu.write_mem(0x1100, b"12\x80ab\0!").unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "_strrev",
            &[0x1100]
        ),
        DispatchOutcome::ReturnedR0(0x1100)
    );
    assert_eq!(cpu.read_mem(0x1100, 7).unwrap(), b"ba\x8021\0!");
}
#[test]
fn wvsprintf_w_dispatch_formats_budget_values_from_a_real_va_list() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    let (mut cpu, mut k, mut dispatcher) = setup();
    cpu.write_mem(
        0x1000,
        &"%3d %%"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    cpu.write_mem(0x1800, &75u32.to_le_bytes()).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut dispatcher,
            "coredll.dll",
            "wvsprintfW",
            &[0x2000, 0x1000, 0x1800]
        ),
        DispatchOutcome::ReturnedR0(5)
    );
    assert_eq!(
        cpu.read_mem(0x2000, 12).unwrap(),
        " 75 %"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    );
}
#[test]
fn toolbar_relays_menu_commands_to_its_notification_owner() {
    let mut cpu = tests::scanf_cpu();
    let mut kernel = tests::fresh_kernel();
    let thunk = tests::dummy_thunk();
    let bar = kernel.controls.create(
        FAKE_HWND,
        ControlClass::Toolbar,
        42,
        String::new(),
        0x50000000,
        0,
        0,
        200,
        30,
    );
    kernel.window_procs.insert(FAKE_HWND, 0x123400);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (reg, value) in [
        (ArmReg::R0, bar),
        (ArmReg::R1, WM_COMMAND),
        (ArmReg::R2, 300),
        (ArmReg::R3, 0),
    ] {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
    assert_eq!(
        def_window_proc_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x123400)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), FAKE_HWND);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_COMMAND);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), 300);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), 0);
}
#[test]
fn dialog_codes_distinguish_radio_buttons_from_push_buttons() {
    let mut cpu = tests::scanf_cpu();
    let mut kernel = tests::fresh_kernel();
    let thunk = tests::dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (style, expected) in [
        (0, 0x2020),
        (1, 0x2010),
        (4, 0x2040),
        (9, 0x2040),
        (3, 0x2000),
        (7, 0x100),
    ] {
        let hwnd = ctx.kernel.controls.create(
            FAKE_HWND,
            ControlClass::Button,
            42,
            String::new(),
            0x50000000 | style,
            0,
            0,
            80,
            20,
        );
        assert_eq!(
            control_message(&mut ctx, hwnd, 0x87, 0, 0).unwrap(),
            expected
        );
    }
}
#[test]
fn cursor_and_message_points_preserve_screen_coordinates_and_thread_scope() {
    let mut cpu = tests::scanf_cpu();
    let mut kernel = tests::fresh_kernel();
    let thunk = tests::dummy_thunk();
    let canvas = 0xdead0042;
    kernel.window_rects.insert(canvas, (10, 40, 200, 230));
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    update_key_state(&mut ctx, InputEvent::PointerDown { x: 50, y: 70 });
    ctx.cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
    get_cursor_pos(&mut ctx).unwrap();
    let point = ctx.cpu.read_mem(0x1100, 8).unwrap();
    assert_eq!(&point[..4], &50i32.to_le_bytes());
    assert_eq!(&point[4..], &70i32.to_le_bytes());
    // Captured client point (-5,-34) is screen point (5,6).
    let lp = ((-5i32 as u32) & 65535) | (((-34i32 as u32) & 65535) << 16);
    write_retrieved_message(&mut ctx, 0x1200, canvas, WM_MOUSEMOVE, MK_LBUTTON, lp).unwrap();
    assert_eq!(
        get_message_pos(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(5 | (6 << 16))
    );
    let point = ctx.cpu.read_mem(0x1214, 8).unwrap();
    assert_eq!(&point[..4], &5i32.to_le_bytes());
    assert_eq!(&point[4..], &6i32.to_le_bytes());
    update_key_state(&mut ctx, InputEvent::PointerUp { x: 80, y: 90 });
    assert_eq!(ctx.kernel.controls.cursor_position, (80, 90));
    assert_eq!(
        get_message_pos(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(5 | (6 << 16))
    );
    ctx.kernel.current_thread = 1;
    assert_eq!(
        get_message_pos(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    write_retrieved_message(&mut ctx, 0x1200, canvas, WM_KEYDOWN, 13, 0).unwrap();
    assert_eq!(
        get_message_pos(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(80 | (90 << 16))
    );
}
#[test]
fn native_drag_keeps_its_owner_over_other_controls_and_release_notifies() {
    let mut cpu = tests::scanf_cpu();
    let mut kernel = tests::fresh_kernel();
    let thunk = tests::dummy_thunk();
    let canvas = 0xdead0042;
    kernel.window_classes.insert(canvas, "Canvas".into());
    kernel.window_rects.insert(canvas, (10, 40, 200, 230));
    kernel.window_procs.insert(canvas, 0x123400);
    let button = kernel.controls.create(
        FAKE_HWND,
        ControlClass::Button,
        8,
        String::new(),
        0x50000000,
        0,
        0,
        40,
        30,
    );
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        get_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.cpu.write_reg(ArmReg::R0, canvas).unwrap();
    assert_eq!(
        set_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(canvas)
    );
    let down = InputEvent::PointerDown { x: 50, y: 70 };
    update_key_state(&mut ctx, down);
    assert!(ctx.kernel.pressed_keys[1]);
    let movement = InputEvent::PointerMove { x: 5, y: 6 };
    assert_eq!(controls_take_input(&mut ctx, movement), None);
    assert_eq!(
        addressed_input(ctx.kernel, movement),
        Some((
            canvas,
            WM_MOUSEMOVE,
            MK_LBUTTON,
            (((-34i32) as u32 & 65535) << 16) | ((-5i32) as u32 & 65535)
        ))
    );
    // One down, several moves, one up: a continuous native stylus stroke.
    for (x, y) in [(60, 80), (80, 90), (110, 100)] {
        let ev = InputEvent::PointerMove { x, y };
        update_key_state(&mut ctx, ev);
        assert_eq!(controls_take_input(&mut ctx, ev), None);
        let (owner, msg, buttons, _) = addressed_input(ctx.kernel, ev).unwrap();
        assert_eq!((owner, msg, buttons), (canvas, WM_MOUSEMOVE, MK_LBUTTON));
        assert!(ctx.kernel.pressed_keys[1]);
    }
    let up = InputEvent::PointerUp { x: 5, y: 6 };
    update_key_state(&mut ctx, up);
    assert!(!ctx.kernel.pressed_keys[1]);
    assert_eq!(controls_take_input(&mut ctx, up), None);
    assert_eq!(addressed_input(ctx.kernel, up).unwrap().0, canvas);
    assert_eq!(addressed_input(ctx.kernel, up).unwrap().2, 0);
    ctx.cpu.write_reg(ArmReg::Lr, 0x8888).unwrap();
    assert_eq!(
        release_capture(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x123400)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x215);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), 0);
    assert_eq!(
        get_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.cpu.write_reg(ArmReg::R0, 777).unwrap();
    assert_eq!(
        release_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x8888);
    assert_eq!(ctx.kernel.controls.get(button).unwrap().pressed, false);
    assert_eq!(addressed_input(ctx.kernel, movement).unwrap().2, 0);
}
#[test]
fn capture_is_thread_owned_and_destroy_clears_it() {
    let mut cpu = tests::scanf_cpu();
    let mut kernel = tests::fresh_kernel();
    let thunk = tests::dummy_thunk();
    kernel.window_classes.insert(123, "Canvas".into());
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 123).unwrap();
    assert_eq!(
        set_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.kernel.current_thread = 1;
    assert_eq!(
        get_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.kernel.current_thread = 0;
    assert_eq!(
        get_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(123)
    );
    discard_window_metadata(&mut ctx, &123).unwrap();
    assert_eq!(
        get_capture(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn wcstoul_handles_the_full_unsigned_range_and_utf16_end_pointer() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    let (mut cpu, mut k, mut d) = setup();
    for (text, base, value, units) in [
        ("  +0x80000000!", 0, 0x8000_0000, 13),
        ("4294967295%", 10, u32::MAX, 10),
        ("4294967296789x", 10, u32::MAX, 13),
        ("-4294967296", 10, 1, 11),
        ("-2", 10, u32::MAX - 1, 2),
        ("0779", 0, 63, 3),
        (" +?", 10, 0, 0),
        ("123", 37, 0, 0),
        ("Z!", 36, 35, 1),
    ] {
        let bytes: Vec<_> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1000, &bytes).unwrap();
        for end in [0x1800, 0] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "wcstoul",
                    &[0x1000, end, base]
                ),
                DispatchOutcome::ReturnedR0(value),
                "{text}"
            );
            if end != 0 {
                assert_eq!(cpu.read_u32_le(end).unwrap(), 0x1000 + 2 * units, "{text}");
            }
        }
    }
}
