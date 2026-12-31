use super::crt_stdio::{
    crt_fclose, crt_fcloseall, crt_fgetc, crt_fgetws, crt_fopen, crt_fputws, crt_fread, crt_fseek,
    crt_ftell,
};
use super::file_find::{
    find_close, find_close_change_notification, find_first_change_notification_w,
    find_first_file_w, find_first_flash_card, find_next_change_notification, find_next_file_w,
    FIND_DATA_NAME_OFF,
};
use super::time_api::{query_performance_counter, query_performance_frequency};
use super::wave_out::{
    deliver_wave_event_completions, retire_wave_buffer, wave_out_break_loop, wave_out_close,
    wave_out_get_id, wave_out_get_position, wave_out_notify, wave_out_reset,
    wave_out_unprepare_header, wave_out_write, FAKE_HWAVEOUT, MM_WOM_CLOSE, MM_WOM_OPEN,
    WAVERR_STILLPLAYING, WAVE_PROC_STACK_BYTES, WHDR_DONE, WHDR_INQUEUE,
};
use super::*;

// These suites share the same test module and fixtures so existing test
// filters continue to select the same paths.
include!("tests/clock.rs");
include!("tests/file_find.rs");
include!("tests/stdio.rs");

#[test]
fn get_string_type_ex_uses_the_fifth_argument_for_extended_flags() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let input: Vec<_> = "A\u{3042}\u{0301}"
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    cpu.write_mem(0x1600, &input).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "GetStringTypeExW",
            &[0, 4, 0x1600, u32::MAX, 0x1700]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u16_le(0x1700).unwrap(), 0x8000);
    assert_eq!(cpu.read_u16_le(0x1702).unwrap(), 0x8020);
    assert_eq!(cpu.read_u16_le(0x1704).unwrap(), 0x0003);
    assert_eq!(cpu.read_u16_le(0x1706).unwrap(), 0);
}

#[test]
fn zero_viewport_reports_the_old_origin_and_rejects_an_unsupported_translation() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let dc = pocket_kernel::gdi::GDI_SCREEN_DC;
    cpu.write_mem(0x1600, &[0xff; 8]).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "SetViewportOrgEx",
            &[dc, 0, 0, 0x1600]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_mem(0x1600, 8).unwrap(), [0; 8]);
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "SetViewportOrgEx",
            &[dc, 12, 0, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(kernel.recorded_error(0), Some(ERROR_NOT_SUPPORTED));
}

#[test]
fn programs_folder_uses_the_image_profile_not_the_standalone_version() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    kernel.pocketpc_version = Some((3, 0, 0));
    let mut check = |kernel: &mut pocket_kernel::KernelState, path: &str| {
        assert_eq!(
            call(
                &mut cpu,
                kernel,
                &mut dispatcher,
                "coredll.dll",
                "SHGetSpecialFolderPathW",
                &[0, 0x1600, 2, 0],
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        let expected: Vec<_> = path
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            cpu.read_mem(0x1600, expected.len() as u32).unwrap(),
            expected
        );
        assert!(kernel.vfs.attributes(path).is_err());
    };
    check(&mut kernel, r"\Windows\Start Menu\Programs");
    for version in [(2, 11, 0), (3, 0, 0)] {
        kernel.ce_version = Some(version);
        check(&mut kernel, r"\Windows\Programs");
    }
    kernel.ce_version = Some((4, 0, 0));
    kernel.registry.set_value(
        r"HKLM\Explorer\Shell Folders",
        "Programs",
        pocket_kernel::registry::RegistryValue::Sz(r"\Windows\Programmes".into()),
    );
    check(&mut kernel, r"\Windows\Programmes");
    kernel.registry.set_value(
        r"HKLM\System\Explorer\Shell Folders",
        "Programs",
        pocket_kernel::registry::RegistryValue::Sz(r"\Custom".into()),
    );
    check(&mut kernel, r"\Custom");
}

#[test]
fn ce6_caller_trust_preserves_legacy_profile_defaults() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (profile, trust) in [(None, 0), (Some((4, 2, 0)), 0), (Some((6, 0, 0)), 2)] {
        kernel.ce_version = profile;
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "CeGetCallerTrust",
                &[],
            ),
            DispatchOutcome::ReturnedR0(trust)
        );
    }
}

#[test]
fn registry_writes_keep_complete_typed_values_and_reject_invalid_publication() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_kernel::registry::RegistryValue;
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    assert!(kernel.registry.create_key(r"HKCU\Software\Typed"));
    let key = kernel.registry.open(r"HKCU\Software\Typed").unwrap();
    let bytes = vec![0x63; 5000];
    cpu.write_mem(0x1800, &bytes).unwrap();
    for kind in [2, 3, 7, 42] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "RegSetValueExW",
                &[key, 0, 0, kind, 0x1800, bytes.len() as u32]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let value = kernel.registry.value(r"HKCU\Software\Typed", "").unwrap();
        assert_eq!(value.type_code(), kind);
        assert_eq!(value.to_bytes(), bytes);
    }
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "RegSetValueExW",
            &[key, 0, 0, 3, 0, 1]
        ),
        DispatchOutcome::ReturnedR0(87)
    );
    assert!(matches!(
        kernel.registry.value(r"HKCU\Software\Typed", ""),
        Some(RegistryValue::Raw { kind: 42, .. })
    ));
}

#[test]
fn resource_descriptor_and_payload_addresses_resolve_to_the_same_data() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.image_base = 0x10000;
    kernel.resources.push(ResourceEntry {
        ty: ResourceKey::Id(10),
        name: ResourceKey::Id(7),
        data_rva: 0x2000,
        native_leaves: vec![
            pocket_pe::resources::ResourceLeaf {
                directory_entry_rva: 0x1000,
                data_rva: 0x2000,
                size: 16,
            },
            pocket_pe::resources::ResourceLeaf {
                directory_entry_rva: 0x1010,
                data_rva: 0x2100,
                size: 24,
            },
        ],
        size: 16,
        codepage: 0,
    });
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (handle, address, size) in [
        (0x11000, 0x12000, 16),
        (0x12000, 0x12000, 16),
        (0x11010, 0x12100, 24),
    ] {
        ctx.cpu.write_reg(ArmReg::R1, handle).unwrap();
        assert_eq!(
            load_resource(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(address)
        );
        assert_eq!(
            sizeof_resource(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(size)
        );
    }
}

#[test]
fn retained_frame_cap_is_obeyed_by_message_pumps_and_sleep() {
    use std::time::{Duration, Instant};
    for boundary in 0..3 {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let fb = pocket_kernel::SYNTHETIC_FRAMEBUFFER_BASE;
        cpu.map_region(fb, 0x1000, pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE)
            .unwrap();
        kernel.framebuffer.resize(2, 2);
        kernel.fb_mapped = true;
        kernel.display_sync.begin_draw(0);
        kernel.framebuffer.directdraw.frame_rate_limit = Some(20);
        let anchor = Instant::now() + Duration::from_secs(60);
        kernel.framebuffer.directdraw.last_present = Some(anchor);
        cpu.write_mem(fb, &[0x1f, 0xf8]).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x8000).unwrap();
        cpu.write_reg(ArmReg::R0, if boundary == 2 { 50 } else { 0x2000 })
            .unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let key = (0, thunk.thunk_va, 0x8000);
        let mut sleep_deadline = None;
        for _ in 0..2 {
            let outcome = match boundary {
                0 => get_message_w(&mut ctx).unwrap(),
                1 => peek_message_w(&mut ctx).unwrap(),
                _ => sleep(&mut ctx).unwrap(),
            };
            assert_eq!(outcome, DispatchOutcome::JumpTo(thunk.thunk_va));
            assert_eq!(
                ctx.kernel.framebuffer.directdraw.pending[&key],
                anchor + Duration::from_millis(50)
            );
            assert_eq!(&ctx.kernel.framebuffer.cpu().unwrap().pixels[..2], &[0, 0]);
            if boundary == 2 {
                let deadline = ctx.kernel.wait_deadlines[&key];
                if let Some(saved) = sleep_deadline {
                    assert_eq!(deadline, saved);
                }
                sleep_deadline = Some(deadline);
            }
        }
        if boundary == 2 {
            // Both original waits have elapsed. Completing the display
            // continuation must not start a fresh 50 ms Sleep afterward.
            ctx.kernel
                .wait_deadlines
                .insert(key, monotonic_ms().saturating_sub(1));
            ctx.kernel
                .framebuffer
                .directdraw
                .pending
                .insert(key, Instant::now() - Duration::from_secs(1));
            assert_eq!(sleep(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
            assert_eq!(
                &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
                &[0x1f, 0xf8]
            );
            assert!(!ctx.kernel.wait_deadlines.contains_key(&key));
            assert!(ctx.kernel.framebuffer.directdraw.pending.is_empty());
        }
    }
}

#[test]
fn single_monitor_reports_guest_dimensions_and_checks_buffer_size() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.framebuffer = pocket_kernel::framebuffer::deferred::DeferredFramebuffer::new(
        pocket_kernel::Framebuffer::new(480, 640),
    )
    .unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 1).unwrap();
    assert_eq!(
        monitor_from_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(PRIMARY_MONITOR)
    );
    for size in [40u32, 104] {
        ctx.cpu.write_mem(0x1800, &[0xa5; 108]).unwrap();
        ctx.cpu.write_mem(0x1800, &size.to_le_bytes()).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, PRIMARY_MONITOR).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 0x1800).unwrap();
        assert_eq!(
            get_monitor_info(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        for (offset, value) in [(12, 480), (16, 640), (28, 480), (32, 640), (36, 1)] {
            assert_eq!(ctx.cpu.read_u32_le(0x1800 + offset).unwrap(), value);
        }
        assert_eq!(ctx.cpu.read_mem(0x1800 + size, 4).unwrap(), [0xa5; 4]);
    }
    ctx.cpu.write_mem(0x1800, &39u32.to_le_bytes()).unwrap();
    assert_eq!(
        get_monitor_info(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 39);
}

#[test]
fn wide_scanf_strings_char_width_suppression_and_narrow_override() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    for (input, format, expected) in [
        ("CAR_INFO_FILE_NAME test.cif", "%s", "CAR_INFO_FILE_NAME"),
        ("été xxx", "%2s", "ét"),
        ("skip value", "%*s %s", "value"),
    ] {
        for (at, text) in [(0x1000, input), (0x1400, format)] {
            let data: Vec<_> = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            cpu.write_mem(at, &data).unwrap();
        }
        cpu.write_mem(0x1800, &[0xa5; 128]).unwrap();
        for (reg, value) in [
            (ArmReg::R0, 0x1000),
            (ArmReg::R1, 0x1400),
            (ArmReg::R2, 0x1800),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(swscanf(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
        let data: Vec<_> = expected
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(ctx.cpu.read_mem(0x1800, data.len() as u32).unwrap(), data);
        assert_eq!(
            ctx.cpu.read_mem(0x1800 + data.len() as u32, 2).unwrap(),
            [0xa5; 2]
        );
    }
    assert_eq!(
        scanf_text_output("é".as_bytes(), false, true, true),
        vec![0xe9, 0]
    );
    assert_eq!(scanf_text_output(b"A", true, false, true), vec![65, 0]);
}

#[test]
fn resource_lookup_normalizes_ascii_names_and_preserves_module_scope_and_ids() {
    let entry = |name: &str, rva: u32| ResourceEntry {
        ty: ResourceKey::Name("TXT".into()),
        name: ResourceKey::Name(name.into()),
        native_leaves: Vec::new(),
        data_rva: rva,
        size: 16,
        codepage: 0,
    };
    let mut kernel = fresh_kernel();
    kernel.resources = vec![entry("NFS.ini", 0x100), entry("NFS.INI", 0x200)];
    let mut module = lifecycle_test_module(0x30000000, 0);
    module.resources = vec![entry("NFS.INI", 0x500)];
    kernel.publish_module(module);
    let ty = ResourceKey::Name("TXT".into());
    assert_eq!(
        lookup_resource(&kernel, 0, &ty, &ResourceKey::Name("NFS.ini".into()))
            .unwrap()
            .0
            .data_rva,
        0x100
    );
    let (found, base) = lookup_resource(
        &kernel,
        0x30000000,
        &ResourceKey::Name("txt".into()),
        &ResourceKey::Name("nfs.ini".into()),
    )
    .unwrap();
    assert_eq!((found.data_rva, base), (0x500, 0x30000000));
    assert!(lookup_resource(&kernel, 0, &ty, &ResourceKey::Id(123)).is_none());
    assert!(lookup_resource(
        &kernel,
        0,
        &ResourceKey::Id(10),
        &ResourceKey::Name("NFS.ini".into())
    )
    .is_none());
    assert!(lookup_resource(&kernel, 0, &ty, &ResourceKey::Name("absent.ini".into())).is_none());
}

#[test]
fn dialog_item_text_reads_utf16_and_routes_subclass_gettext() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    let child = kernel.controls.create(
        FAKE_DIALOG_HWND,
        ControlClass::Edit,
        100,
        "Été🙂".into(),
        0x50000000,
        0,
        0,
        100,
        20,
    );
    kernel.controls.create(
        FAKE_HWND,
        ControlClass::Edit,
        100,
        "Other".into(),
        0x50000000,
        0,
        0,
        100,
        20,
    );
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (capacity, expected) in [(6, 5), (3, 2), (1, 0)] {
        for (reg, value) in [
            (ArmReg::R0, FAKE_DIALOG_HWND),
            (ArmReg::R1, 100),
            (ArmReg::R2, 0x1000),
            (ArmReg::R3, capacity),
        ] {
            ctx.cpu.write_reg(reg, value).unwrap();
        }
        ctx.cpu.write_mem(0x1000, &[0xa5; 16]).unwrap();
        assert_eq!(
            get_dlg_item_text_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(expected)
        );
        let text: Vec<_> = "Été🙂"
            .encode_utf16()
            .take(expected as usize)
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(ctx.cpu.read_mem(0x1000, text.len() as u32).unwrap(), text);
        assert_eq!(
            ctx.cpu.read_mem(0x1000 + text.len() as u32, 2).unwrap(),
            [0xa5; 2]
        );
    }
    for (id, buffer, capacity) in [
        (999, 0x1000, 20),
        (100, 0, 20),
        (100, 0x1000, 0),
        (100, 0x1000, u32::MAX),
    ] {
        for (reg, value) in [
            (ArmReg::R0, FAKE_DIALOG_HWND),
            (ArmReg::R1, id),
            (ArmReg::R2, buffer),
            (ArmReg::R3, capacity),
        ] {
            ctx.cpu.write_reg(reg, value).unwrap();
        }
        ctx.cpu.write_mem(0x1000, &[0xa5; 8]).unwrap();
        assert_eq!(
            get_dlg_item_text_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(ctx.cpu.read_mem(0x1000, 8).unwrap(), [0xa5; 8]);
    }
    ctx.kernel.window_procs.insert(child, 0x45678);
    for (reg, value) in [
        (ArmReg::R0, FAKE_DIALOG_HWND),
        (ArmReg::R1, 100),
        (ArmReg::R2, 0x1000),
        (ArmReg::R3, 24),
        (ArmReg::Lr, 0x12345),
    ] {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
    assert_eq!(
        get_dlg_item_text_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x45678)
    );
    for (reg, value) in [
        (ArmReg::R0, child),
        (ArmReg::R1, 0xd),
        (ArmReg::R2, 24),
        (ArmReg::R3, 0x1000),
        (ArmReg::Lr, 0x12345),
    ] {
        assert_eq!(ctx.cpu.read_reg(reg).unwrap(), value);
    }
}

#[test]
fn top_level_neighbours_follow_z_order_without_treating_owners_as_parents() {
    let mut kernel = fresh_kernel();
    for (hwnd, style, parent) in [
        (0x101, 0x90000000, 0),     // desktop
        (0x102, 0x80000000, 0),     // hidden helper remains enumerable
        (0x103, 0x90000000, 0x102), // owned top-level popup
        (0x104, 0x90000000, 0),     // taskbar
        (0x105, 0x50000000, 0x103), // child is not a top-level sibling
    ] {
        kernel.window_classes.insert(hwnd, "Window".into());
        kernel.window_styles.insert(hwnd, (style, 0));
        kernel.window_parents.insert(hwnd, parent);
    }
    kernel.shell_registration.desktop = Some(0x101);
    kernel.window_aux.classic.z_order = vec![0x101, 0x102, 0x103, 0x104];
    assert_eq!(related_window(&kernel, 0, 5), 0x104);
    assert_eq!(related_window(&kernel, 0x104, 2), 0x103);
    assert_eq!(related_window(&kernel, 0x103, 2), 0x102);
    assert_eq!(related_window(&kernel, 0x102, 2), 0x101);
    assert_eq!(related_window(&kernel, 0x101, 2), 0);
    assert_eq!(related_window(&kernel, 0x103, 0), 0x104);
    assert_eq!(related_window(&kernel, 0x103, 1), 0x101);
    assert_eq!(related_window(&kernel, 0x103, 3), 0x104);
    assert_eq!(related_window(&kernel, 0x103, 4), 0x102);
    assert_eq!(related_window(&kernel, 0x103, 5), 0x105);
    assert_eq!(related_window(&kernel, 0, 2), 0);
    assert_eq!(related_window(&kernel, 0x999, 2), 0);
}

#[test]
fn show_window_raises_an_older_native_window_above_a_newer_peer() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let main = 0xdead1000;
    let overlay = 0xdead1001;
    for (hwnd, color) in [(main, 0x07e0), (overlay, 0xffff)] {
        let dc = kernel.gdi.create_memory_dc();
        let bitmap = kernel.gdi.create_compatible_bitmap(20, 20);
        kernel.gdi.select_into(dc, bitmap);
        Surface::Bitmap(kernel.gdi.bitmap_mut(bitmap).unwrap()).fill_rect(0, 0, 20, 20, color);
        kernel.window_dcs.insert(hwnd, dc);
        kernel.window_rects.insert(hwnd, (0, 0, 20, 20));
        kernel.window_styles.insert(hwnd, (0x1000_0000, 0));
        kernel.window_visibility.insert(hwnd, true);
        kernel.window_procs.insert(hwnd, 0x10000);
        raise_window_panels(&mut kernel, hwnd);
    }
    kernel.activate_preserving_focus(overlay);
    // Activation is covered by window_activation_tests; this checks z-order.
    kernel.controls.focus = main;
    let pixel = |kernel: &KernelState| {
        let offset = ((5 * kernel.framebuffer.width + 5) * 2) as usize;
        let pixels = &kernel.framebuffer.resident_cpu().unwrap().pixels;
        u16::from_le_bytes([pixels[offset], pixels[offset + 1]])
    };
    kernel.present_window_surfaces();
    assert_eq!(pixel(&kernel), 0xffff);

    cpu.write_reg(ArmReg::R0, main).unwrap();
    cpu.write_reg(ArmReg::R1, 1).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        show_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    let dc = ctx.kernel.window_dcs[&main];
    let bitmap = ctx.kernel.gdi.dc(dc).unwrap().selected_bitmap.unwrap();
    Surface::Bitmap(ctx.kernel.gdi.bitmap_mut(bitmap).unwrap()).fill_rect(0, 0, 20, 20, 0x001f);
    ctx.kernel.present_window_surfaces();
    assert_eq!(pixel(ctx.kernel), 0x001f);
    assert_eq!(classic_window::window_at(ctx.kernel, 5, 5), Some(main));

    validate_window_paint(ctx.kernel, main);
    queue_window_paint(ctx.kernel, overlay);
    let paint = (overlay, WM_PAINT, 0, 0);
    assert!(!posted_message_belongs_to(ctx.kernel, &paint, 0));
    assert!(invalidated_window_paint(&mut ctx, 0, 0, 0).is_none());
    assert!(ctx.kernel.gdi.pending_window_updates.contains_key(&overlay));

    ctx.cpu.write_reg(ArmReg::R0, main).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        show_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(posted_message_belongs_to(ctx.kernel, &paint, 0));
    assert_eq!(invalidated_window_paint(&mut ctx, 0, 0, 0), Some(paint));
}

#[test]
fn set_window_pos_puts_a_topmost_popup_above_an_existing_native_window() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let popup = 0xdead1001;
    let browser = 0xdead1003;
    for (hwnd, style, color) in [(popup, 0, 0x07e0), (browser, 0x1000_0000, 0xf800)] {
        let dc = kernel.gdi.create_memory_dc();
        let bitmap = kernel.gdi.create_compatible_bitmap(20, 20);
        kernel.gdi.select_into(dc, bitmap);
        Surface::Bitmap(kernel.gdi.bitmap_mut(bitmap).unwrap()).fill_rect(0, 0, 20, 20, color);
        kernel.window_dcs.insert(hwnd, dc);
        kernel.window_rects.insert(hwnd, (0, 0, 20, 20));
        kernel.window_styles.insert(hwnd, (style, 0));
        kernel.window_visibility.insert(hwnd, style != 0);
        kernel.window_procs.insert(hwnd, 0x10000);
    }
    kernel.activate_preserving_focus(browser);
    assert_eq!(classic_window::window_at(&kernel, 5, 5), Some(browser));
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    apply_window_pos_values(&mut ctx, [popup, u32::MAX, 0, 0, 20, 20, 0x40]);
    assert_eq!(ctx.kernel.active_window(), popup);
    assert_eq!(classic_window::window_at(ctx.kernel, 5, 5), Some(popup));
    ctx.kernel.present_window_surfaces();
    let offset = ((5 * ctx.kernel.framebuffer.width + 5) * 2) as usize;
    assert_eq!(
        &ctx.kernel.framebuffer.resident_cpu().unwrap().pixels[offset..offset + 2],
        &0x07e0_u16.to_le_bytes()
    );
}

#[test]
fn system_colors_validate_batches_and_update_saved_selections() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    kernel.window_procs.insert(12, 0x1234);
    kernel.window_procs.insert(13, 0x1234);
    let brush = kernel.gdi.system_brush(5);
    let dc = kernel.gdi.create_memory_dc();
    kernel.gdi.select_into(dc, brush);
    kernel.gdi.save_dc(dc).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 2).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0x1010).unwrap();
    ctx.cpu
        .write_mem(0x1000, &[5, 0, 0, 0x40, 99, 0, 0, 0])
        .unwrap();
    ctx.cpu
        .write_mem(0x1010, &[1, 2, 3, 0, 4, 5, 6, 0])
        .unwrap();
    assert_eq!(
        set_sys_colors(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.gdi.system_color(5), 0xffffff);
    assert!(ctx.kernel.posted_messages.is_empty());
    ctx.cpu.write_mem(0x1004, &13u32.to_le_bytes()).unwrap();
    assert_eq!(
        set_sys_colors(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.kernel.gdi.system_brush(5), brush);
    assert_eq!(ctx.kernel.gdi.system_color(13), 0x060504);
    assert_eq!(class_background_color(&ctx, 6), Some(0x030201));
    assert_eq!(ctx.kernel.gdi.dc(dc).unwrap().brush_color, 0x030201);
    assert!(ctx.kernel.gdi.restore_dc(dc, -1));
    assert_eq!(ctx.kernel.gdi.dc(dc).unwrap().brush_color, 0x030201);
    assert_eq!(
        ctx.kernel
            .posted_messages
            .iter()
            .filter(|m| m.1 == 0x15)
            .map(|m| m.0)
            .collect::<Vec<_>>(),
        [12, 13]
    );
}

#[test]
fn all_keys_temporarily_bypasses_registered_hotkeys() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel
        .window_aux
        .hotkeys
        .push(pocket_kernel::window_aux::HotKey {
            window: 2,
            thread: 0,
            id: 1,
            modifiers: 0,
            key: 0xc1,
        });
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let event = InputEvent::KeyDown { vk: 0xc1 };
    for capture in [false, true, false] {
        ctx.cpu.write_reg(ArmReg::R0, u32::from(capture)).unwrap();
        assert_eq!(all_keys(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
        assert_eq!(
            matches!(local_hotkey(ctx.kernel, event), InputEvent::KeyDown { .. }),
            capture
        );
    }
}

#[test]
fn navigator_rendering_system_colors_and_cached_brushes_agree() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (index, color) in [
        (2, 0x00800000),
        (3, 0x00c8c8c8),
        (4, 0x00c8c8c8),
        (5, 0x00ffffff),
        (6, 0),
        (7, 0),
        (9, 0x00ffffff),
        (13, 0x00ff0000),
        (14, 0x00ffffff),
        (15, 0x00c8c8c8),
        (16, 0x00808080),
        (18, 0),
        (19, 0),
        (20, 0x00ffffff),
    ] {
        ctx.cpu.write_reg(ArmReg::R0, index | 0x40000000).unwrap();
        assert_eq!(
            get_sys_color(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(color)
        );
        let DispatchOutcome::ReturnedR0(brush) = get_sys_color_brush(&mut ctx).unwrap() else {
            panic!()
        };
        assert_eq!(ctx.kernel.gdi.brush(brush).unwrap().color, color);
        assert!(ctx.kernel.gdi.delete(brush));
        assert_eq!(ctx.kernel.gdi.brush(brush).unwrap().color, color);
        ctx.cpu.write_reg(ArmReg::R0, index).unwrap();
        assert_eq!(
            get_sys_color_brush(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(brush)
        );
    }
}

#[test]
fn default_dialog_proc_delivers_init_once_and_restores_its_caller() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    kernel.window_extra.insert((FAKE_DIALOG_HWND, 4), 0x5000);
    for (r, v) in [
        (ArmReg::R0, FAKE_DIALOG_HWND),
        (ArmReg::R1, WM_INITDIALOG),
        (ArmReg::R2, 7),
        (ArmReg::R3, 8),
        (ArmReg::Sp, 0x9000),
        (ArmReg::Lr, 0x1234),
    ] {
        cpu.write_reg(r, v).unwrap();
    }
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        def_dlg_proc_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x5000)
    );
    ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
    assert_eq!(
        def_dlg_proc_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x1234);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), 7);
    assert!(ctx.kernel.dialog_callbacks.defaults.is_empty());
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 59393).unwrap();
    assert_eq!(
        get_dlg_item(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn modeless_child_dialog_client_is_a_pointer_target_without_window_rect() {
    use pocket_kernel::controls::DialogPanel;
    let mut kernel = fresh_kernel();
    kernel.activate_preserving_focus(FAKE_HWND);
    kernel.window_rects.insert(FAKE_HWND, (0, 0, 240, 320));
    kernel.window_procs.insert(FAKE_HWND, 0x4000);
    kernel.window_visibility.insert(FAKE_HWND, true);
    kernel
        .window_styles
        .insert(FAKE_DIALOG_HWND, (0x5000_0000, 0));
    kernel.window_parents.insert(FAKE_DIALOG_HWND, FAKE_HWND);
    kernel.window_visibility.insert(FAKE_DIALOG_HWND, true);
    kernel.controls.add_panel(DialogPanel {
        hwnd: FAKE_DIALOG_HWND,
        x: 20,
        y: 30,
        w: 100,
        h: 90,
        border: true,
        caption: Some("Panel".into()),
        visible: true,
        ok_pressed: false,
        caption_height: None,
        caption_command: Some(1),
        caption_help: false,
    });
    let ev = InputEvent::PointerUp { x: 25, y: 50 };
    assert_eq!(
        addressed_input(&kernel, ev),
        Some((FAKE_DIALOG_HWND, WM_LBUTTONUP, 0, (5 << 16) | 4))
    );
    // Outside client bounds (including the caption), or a hidden child,
    // continues to the actual ancestor rather than a stale dialog target.
    assert_eq!(
        addressed_input(&kernel, InputEvent::PointerUp { x: 25, y: 32 })
            .unwrap()
            .0,
        FAKE_HWND
    );
    kernel.window_visibility.insert(FAKE_DIALOG_HWND, false);
    kernel.controls.panel_mut(FAKE_DIALOG_HWND).unwrap().visible = false;
    assert_eq!(addressed_input(&kernel, ev).unwrap().0, FAKE_HWND);
    kernel.window_visibility.insert(FAKE_DIALOG_HWND, true);
    kernel.controls.panel_mut(FAKE_DIALOG_HWND).unwrap().visible = true;
    // An owned popup outside the active child tree cannot intercept taps.
    kernel
        .window_styles
        .insert(FAKE_DIALOG_HWND, (0x9000_0000, 0));
    assert_eq!(addressed_input(&kernel, ev).unwrap().0, FAKE_HWND);
    // Empty overlapping dialogs use the same raised panel order as paint.
    kernel
        .window_styles
        .insert(FAKE_DIALOG_HWND, (0x5000_0000, 0));
    let other = FAKE_DIALOG_HWND + 1;
    let mut panel = kernel.controls.panel(FAKE_DIALOG_HWND).unwrap().clone();
    panel.hwnd = other;
    kernel.controls.add_panel(panel);
    kernel.window_styles.insert(other, (0x5000_0000, 0));
    kernel.window_parents.insert(other, FAKE_HWND);
    assert_eq!(addressed_input(&kernel, ev).unwrap().0, other);
    kernel.controls.raise_panel(FAKE_DIALOG_HWND);
    assert_eq!(addressed_input(&kernel, ev).unwrap().0, FAKE_DIALOG_HWND);
}

#[test]
fn subclassed_control_receives_pointer_before_base_notifications() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let hwnd = kernel.controls.create(
        FAKE_HWND,
        ControlClass::Button,
        77,
        "Drive".into(),
        0x5000_0000,
        30,
        40,
        90,
        40,
    );
    kernel.window_procs.insert(hwnd, 0x4100);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let down = InputEvent::PointerDown { x: 35, y: 46 };
    assert!(controls_take_input(&mut ctx, down).is_none());
    assert!(!ctx.kernel.controls.get(hwnd).unwrap().pressed);
    assert_eq!(
        addressed_input(ctx.kernel, down),
        Some((hwnd, 0x201, 1, (6 << 16) | 5))
    );
    // Forwarding to the saved system procedure performs the base action
    // once, in the control's coordinates, and posts its notification.
    control_message(&mut ctx, hwnd, 0x201, 1, (6 << 16) | 5).unwrap();
    assert!(ctx.kernel.controls.get(hwnd).unwrap().pressed);
    control_message(&mut ctx, hwnd, 0x202, 0, (6 << 16) | 5).unwrap();
    assert_eq!(
        ctx.kernel.posted_messages.pop_front(),
        Some((FAKE_HWND, WM_COMMAND, 77, hwnd))
    );
    assert!(ctx.kernel.posted_messages.is_empty());
    ctx.kernel.window_procs.remove(&hwnd);
    assert!(matches!(controls_take_input(&mut ctx, down), Some(None)));
    assert!(ctx.kernel.controls.get(hwnd).unwrap().pressed);
}

#[test]
fn listview_next_item_enumeration_terminates_and_filters_selection() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let hwnd = kernel.controls.create(
        FAKE_HWND,
        ControlClass::ListView,
        1,
        String::new(),
        0x5000_0001,
        0,
        0,
        100,
        100,
    );
    let c = kernel.controls.get_mut(hwnd).unwrap();
    c.list_items = vec![
        ("First".into(), 1),
        ("Second".into(), 2),
        ("Third".into(), 3),
    ];
    c.list_selected = Some(1);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (start, flags, expected) in [
        (u32::MAX, 0, 0),
        (0, 0, 1),
        (1, 0, 2),
        (2, 0, u32::MAX),
        (u32::MAX, 2, 1),
        (1, 2, u32::MAX),
        (100, 0, u32::MAX),
    ] {
        assert_eq!(
            control_message(&mut ctx, hwnd, 0x100c, start, flags).unwrap(),
            expected
        );
    }
    assert_eq!(control_message(&mut ctx, hwnd, 0x1042, 100, 0).unwrap(), 1);
    ctx.kernel.controls.get_mut(hwnd).unwrap().list_selected = None;
    assert_eq!(
        control_message(&mut ctx, hwnd, 0x100c, u32::MAX, 2).unwrap(),
        u32::MAX
    );
    assert_eq!(
        control_message(&mut ctx, hwnd, 0x100c, u32::MAX, 0).unwrap(),
        0
    );
}

#[test]
fn listview_rows_font_and_subclass_keep_system_procedure() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    cpu.map_region(0x2000, 4096, Prot::READ | Prot::WRITE)
        .unwrap();
    let hwnd = kernel.controls.create(
        FAKE_HWND,
        ControlClass::ListView,
        1558,
        String::new(),
        0x5000_0000,
        0,
        0,
        100,
        100,
    );
    kernel.wnd_proc = 0x4100;
    kernel.dynamic_exports.insert(
        0x1000_0000,
        [("DefWindowProcW".to_string(), 0x7000_1000)].into(),
    );
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        control_message(&mut ctx, hwnd, 0x31, 0, 0).unwrap(),
        STOCK_SYSTEM_FONT
    );
    control_message(&mut ctx, hwnd, 0x30, STOCK_SYSTEM_FONT, 0).unwrap();
    let mut item = [0u8; 36];
    item[..4].copy_from_slice(&5u32.to_le_bytes());
    item[20..24].copy_from_slice(&0x2100u32.to_le_bytes());
    item[32..36].copy_from_slice(&42u32.to_le_bytes());
    ctx.cpu.write_mem(0x2000, &item).unwrap();
    let text: Vec<u8> = "Navigate"
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    ctx.cpu.write_mem(0x2100, &text).unwrap();
    assert_eq!(
        control_message(&mut ctx, hwnd, 0x104d, 0, 0x2000).unwrap(),
        0
    );
    assert_eq!(control_message(&mut ctx, hwnd, 0x1004, 0, 0).unwrap(), 1);
    assert_eq!(
        ctx.kernel.controls.get(hwnd).unwrap().list_items[0],
        ("Navigate".to_string(), 42)
    );
    ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, (-4i32) as u32).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0x4200).unwrap();
    assert_eq!(
        set_window_long_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x7000_1000)
    );
    assert_eq!(
        get_window_long_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x4200)
    );
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 5).unwrap();
    assert_eq!(
        get_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(hwnd)
    );
    ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 2).unwrap();
    assert_eq!(
        get_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn english_phrase_fallback_writes_text_and_guards_capacity() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    cpu.map_region(0x2000, 4096, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(0x2000, b"Navigate\0").unwrap();
    let thunk = Thunk {
        dll: "language.dll".to_string(),
        friendly_name: Some("LANG_GetPhrase".to_string()),
        binding: ImportBinding::Name("LANG_GetPhrase".to_string()),
        ..dummy_thunk()
    };
    let mut dispatcher = WinCeDispatcher::new();
    for (capacity, expected) in [
        (4, b"Nav\0".as_slice()),
        (1, b"\0".as_slice()),
        (0, b"".as_slice()),
    ] {
        cpu.write_mem(0x2100, &[0xaa; 16]).unwrap();
        for (reg, value) in [
            (ArmReg::R0, 0x2000),
            (ArmReg::R1, 0x2100),
            (ArmReg::R2, capacity),
            (ArmReg::R3, 0),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        assert_eq!(
            pocket_kernel::Dispatcher::dispatch(&mut dispatcher, &mut cpu, &thunk, &mut kernel)
                .unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        let bytes = cpu.read_mem(0x2100, 16).unwrap();
        assert_eq!(&bytes[..expected.len()], expected);
        assert!(bytes[expected.len()..].iter().all(|b| *b == 0xaa));
    }
}

#[test]
fn thread_messages_do_not_call_an_application_window_proc() {
    let mut kernel = fresh_kernel();
    kernel.wnd_proc = 0x4000;
    let mut cpu = StubCpu::new();
    cpu.map_region(0x2000, 4096, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut message = [0u8; 28];
    message[4..8].copy_from_slice(&0x400u32.to_le_bytes());
    cpu.write_mem(0x2000, &message).unwrap();
    cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(ctx.kernel.message_frames.is_empty());
}

#[test]
fn desktop_parent_chain_terminates() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    for hwnd in [0, FAKE_DESKTOP_HWND] {
        cpu.write_reg(ArmReg::R0, hwnd).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            get_parent(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
    }
}

#[test]
fn modeless_dialog_show_waits_for_initializer_and_honors_explicit_visibility() {
    for explicit_show in [None, Some(false), Some(true)] {
        let mut kernel = fresh_kernel();
        let mut cpu = scanf_cpu();
        let mut template = [0u8; 64];
        template[..4].copy_from_slice(&WS_VISIBLE.to_le_bytes());
        template[14..16].copy_from_slice(&100i16.to_le_bytes());
        template[16..18].copy_from_slice(&80i16.to_le_bytes());
        cpu.write_mem(0x2000, &template).unwrap();
        for (reg, value) in [
            (ArmReg::R0, 0),
            (ArmReg::R1, 0x2000),
            (ArmReg::R2, 0),
            (ArmReg::R3, 0x4000),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        let sp = cpu.read_reg(ArmReg::Sp).unwrap();
        cpu.write_mem(sp, &0u32.to_le_bytes()).unwrap();
        kernel.framebuffer.cpu_mut().unwrap().pixels.fill(0x55);
        let previous = kernel.framebuffer.cpu_mut().unwrap().pixels.clone();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            create_dialog_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x4000)
        );
        let hwnd = ctx.kernel.dialog_callbacks.hwnd;
        assert!(!window_is_visible(ctx.kernel, hwnd));
        ctx.kernel.composite_controls();
        assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, previous);
        if let Some(show) = explicit_show {
            ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
            ctx.cpu.write_reg(ArmReg::R1, u32::from(show)).unwrap();
            show_window(&mut ctx).unwrap();
            assert_eq!(window_is_visible(ctx.kernel, hwnd), show);
        }
        ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
        assert_eq!(
            create_dialog_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(hwnd)
        );
        assert_eq!(
            window_is_visible(ctx.kernel, hwnd),
            explicit_show.unwrap_or(true)
        );
    }
}

#[test]
fn nested_modeless_dialogs_keep_parent_panel_and_return_each_hwnd() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    cpu.map_region(0x2000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x8000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    // Two valid empty DLGTEMPLATEs: a hidden parent and visible child.
    for (address, style) in [(0x2000, 0u32), (0x2100, 0x5000_0000u32)] {
        let mut template = [0u8; 64];
        template[..4].copy_from_slice(&style.to_le_bytes());
        template[14..16].copy_from_slice(&100i16.to_le_bytes());
        template[16..18].copy_from_slice(&80i16.to_le_bytes());
        cpu.write_mem(address, &template).unwrap();
    }
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (sp, template, parent, callback, lr) in [
        (0x8800, 0x2000, 0, 0x4000, 0x1234),
        (0x8700, 0x2100, FAKE_DIALOG_HWND, 0x4100, 0x4568),
    ] {
        for (reg, value) in [
            (ArmReg::Sp, sp),
            (ArmReg::R0, 0),
            (ArmReg::R1, template),
            (ArmReg::R2, parent),
            (ArmReg::R3, callback),
            (ArmReg::Lr, lr),
        ] {
            ctx.cpu.write_reg(reg, value).unwrap();
        }
        ctx.cpu.write_mem(sp, &0u32.to_le_bytes()).unwrap();
        assert_eq!(
            create_dialog_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(callback)
        );
    }
    let child = ctx.kernel.dialog_callbacks.hwnd;
    assert_ne!(child, FAKE_DIALOG_HWND);
    assert_eq!(ctx.kernel.window_extra[&(FAKE_DIALOG_HWND, 4)], 0x4000);
    assert_eq!(ctx.kernel.window_extra[&(child, 4)], 0x4100);
    assert!(!ctx.kernel.controls.panel(FAKE_DIALOG_HWND).unwrap().visible);
    assert!(!ctx.kernel.controls.panel(child).unwrap().visible);
    assert!(!window_is_visible(ctx.kernel, child));
    ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
    assert_eq!(
        create_dialog_indirect_param_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(child)
    );
    assert!(ctx.kernel.controls.panel(child).unwrap().visible);
    assert_eq!(ctx.kernel.dialog_callbacks.hwnd, FAKE_DIALOG_HWND);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x4568);
    ctx.cpu.write_reg(ArmReg::Sp, 0x8800).unwrap();
    assert_eq!(
        create_dialog_indirect_param_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(FAKE_DIALOG_HWND)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x1234);
    assert!(ctx.kernel.dialog_callbacks.frame.is_none());
    assert!(ctx.kernel.dialog_callbacks.stack.is_empty());
}

#[test]
fn visible_child_of_hidden_dialog_does_not_enter_copilot_early_init() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let parent = FAKE_HWND;
    let child = 0xDEAD_1005;
    kernel.window_styles.insert(parent, (0, 0));
    kernel.window_visibility.insert(parent, false);
    kernel.window_classes.insert(child, "ChildWindow".into());
    kernel.window_styles.insert(child, (0x5000_0000, 0));
    kernel.window_visibility.insert(child, true);
    kernel.window_parents.insert(child, parent);
    cpu.write_reg(ArmReg::R0, child).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        is_window_visible(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    // Showing the parent reveals the child; hiding it does not clear
    // the child's own style, so showing it again reveals the child.
    for (cmd, expected) in [(1, true), (0, false), (1, true)] {
        ctx.cpu.write_reg(ArmReg::R0, parent).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, cmd).unwrap();
        show_window(&mut ctx).unwrap();
        assert_eq!(window_is_visible(ctx.kernel, child), expected);
        assert_eq!(ctx.kernel.window_styles[&child].0, 0x5000_0000);
        assert_eq!(
            ctx.kernel.window_styles[&parent].0 & 0x1000_0000 != 0,
            expected
        );
    }
    // A guest can also change its own visible style via SetWindowLong.
    ctx.cpu.write_reg(ArmReg::R0, child).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, (-16i32) as u32).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0x4000_0000).unwrap();
    set_window_long_w(&mut ctx).unwrap();
    assert!(!window_is_visible(ctx.kernel, child));
}

#[test]
fn window_visibility_follows_all_ancestors_but_not_popup_owner() {
    let mut kernel = fresh_kernel();
    for (hwnd, style, parent) in [
        (FAKE_HWND, 0, 0),
        (0xDEAD_1000, 0x5000_0000, FAKE_HWND),
        (0xDEAD_1001, 0x5000_0000, 0xDEAD_1000),
        (0xDEAD_1002, 0x9000_0000, FAKE_HWND),
    ] {
        kernel.window_styles.insert(hwnd, (style, 0));
        kernel
            .window_visibility
            .insert(hwnd, style & 0x1000_0000 != 0);
        kernel.window_parents.insert(hwnd, parent);
    }
    assert!(!window_is_visible(&kernel, 0xDEAD_1001));
    assert!(window_is_visible(&kernel, 0xDEAD_1002));
    kernel.window_visibility.insert(FAKE_HWND, true);
    assert!(window_is_visible(&kernel, 0xDEAD_1001));
    kernel.window_parents.insert(0xDEAD_1000, 0xDEAD_1001);
    assert!(!window_is_visible(&kernel, 0xDEAD_1001));
}

#[test]
fn window_callbacks_keep_their_thread_across_interleaved_stacks() {
    let mut k = fresh_kernel();
    let frame = |sp, lr| GuestCallFrame {
        args: [0; 4],
        sp,
        lr,
    };
    begin_window_callback(
        &mut k,
        frame(0x450000, 0x33430),
        CreateStage::Create,
        FAKE_HWND,
    );
    k.current_thread = 1;
    select_window_callback_thread(&mut k);
    assert_ne!(k.creation.frame().unwrap().thread, k.current_thread);
    begin_window_callback(
        &mut k,
        frame(0x1fff000, 0x3c194),
        CreateStage::Create,
        0xdead1001,
    );
    k.current_thread = 0;
    select_window_callback_thread(&mut k);
    assert_eq!(k.creation.frame().unwrap().thread, 0);
    assert_eq!(k.creation.frame().unwrap().lr, 0x33430);
    k.current_thread = 1;
    select_window_callback_thread(&mut k);
    assert_eq!(k.creation.frame().unwrap().thread, 1);
    assert_eq!(k.creation.frame().unwrap().lr, 0x3c194);
    finish_window_callback(&mut k);
    k.current_thread = 0;
    select_window_callback_thread(&mut k);
    assert_eq!(k.creation.frame().unwrap().thread, 0);
    assert_eq!(k.creation.hwnd(), FAKE_HWND);
    finish_window_callback(&mut k);
    assert!(k.creation.frame().is_none());
    assert!(k.creation.depth() == 0);
}

#[test]
fn nested_wm_create_callbacks_resume_outer_frame_and_hwnd() {
    let mut k = fresh_kernel();
    let outer = GuestCallFrame {
        args: [11, 12, 13, 14],
        lr: 0x7000,
        sp: 0x0012_f000,
    };
    let inner = GuestCallFrame {
        args: [21, 22, 23, 24],
        lr: 0x7100,
        sp: 0x0012_e000,
    };
    begin_window_callback(&mut k, outer, CreateStage::Create, FAKE_HWND);
    assert!(k.creation.depth() == 0);
    begin_window_callback(&mut k, inner, CreateStage::Create, 0xDEAD_1000);
    assert_eq!(k.creation.depth(), 1);
    assert_eq!(k.creation.frame().unwrap().lr, inner.lr);
    assert_eq!(k.creation.hwnd(), 0xDEAD_1000);
    finish_window_callback(&mut k);
    assert_eq!(k.creation.frame().unwrap().args, outer.args);
    assert_eq!(k.creation.frame().unwrap().sp, outer.sp);
    assert_eq!(k.creation.hwnd(), FAKE_HWND);
    assert_eq!(k.creation.stage(), CreateStage::Create);
    finish_window_callback(&mut k);
    assert!(k.creation.frame().is_none());
    assert_eq!(k.creation.stage(), CreateStage::Idle);
    assert_eq!(k.creation.hwnd(), 0);
    assert!(k.creation.depth() == 0);
}

#[test]
fn nested_create_restores_outer_size_continuation() {
    let mut k = fresh_kernel();
    let frame = GuestCallFrame {
        args: [1, 2, 3, 4],
        lr: 0x7200,
        sp: 0x0012_f000,
    };
    begin_window_callback(&mut k, frame, CreateStage::Size, FAKE_HWND);
    begin_window_callback(&mut k, frame, CreateStage::Create, 0xDEAD_1000);
    finish_window_callback(&mut k);
    assert_eq!(k.creation.stage(), CreateStage::Size);
    assert_eq!(k.creation.hwnd(), FAKE_HWND);
    assert_eq!(k.creation.frame().unwrap().lr, frame.lr);
}

#[test]
fn dialog_static_bitmap_loads_its_template_resource_and_reuses_owned_image() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x5000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    kernel.image_base = 0x2000;
    kernel.resources.push(ResourceEntry {
        ty: ResourceKey::Id(2),
        name: ResourceKey::Id(211),
        native_leaves: Vec::new(),
        data_rva: 0x100,
        size: 48,
        codepage: 0,
    });
    let mut dib = vec![0u8; 48];
    dib[..4].copy_from_slice(&40u32.to_le_bytes());
    dib[4..8].copy_from_slice(&2u32.to_le_bytes());
    dib[8..12].copy_from_slice(&1u32.to_le_bytes());
    dib[12..14].copy_from_slice(&1u16.to_le_bytes());
    dib[14..16].copy_from_slice(&24u16.to_le_bytes());
    dib[40..46].copy_from_slice(&[0, 0, 255, 0, 255, 0]);
    cpu.write_mem(0x2100, &dib).unwrap();
    let mut template = Vec::new();
    template.extend_from_slice(&0x10000000u32.to_le_bytes());
    template.extend_from_slice(&0u32.to_le_bytes());
    for word in [1u16, 0, 0, 20, 20, 0, 0, 0] {
        template.extend_from_slice(&word.to_le_bytes());
    }
    while template.len() % 4 != 0 {
        template.push(0);
    }
    let item_style_offset = template.len();
    template.extend_from_slice(&0x5000000eu32.to_le_bytes());
    template.extend_from_slice(&0u32.to_le_bytes());
    for word in [0u16, 0, 2, 1, 7, 0xffff, 0x82, 0xffff, 211, 0] {
        template.extend_from_slice(&word.to_le_bytes());
    }
    cpu.write_mem(0x1100, &template).unwrap();
    cpu.write_reg(ArmReg::R0, FAKE_MODULE_HANDLE).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    build_dialog_from_template_for(&mut ctx, 0x1100, FAKE_DIALOG_HWND, false).unwrap();
    let image = ctx
        .kernel
        .controls
        .by_id(FAKE_DIALOG_HWND, 7)
        .unwrap()
        .image;
    assert_ne!(image, 0);
    let control = ctx.kernel.controls.by_id(FAKE_DIALOG_HWND, 7).unwrap();
    assert_eq!((control.w, control.h), (2, 1));
    let bitmap = ctx.kernel.gdi.bitmap(image).unwrap();
    assert_eq!((bitmap.width, bitmap.height), (2, 1));
    assert_eq!(&bitmap.pixels[..4], &[0, 0xf8, 0xe0, 7]);
    build_dialog_from_template_for(&mut ctx, 0x1100, FAKE_DIALOG_HWND, false).unwrap();
    assert_eq!(
        ctx.kernel
            .controls
            .by_id(FAKE_DIALOG_HWND, 7)
            .unwrap()
            .image,
        image
    );
    assert_eq!(ctx.kernel.gdi.dialog_bitmaps.len(), 1);
    ctx.cpu
        .write_mem(
            0x1100 + item_style_offset as u32,
            &0x5000004eu32.to_le_bytes(),
        )
        .unwrap();
    build_dialog_from_template_for(&mut ctx, 0x1100, FAKE_DIALOG_HWND, false).unwrap();
    let control = ctx.kernel.controls.by_id(FAKE_DIALOG_HWND, 7).unwrap();
    // REALSIZECONTROL preserves the template rectangle; conversion from
    // dialog units belongs to Dlu, independently of bitmap autosizing.
    assert_eq!(
        (control.w, control.h),
        (
            crate::dlgtemplate::Dlu::default().x_to_px(2),
            crate::dlgtemplate::Dlu::default().y_to_px(1)
        )
    );
    assert_eq!(control.image, image);
}

#[test]
fn modeless_dialog_cannot_reuse_its_unregistered_frame_owner() {
    let mut classes = std::collections::HashMap::new();
    classes.insert(super::FAKE_DIALOG_HWND, "#32770".to_string());
    let parents = std::collections::HashMap::from([(super::FAKE_DIALOG_HWND, super::FAKE_HWND)]);
    let next =
        super::next_top_level_hwnd(&classes, &parents, super::FAKE_DIALOG_HWND, false).unwrap();
    assert_ne!(next, super::FAKE_HWND);
    assert_ne!(next, super::FAKE_DIALOG_HWND);
    classes.insert(next, "#32770".into());
    assert_ne!(
        super::next_top_level_hwnd(&classes, &parents, next, false).unwrap(),
        next
    );
}

#[test]
fn multiple_application_windows_have_distinct_handles() {
    let mut existing = std::collections::HashMap::new();
    let first = super::next_top_level_hwnd(&existing, &Default::default(), 0, false).unwrap();
    assert_eq!(first, super::FAKE_HWND);
    existing.insert(first, "Main".to_string());
    let second = super::next_top_level_hwnd(&existing, &Default::default(), 0, false).unwrap();
    assert_eq!(second, 0xDEAD_1000);
    existing.insert(second, "CoPilotPanel".to_string());
    let third = super::next_top_level_hwnd(&existing, &Default::default(), 0, false).unwrap();
    assert_eq!(third, 0xDEAD_1001);
    assert_ne!(second, third);
}

#[test]
fn copilot_window_long_tracks_style_and_userdata_per_hwnd() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    for hwnd in [super::FAKE_HWND, 0xDEAD_1000] {
        kernel.window_classes.insert(hwnd, "CoPilotWindow".into());
        kernel
            .window_styles
            .insert(hwnd, (0x1000_0000, 0x0000_0080));
        kernel.window_userdata.insert(hwnd, hwnd ^ 0x1234);
        for (index, expected) in [(-16_i32, 0x1000_0000), (-20, 0x80), (-21, hwnd ^ 0x1234)] {
            cpu.write_reg(ArmReg::R0, hwnd).unwrap();
            cpu.write_reg(ArmReg::R1, index as u32).unwrap();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            };
            assert_eq!(
                get_window_long_w(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(expected)
            );
        }
    }
}
#[test]
fn colors_gprs_shell_status_unblocks_host_transport_and_honors_disconnect() {
    use pocket_kernel::internet;
    struct Host;
    impl internet::Backend for Host {
        fn open(
            &self,
            _: &internet::SessionSpec,
        ) -> internet::Result<std::sync::Arc<dyn internet::Client>> {
            Err(12004) // This test exercises shell messages, without network I/O.
        }
    }
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.window_procs.insert(FAKE_HWND, 0x1000);
    let thunk = dummy_thunk();
    kernel.internet = internet::State::with_backend(std::sync::Arc::new(Host));
    let connect = registered_window_message_id("GPRS_CONNECT");
    let status = registered_window_message_id("GPRS_STATUS");
    assert_eq!(connect, 59280); // ID observed in the original Colors client.
    for (gizmondo, request, expected) in [
        (false, 1, (FAKE_HWND, connect, 1, 0)),
        (true, 1, (FAKE_HWND, status, 0x1f9c, 1)),
        (true, 0, (FAKE_HWND, status, 0x1f9d, 0)),
    ] {
        if gizmondo {
            kernel.internet.set_gprs_enabled(true);
        }
        for (reg, value) in [
            (ArmReg::R0, 0xffff),
            (ArmReg::R1, connect),
            (ArmReg::R2, request),
            (ArmReg::R3, 0),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            post_message_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.kernel.posted_messages.pop_front(), Some(expected));
        assert!(ctx.kernel.posted_messages.is_empty());
    }
    // Local window messages with the same ID do not request shell service.
    cpu.write_reg(ArmReg::R0, 123).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    post_message_w(&mut ctx).unwrap();
    assert_eq!(
        ctx.kernel.posted_messages.pop_front(),
        Some((123, connect, 0, 0))
    );
    ctx.kernel.internet.set_gprs_enabled(false);
    ctx.cpu.write_reg(ArmReg::R0, 0xffff).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 1).unwrap();
    post_message_w(&mut ctx).unwrap();
    assert_eq!(
        ctx.kernel.posted_messages.pop_front(),
        Some((FAKE_HWND, status, 0x1f9d, 0))
    );
}
use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot};
use pocket_kernel::{vfs::Access, Heap, KernelState, Thunk};
use pocket_pe::ImportBinding;

#[test]
fn get_version_ex_exports_keep_legacy_sizes_and_reject_short_headers() {
    use pocket_kernel::Dispatcher;

    let address = 0x2100;
    let mut cpu = StubCpu::new();
    cpu.map_region(0x2000, 4096, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    let mut dispatcher = WinCeDispatcher::new();
    let exports = [
        ("GetVersionExW", None, [5, 2, 19208]),
        ("GetVersionExA", Some((4, 20, 1081)), [4, 20, 1081]),
        ("GetVersionEx", None, [5, 2, 19208]),
    ];
    for (index, (name, profile, [major, minor, build])) in exports.into_iter().enumerate() {
        kernel.ce_version = profile;
        let thunk = Thunk {
            thunk_va: 0x7000_0000 + index as u32 * 4,
            binding: ImportBinding::Name(name.into()),
            ..dummy_thunk()
        };
        for (size, written) in [
            (0u32, 20u32),
            (1, 0),
            (4, 0),
            (16, 0),
            (19, 0),
            (20, 20),
            (148, 148),
            (156, 156),
            (276, 276),
            (284, 276),
        ] {
            let mut before = [0xa5; 288];
            before[..4].copy_from_slice(&size.to_le_bytes());
            cpu.write_mem(address, &before).unwrap();
            cpu.write_reg(ArmReg::R0, address).unwrap();
            kernel.set_last_error(123);
            let outcome = dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap();
            let last_error = kernel.recorded_error(kernel.current_thread).unwrap();
            let actual = cpu.read_mem(address, before.len() as u32).unwrap();
            if written == 0 {
                assert_eq!(
                    outcome,
                    DispatchOutcome::ReturnedR0(0),
                    "{name}, size {size}"
                );
                assert_eq!(last_error, ERROR_INVALID_PARAMETER);
                assert_eq!(actual, before);
            } else {
                assert_eq!(
                    outcome,
                    DispatchOutcome::ReturnedR0(1),
                    "{name}, size {size}"
                );
                assert_eq!(last_error, 123);
                let header: Vec<u8> = [written, major, minor, build, 3]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect();
                assert_eq!(&actual[..20], header);
                assert!(actual[20..written as usize].iter().all(|&byte| byte == 0));
                assert_eq!(&actual[written as usize..], &before[written as usize..]);
            }
        }
    }
}

#[test]
fn get_version_ex_checks_the_entire_output_before_writing() {
    let exercise = |cpu: &mut dyn Cpu| {
        let address = 0x2ff0;
        cpu.map_region(0x2000, 8192, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.protect_region(0x3000, 4096, Prot::READ).unwrap();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        for size in [0u32, 20] {
            let mut before = [0xa5; 20];
            before[..4].copy_from_slice(&size.to_le_bytes());
            cpu.write_mem(address, &before).unwrap();
            cpu.write_reg(ArmReg::R0, address).unwrap();
            let mut ctx = CallCtx {
                cpu,
                thunk: &thunk,
                kernel: &mut kernel,
            };
            assert_eq!(
                get_version_ex_w(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_mem(address, 20).unwrap(), before);
            assert_eq!(
                kernel.recorded_error(kernel.current_thread).unwrap(),
                ERROR_INVALID_PARAMETER
            );
        }
    };

    exercise(&mut StubCpu::new());
    #[cfg(feature = "unicorn-tests")]
    exercise(&mut pocket_cpu::unicorn::UnicornCpu::new().unwrap());
}

#[test]
fn guest_volume_apis_update_music_pcm_and_report_the_applied_value() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let tap = kernel.audio.tap();
    tap.drain_into(&mut []);
    let handle = kernel.vfs.open("MAS1:", Access::ReadWrite, false).unwrap();
    let key = kernel.vfs.mp3_stream_key(handle);
    kernel.audio.queue_mas_samples(
        key,
        pocket_kernel::audio::GuestFormat::default(),
        &[12000; 16],
    );
    cpu.write_mem(0x2000, &0x8000_8000u32.to_le_bytes())
        .unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "DeviceIoControl",
            &[handle, 0x001d_1028, 0x2000, 4, 0, 0, 0, 0]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    let mut out = [0; 2];
    tap.drain_into(&mut out);
    assert_eq!(out, [6000, 6000]);
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "waveOutSetVolume",
            &[0, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    tap.drain_into(&mut out);
    assert_eq!(out, [0, 0]);
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "waveOutGetVolume",
            &[0, 0x2004]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x2004, 4).unwrap(), 0u32.to_le_bytes());
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "waveOutGetVolume",
            &[0, 0]
        ),
        DispatchOutcome::ReturnedR0(11)
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "waveOutSetVolume",
            &[99, 0]
        ),
        DispatchOutcome::ReturnedR0(5)
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "waveOutGetDevCaps",
            &[0, 0x2100, 84]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x2150, 4).unwrap(), 14u32.to_le_bytes());
    // WAVE_FORMAT_2S16 must be advertised for applications that check
    // stereo 22.05 kHz support before starting their renderer.
    assert_eq!(cpu.read_mem(0x2148, 4).unwrap(), 0x0fffu32.to_le_bytes());
    assert_eq!(cpu.read_mem(0x214c, 2).unwrap(), 2u16.to_le_bytes());
}

#[test]
fn mixer_cleanup_rejects_null_and_foreign_handles_without_changing_last_error() {
    let (mut cpu, mut kernel, mut dispatcher) = crate::bluetooth::tests::setup();
    kernel.set_last_error(123);
    for handle in [0, 1, 0xdead_0001, u32::MAX] {
        assert_eq!(
            crate::bluetooth::tests::call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "mixerClose",
                &[handle]
            ),
            DispatchOutcome::ReturnedR0(5)
        );
        assert_eq!(kernel.recorded_error(kernel.current_thread), Some(123));
    }
}

#[test]
fn modal_return_preserves_the_saved_handle_after_owner_cleanup() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let owner = 0xdead1234;
    kernel.window_classes.insert(owner, "Owner".into());
    kernel.activate_preserving_focus(owner);
    let thunk = thunk_at(0x70000100);
    cpu.write_mem(0x2000, &[0; 64]).unwrap();
    cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
    cpu.write_reg(ArmReg::R2, owner).unwrap();
    cpu.write_reg(ArmReg::R3, 0x10200).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        dialog_box_indirect_param_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10200)
    );
    let child = ctx.kernel.modal_dialog.as_ref().unwrap().hwnd;
    window_lifecycle::discard_window_metadata(&mut ctx, &owner).unwrap();
    assert!(!ctx.kernel.window_classes.contains_key(&owner));
    assert_eq!(ctx.kernel.active_window(), child);
    ctx.kernel.modal_dialog.as_mut().unwrap().result = Some(7);
    assert_eq!(
        dialog_box_indirect_param_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(7)
    );
    assert_eq!(ctx.kernel.active_window(), owner);
    assert!(!ctx.kernel.window_classes.contains_key(&owner));
    assert_eq!(ctx.kernel.controls.focus, 0);
}

#[test]
fn modal_pump_unwinds_after_destroy_window_without_overriding_end_dialog() {
    for answer in [None, Some(73)] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        kernel.activate_preserving_focus(FAKE_HWND);
        let dialog = thunk_at(0x70000100);
        let destroy = thunk_at(0x70000200);
        let mut template = [0u8; 64];
        template[..4].copy_from_slice(&0x10000000u32.to_le_bytes());
        template[14..16].copy_from_slice(&100i16.to_le_bytes());
        template[16..18].copy_from_slice(&80i16.to_le_bytes());
        cpu.write_mem(0x2000, &template).unwrap();
        cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
        cpu.write_reg(ArmReg::R2, FAKE_HWND).unwrap();
        cpu.write_reg(ArmReg::R3, 0x10200).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x10400).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &dialog,
        };
        assert_modal_stack(ctx.kernel, &[]);
        assert_eq!(
            dialog_box_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x10200)
        );
        let hwnd = ctx.kernel.modal_dialog.as_ref().unwrap().hwnd;
        assert_modal_stack(ctx.kernel, &[hwnd]);
        if let Some(value) = answer {
            ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
            ctx.cpu.write_reg(ArmReg::R1, value).unwrap();
            assert_eq!(
                end_dialog(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(1)
            );
        }
        ctx.thunk = &destroy;
        ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
        for msg in [WM_DESTROY, 0x82] {
            assert_eq!(
                destroy_window(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(0x10200)
            );
            assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), msg);
            assert!(ctx.kernel.modal_dialog.is_some());
        }
        assert_eq!(
            destroy_window(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(!ctx.kernel.window_classes.contains_key(&hwnd));
        assert_modal_stack(ctx.kernel, &[]);
        ctx.thunk = &dialog;
        assert_eq!(
            dialog_box_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(answer.unwrap_or(0))
        );
        assert!(ctx.kernel.modal_dialog.is_none());
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10400);
        assert_modal_stack(ctx.kernel, &[]);
        assert_eq!(ctx.kernel.active_window(), FAKE_HWND);
        assert!(ctx.kernel.controls.panel(hwnd).is_none());
    }
}

#[test]
fn modal_dialog_waits_past_legacy_limit_and_restores_original_call_after_answer() {
    for answer in [Some(7), None] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        kernel.activate_preserving_focus(FAKE_HWND);
        let owner_edit = kernel.controls.create(
            FAKE_HWND,
            ControlClass::Edit,
            93,
            String::new(),
            0x50010000,
            0,
            0,
            40,
            20,
        );
        kernel.controls.focus = owner_edit;
        let thunk = thunk_at(0x70000100);
        let mut template = [0u8; 64];
        template[..4].copy_from_slice(&0x10000000u32.to_le_bytes());
        template[14..16].copy_from_slice(&100i16.to_le_bytes());
        template[16..18].copy_from_slice(&80i16.to_le_bytes());
        cpu.write_mem(0x2000, &template).unwrap();
        for (reg, value) in [
            (ArmReg::R0, 0x10000),
            (ArmReg::R1, 0x2000),
            (ArmReg::R2, FAKE_HWND),
            (ArmReg::R3, 0x10200),
            (ArmReg::Sp, 0x1800),
            (ArmReg::Lr, 0x10400),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        cpu.write_mem(0x1800, &0x55u32.to_le_bytes()).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            dialog_box_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x10200)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_INITDIALOG);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), 0x55);
        // POP {PC} returns to the thunk but leaves LR at the last guest helper.
        ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
        ctx.cpu.write_reg(ArmReg::Lr, 0x566F8).unwrap();
        ctx.kernel.activate_preserving_focus(FAKE_MODAL_HWND);
        ctx.kernel.controls.focus = 0;
        let modal = ctx.kernel.modal_dialog.as_mut().unwrap();
        modal.result = answer;
        modal.spins = MESSAGE_BOX_MAX_SPINS;
        if answer.is_none() {
            ctx.kernel.posted_messages.clear();
            assert_eq!(
                dialog_box_indirect_param_w(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(thunk.thunk_va)
            );
            ctx.kernel.modal_dialog.as_mut().unwrap().result = Some(2);
        }
        assert_eq!(
            dialog_box_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(answer.unwrap_or(2))
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x1800);
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10400);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x2000);
        assert!(ctx.kernel.modal_dialog.is_none());
        assert_eq!(ctx.kernel.active_window(), FAKE_HWND);
        assert_eq!(ctx.kernel.controls.focus, owner_edit);
    }
}

#[test]
fn modal_shell_commands_reach_the_dialog_and_preserve_the_underlying_queue() {
    for (id, in_modal, handled) in [
        (1, true, false),
        (2, true, false),
        (77, true, false),
        (1, false, false),
        (1, true, true),
    ] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        kernel.activate_preserving_focus(FAKE_HWND);
        let thunk = thunk_at(0x70000100);
        let mut template = [0u8; 64];
        template[..4].copy_from_slice(&0x10000000u32.to_le_bytes());
        template[14..16].copy_from_slice(&100i16.to_le_bytes());
        template[16..18].copy_from_slice(&80i16.to_le_bytes());
        cpu.write_mem(0x2000, &template).unwrap();
        for (reg, value) in [
            (ArmReg::R0, 0x10000),
            (ArmReg::R1, 0x2000),
            (ArmReg::R2, FAKE_HWND),
            (ArmReg::R3, 0x10200),
            (ArmReg::Sp, 0x1800),
            (ArmReg::Lr, 0x10400),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        cpu.write_mem(0x1800, &0u32.to_le_bytes()).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            dialog_box_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x10200)
        );
        let hwnd = ctx.kernel.modal_dialog.as_ref().unwrap().hwnd;
        let bar = 0xdead0b01;
        let menu = 0xdead0d01;
        ctx.kernel
            .window_parents
            .insert(bar, if in_modal { hwnd } else { FAKE_HWND });
        ctx.kernel.window_styles.insert(bar, (0x90000000, 0));
        ctx.kernel.window_visibility.insert(bar, true);
        ctx.kernel.gdi.shell_menus.bars.insert(
            bar,
            pocket_kernel::shell_menu::Bar {
                bounds: None,
                close_button: false,
                owner: if in_modal { hwnd } else { FAKE_HWND },
                menu,
                sip: false,
                background: 0xc618,
            },
        );
        ctx.kernel.menu_items.insert(
            menu,
            vec![pocket_kernel::MenuItem {
                id,
                text: "Command".encode_utf16().collect(),
                ..Default::default()
            }],
        );
        ctx.kernel.activate_preserving_focus(bar);
        ctx.kernel.posted_messages.clear();
        let underlying = (FAKE_HWND, WM_COMMAND, 99, 0);
        ctx.kernel.posted_messages.push_back(underlying);
        let y = (ctx.kernel.framebuffer.height - 10) as u16;
        ctx.kernel
            .pending_input
            .push_back(InputEvent::PointerDown { x: 10, y });
        ctx.kernel
            .pending_input
            .push_back(InputEvent::PointerUp { x: 10, y });
        ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
        let outcome = dialog_box_indirect_param_w(&mut ctx).unwrap();
        if !in_modal {
            assert_eq!(outcome, DispatchOutcome::JumpTo(thunk.thunk_va));
            assert!(ctx.kernel.modal_dialog.as_ref().unwrap().result.is_none());
            assert_eq!(ctx.kernel.posted_messages.front(), Some(&underlying));
            assert_eq!(ctx.kernel.posted_messages.len(), 1);
            continue;
        }
        assert_eq!(outcome, DispatchOutcome::JumpTo(0x10200));
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), hwnd);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_COMMAND);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), id);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), 0);
        assert_eq!(ctx.kernel.posted_messages.front(), Some(&underlying));
        // EndDialog is allowed to return any command result; default OK/Cancel
        // also close after an unhandled command, exactly like a child button.
        if handled {
            // A TRUE DialogProc result can reject validation. It must not
            // be treated as the default unhandled OK/Cancel command.
            ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
            assert_eq!(
                dialog_box_indirect_param_w(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(thunk.thunk_va)
            );
            assert!(ctx.kernel.modal_dialog.as_ref().unwrap().result.is_none());
        }
        if id == 77 || handled {
            ctx.kernel.modal_dialog.as_mut().unwrap().result = Some(id);
        }
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert_eq!(
            dialog_box_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(id)
        );
        assert!(ctx.kernel.modal_dialog.is_none());
        assert!(!ctx.kernel.gdi.shell_menus.bars.contains_key(&bar));
        assert!(!ctx.kernel.window_parents.contains_key(&bar));
        assert!(!ctx.kernel.window_styles.contains_key(&bar));
        assert!(ctx.kernel.menu_items.contains_key(&menu)); // borrowed menu
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10400);
        assert_eq!(ctx.kernel.posted_messages.front(), Some(&underlying));
    }
}

#[test]
fn hidden_frame_children_neither_paint_nor_capture_input_and_reshow_preserves_own_style() {
    let mut kernel = fresh_kernel();
    kernel.window_visibility.insert(FAKE_HWND, true);
    let child = kernel.controls.create(
        FAKE_HWND,
        ControlClass::Button,
        1,
        "Visible".into(),
        0x50010000,
        0,
        0,
        50,
        24,
    );
    kernel.controls.focus = child;
    kernel.refresh_control_visibility();
    assert_eq!(kernel.controls.hit_test(10, 10), Some(child));
    kernel.controls.pointer_down(10, 10);
    assert!(kernel.controls.get(child).unwrap().pressed);
    kernel.window_visibility.insert(FAKE_HWND, false);
    kernel.framebuffer.cpu_mut().unwrap().pixels.fill(0x17);
    kernel.composite_controls();
    assert!(kernel
        .framebuffer
        .cpu_mut()
        .unwrap()
        .pixels
        .iter()
        .all(|b| *b == 0x17));
    assert_eq!(kernel.controls.hit_test(10, 10), None);
    assert_eq!(kernel.controls.key_down(13), None);
    assert!(!kernel.controls.get(child).unwrap().pressed);
    assert!(kernel.controls.get(child).unwrap().visible);
    assert!(!window_is_visible(&kernel, child));
    kernel.window_visibility.insert(FAKE_HWND, true);
    // An API query must see the new tree even before the cached render state refreshes.
    assert!(window_is_visible(&kernel, child));
    kernel.composite_controls();
    assert_eq!(kernel.controls.hit_test(10, 10), Some(child));
    assert!(kernel
        .framebuffer
        .resident_cpu()
        .unwrap()
        .pixels
        .iter()
        .any(|b| *b != 0x17));
    kernel.controls.get_mut(child).unwrap().visible = false;
    kernel.window_visibility.insert(FAKE_HWND, false);
    kernel.refresh_control_visibility();
    kernel.window_visibility.insert(FAKE_HWND, true);
    kernel.refresh_control_visibility();
    assert_eq!(kernel.controls.is_visible(child), Some(false));
}

#[test]
fn worker_modal_pump_yields_without_returning_and_retains_callback_context() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000100);
    let mut main = [0; 17];
    main[0] = 0x12345678;
    main[13] = 0x1900;
    main[14] = 0x10400;
    main[15] = 0x10400;
    let mut worker = GuestThread::new(
        0x10200, 0, 0x2000, 0x1000, 0x10300, 0x10400, 0xdead7c00, main,
    );
    worker.started = true;
    kernel.threads.push(worker);
    kernel.current_thread = 1;
    let mut template = [0u8; 64];
    template[..4].copy_from_slice(&0x10000000u32.to_le_bytes());
    template[14..16].copy_from_slice(&100i16.to_le_bytes());
    template[16..18].copy_from_slice(&80i16.to_le_bytes());
    cpu.write_mem(0x2000, &template).unwrap();
    for (reg, value) in [
        (ArmReg::R0, 0x10000),
        (ArmReg::R1, 0x2000),
        (ArmReg::R2, 0),
        (ArmReg::R3, 0x10200),
        (ArmReg::Sp, 0x1800),
        (ArmReg::Lr, 0x10500),
    ] {
        cpu.write_reg(reg, value).unwrap();
    }
    cpu.write_mem(0x1800, &0x55u32.to_le_bytes()).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        dialog_box_indirect_param_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10200)
    );
    assert_eq!(ctx.kernel.window_threads.get(&FAKE_MODAL_HWND), Some(&1));
    // Simulate the guest DialogProc returning; no more posted work.
    ctx.kernel.posted_messages.clear();
    ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::Lr, thunk.thunk_va).unwrap();
    assert_eq!(
        dialog_box_indirect_param_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10400)
    );
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x12345678);
    assert!(ctx.kernel.modal_dialog.is_some());
    let parked = ctx.kernel.threads[0].worker_regs;
    assert_eq!(parked[0], 1);
    assert_eq!(parked[13], 0x1800);
    assert_eq!(parked[15], thunk.thunk_va);
    // Main can finish the operation and signal EndDialog while the
    // dialog thread is parked. Waking it returns to its original caller.
    ctx.cpu.write_reg(ArmReg::R0, FAKE_MODAL_HWND).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 7).unwrap();
    end_dialog(&mut ctx).unwrap();
    ctx.kernel.threads[0].sleep_until_ms = 0;
    for deadline in ctx.kernel.wait_deadlines.values_mut() {
        *deadline = 0;
    }
    assert_eq!(
        resume_worker_reenter(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(thunk.thunk_va))
    );
    assert_eq!(ctx.kernel.current_thread, 1);
    assert_eq!(
        dialog_box_indirect_param_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(7)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10500);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x2000);
    assert!(ctx.kernel.modal_dialog.is_none());
}

#[test]
fn dispatch_message_nested_modal_loop_preserves_both_guest_stacks() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000100);
    kernel.wnd_proc = 0x10200;
    write_synthetic_msg(&mut cpu, 0x1100, WM_PAINT, 7, 8).unwrap();
    write_synthetic_msg(&mut cpu, 0x1200, WM_KEYDOWN, 32, 10).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
    cpu.write_reg(ArmReg::Sp, 0x1900).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x10400).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10200)
    );
    // A native modal dialog starts its own message loop from that WndProc.
    ctx.cpu.write_reg(ArmReg::R0, 0x1200).unwrap();
    ctx.cpu.write_reg(ArmReg::Sp, 0x1600).unwrap();
    ctx.cpu.write_reg(ArmReg::Lr, 0x10500).unwrap();
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10200)
    );
    assert_eq!(ctx.kernel.message_frames[&0].len(), 2);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x1600);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), 32);
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x1200);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10500);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x1600);
    assert_eq!(ctx.kernel.message_frames[&0].len(), 1);
    ctx.cpu.write_reg(ArmReg::Sp, 0x1900).unwrap();
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x1100);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10400);
    assert!(ctx.kernel.message_frames.is_empty());
}

#[test]
fn dispatch_message_restores_nonvolatile_registers_after_a_window_callback() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000100);
    kernel.wnd_proc = 0x10200;
    write_synthetic_msg(&mut cpu, 0x1100, WM_LBUTTONDOWN, 1, 0x00200010).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x10400).unwrap();
    cpu.write_reg(ArmReg::R4, 0x12345678).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10200)
    );
    ctx.cpu.write_reg(ArmReg::R4, 0x00200010).unwrap();
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R4).unwrap(), 0x12345678);
}

#[test]
fn dispatch_message_frames_are_thread_local_and_allow_worker_handoff() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let message_thunk = thunk_at(0x70000100);
    let inside_thunk = thunk_at(0x70000200);
    kernel.wnd_proc = 0x10200;
    write_synthetic_msg(&mut cpu, 0x1100, WM_PAINT, 7, 8).unwrap();
    write_synthetic_msg(&mut cpu, 0x1200, WM_KEYDOWN, 9, 10).unwrap();
    let mut worker = GuestThread::new(0x10300, 0, 0x9000, 0x1000, 0x10600, 0, 0xdead7c00, [0; 17]);
    worker.started = true;
    worker.worker_saved = true;
    worker.worker_regs[13] = 0x1900;
    worker.worker_regs[14] = 0x10500;
    worker.worker_regs[15] = worker.entry;
    kernel.threads.push(worker);
    cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
    cpu.write_reg(ArmReg::Sp, 0x1800).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x10400).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &message_thunk,
    };
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10200)
    );
    let main_frame = *ctx.kernel.message_frames[&0].last().unwrap();
    // Model an API invoked inside the main WndProc. Its callback frame
    // survives the handoff and must not globally block the audio worker.
    ctx.cpu.write_reg(ArmReg::Sp, 0x1700).unwrap();
    ctx.thunk = &inside_thunk;
    ctx.kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        wake_due_worker(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(0x10300))
    );
    assert_eq!(ctx.kernel.current_thread, 1);
    assert_eq!(
        ctx.kernel.message_frames[&0].last().unwrap().sp,
        main_frame.sp
    );
    // The worker can dispatch its own message without taking main's frame.
    ctx.thunk = &message_thunk;
    ctx.cpu.write_reg(ArmReg::R0, 0x1200).unwrap();
    ctx.cpu.write_reg(ArmReg::Sp, 0x1900).unwrap();
    ctx.cpu.write_reg(ArmReg::Lr, 0x10500).unwrap();
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10200)
    );
    assert_eq!(ctx.kernel.message_frames.len(), 2);
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x1200);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x1900);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10500);
    assert!(!ctx.kernel.message_frames.contains_key(&1));
    assert_eq!(
        ctx.kernel.message_frames[&0].last().unwrap().args,
        main_frame.args
    );
    // Returning to main restores its in-WndProc stack first, then its
    // DispatchMessage return restores the original caller's stack/LR.
    assert!(park_worker(&mut ctx, 0).unwrap().is_some());
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x1700);
    // The guest WndProc epilogue unwinds its own locals before returning.
    ctx.cpu.write_reg(ArmReg::Sp, main_frame.sp).unwrap();
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x1100);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x1800);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10400);
    assert!(ctx.kernel.message_frames.is_empty());
}

#[test]
fn scheduler_new_worker_starts_without_a_message_pump() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000100);
    let mut worker = GuestThread::new(0x10200, 0, 0x9000, 0x1000, 0x10300, 0, 0xdead7c00, [0; 17]);
    worker.started = false;
    worker.worker_saved = true;
    worker.worker_regs[13] = 0x8800;
    worker.worker_regs[14] = 0x10300;
    worker.worker_regs[15] = worker.entry;
    kernel.threads.push(worker);
    cpu.write_reg(ArmReg::R0, 0x12345678).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    // CREATE_SUSPENDED remains ineligible.
    assert_eq!(wake_due_worker(&mut ctx).unwrap(), None);
    ctx.kernel.threads[0].started = true;
    // The creator's quantum remains protected, even for a new thread.
    ctx.kernel.worker_preempt_after_ms = u64::MAX;
    assert_eq!(wake_due_worker(&mut ctx).unwrap(), None);
    ctx.kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        wake_due_worker(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(0x10200))
    );
    assert!(!ctx.kernel.threads[0].worker_saved);
    assert_eq!(ctx.kernel.threads[0].saved_regs[0], 0x12345678);
    assert_eq!(ctx.kernel.threads[0].saved_regs[15], thunk.thunk_va);
    // A yielded runnable worker resumes after the main quantum, even
    // when it has no positive Sleep deadline or signalled parked wait.
    park_worker(&mut ctx, 0).unwrap();
    ctx.kernel.worker_preempt_after_ms = u64::MAX;
    assert_eq!(wake_due_worker(&mut ctx).unwrap(), None);
    ctx.kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        wake_due_worker(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(0x10300))
    );
}

#[test]
fn scheduler_signalled_wait_wakes_at_an_api_boundary() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let main_thunk = thunk_at(0x70000100);
    let event = 0xdead7b20;
    kernel.events.insert(
        event,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    let mut worker = GuestThread::new(0x10200, 0, 0x9000, 0x1000, 0x10300, 0, 0xdead7c00, [0; 17]);
    worker.started = true;
    worker.worker_saved = true;
    worker.parked_in_pump = true;
    worker.parked_wait_handles = vec![event];
    worker.worker_regs[0] = event;
    worker.worker_regs[1] = u32::MAX;
    worker.worker_regs[13] = 0x8800;
    worker.worker_regs[14] = 0x10280;
    worker.worker_regs[15] = 0x10300;
    kernel.threads.push(worker);
    kernel.worker_preempt_after_ms = 0;
    assert!(wake_due_worker(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &main_thunk
    })
    .unwrap()
    .is_none());
    kernel.events.get_mut(&event).unwrap().signalled = true;
    kernel.worker_preempt_after_ms = 0;
    cpu.write_reg(ArmReg::R0, 0x12345678).unwrap();
    assert_eq!(
        wake_due_worker(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &main_thunk
        })
        .unwrap(),
        Some(DispatchOutcome::JumpTo(0x10300))
    );
    assert_eq!(kernel.current_thread, 1);
    assert_eq!(kernel.threads[0].saved_regs[0], 0x12345678);
    assert_eq!(kernel.threads[0].saved_regs[15], main_thunk.thunk_va);
    // Readiness never consumes an auto-reset event: the resumed wait does.
    assert!(kernel.events.get(&event).unwrap().signalled);
}

#[test]
fn timed_wait_main_keeps_deadline_and_waits_for_the_worker_acknowledgement() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let main_thunk = thunk_at(0x70000100);
    let worker_thunk = thunk_at(0x70000200);
    let ready = 0xdeade010;
    let request = 0xdeade011;
    kernel.events.insert(
        ready,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    kernel.events.insert(
        request,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: true,
        },
    );
    let mut worker = GuestThread::new(0x10200, 0, 0x9000, 0x1000, 0x10300, 0, 0xdead7c00, [0; 17]);
    worker.started = true;
    worker.worker_saved = true;
    worker.parked_in_pump = true;
    worker.parked_wait_handles = vec![request];
    worker.worker_regs[0] = request;
    worker.worker_regs[1] = u32::MAX;
    worker.worker_regs[13] = 0x8800;
    worker.worker_regs[14] = 0x10280;
    worker.worker_regs[15] = worker_thunk.thunk_va;
    kernel.threads.push(worker);
    cpu.write_reg(ArmReg::R0, ready).unwrap();
    cpu.write_reg(ArmReg::R1, 60000).unwrap();
    cpu.write_reg(ArmReg::R7, 0x12345678).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x10180).unwrap();
    let key = (0, main_thunk.thunk_va, 0x9000);
    assert_eq!(
        wait_for_single_object(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &main_thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(worker_thunk.thunk_va)
    );
    let deadline = kernel.wait_deadlines[&key];
    // Finishing the worker's request wait deliberately yields for fairness.
    assert_eq!(
        wait_for_single_object(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &worker_thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(main_thunk.thunk_va)
    );
    assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), ready);
    assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 60000);
    assert_eq!(cpu.read_reg(ArmReg::R7).unwrap(), 0x12345678);
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x10180);
    assert_eq!(
        wait_for_single_object(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &main_thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(0x10280)
    );
    assert_eq!(kernel.wait_deadlines[&key], deadline);
    // The acknowledgement only arrives on this second worker turn.
    kernel.events.get_mut(&ready).unwrap().signalled = true;
    cpu.write_reg(ArmReg::R0, request).unwrap();
    cpu.write_reg(ArmReg::R1, u32::MAX).unwrap();
    assert_eq!(
        wait_for_single_object(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &worker_thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(main_thunk.thunk_va)
    );
    assert_eq!(
        wait_for_single_object(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &main_thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(!kernel.events.get(&ready).unwrap().signalled);
    assert!(kernel.wait_deadlines.is_empty());
}

#[test]
fn timed_wait_worker_resumes_when_its_deadline_expires_without_a_signal() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000300);
    let event = 0xdeade010;
    kernel.events.insert(
        event,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: false,
        },
    );
    let mut main = [0; 17];
    main[13] = 0x8800;
    main[15] = 0x10100;
    let mut worker = GuestThread::new(
        0x10200, 0, 0x9000, 0x1000, 0x10300, 0x10100, 0xdead7c00, main,
    );
    worker.started = true;
    kernel.threads.push(worker);
    kernel.current_thread = 1;
    cpu.write_reg(ArmReg::R0, event).unwrap();
    cpu.write_reg(ArmReg::R1, 60000).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x10280).unwrap();
    assert_eq!(
        wait_for_single_object(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(0x10100)
    );
    assert!(!worker_is_ready(
        &kernel,
        0,
        &kernel.threads[0],
        monotonic_ms()
    ));
    let key = (1, thunk.thunk_va, 0x9000);
    *kernel.wait_deadlines.get_mut(&key).unwrap() = 0;
    assert!(worker_is_ready(
        &kernel,
        0,
        &kernel.threads[0],
        monotonic_ms()
    ));
    kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        wake_due_worker(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        Some(DispatchOutcome::JumpTo(thunk.thunk_va))
    );
    assert_eq!(
        wait_for_single_object(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    assert_eq!(kernel.threads[0].worker_regs[0], 0x102);
    assert_eq!(kernel.threads[0].worker_regs[15], 0x10280);
    assert!(!kernel.events.get(&event).unwrap().signalled);
    assert!(kernel.wait_deadlines.is_empty());
}

#[test]
fn timed_wait_poll_and_expiry_do_not_restart_the_timeout() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000400);
    let event = 0xdeade010;
    kernel.events.insert(
        event,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: false,
        },
    );
    cpu.write_reg(ArmReg::R0, event).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x102)
    );
    assert!(ctx.kernel.wait_deadlines.is_empty());
    ctx.cpu.write_reg(ArmReg::R1, 60000).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    let key = (0, thunk.thunk_va, 0x9000);
    let deadline = ctx.kernel.wait_deadlines[&key];
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    assert_eq!(ctx.kernel.wait_deadlines[&key], deadline);
    *ctx.kernel.wait_deadlines.get_mut(&key).unwrap() = 0;
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x102)
    );
    assert!(ctx.kernel.wait_deadlines.is_empty());
    ctx.cpu.write_reg(ArmReg::R1, u32::MAX).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    assert!(ctx.kernel.wait_deadlines.is_empty());
}

#[test]
fn timed_wait_multiple_retains_its_index_and_wait_all_consumption() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000500);
    let first = 0xdeade010;
    let second = 0xdeade011;
    for event in [first, second] {
        kernel.events.insert(
            event,
            pocket_kernel::EventObject {
                manual_reset: false,
                signalled: false,
            },
        );
    }
    cpu.write_mem(0x2000, &first.to_le_bytes()).unwrap();
    cpu.write_mem(0x2004, &second.to_le_bytes()).unwrap();
    cpu.write_reg(ArmReg::R0, 2).unwrap();
    cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    cpu.write_reg(ArmReg::R3, 60000).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    *ctx.kernel
        .wait_deadlines
        .get_mut(&(0, thunk.thunk_va, 0x9000))
        .unwrap() = 0;
    assert_eq!(
        wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x102)
    );
    assert!(ctx.kernel.wait_deadlines.is_empty());
    assert_eq!(
        wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    ctx.kernel.events.get_mut(&second).unwrap().signalled = true;
    assert_eq!(
        wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(!ctx.kernel.events.get(&second).unwrap().signalled);
    assert!(ctx.kernel.wait_deadlines.is_empty());
    ctx.cpu.write_reg(ArmReg::R2, 1).unwrap();
    ctx.kernel.events.get_mut(&first).unwrap().signalled = true;
    assert_eq!(
        wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    assert!(ctx.kernel.events.get(&first).unwrap().signalled);
    ctx.kernel.events.get_mut(&second).unwrap().signalled = true;
    assert_eq!(
        wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(!ctx.kernel.events.get(&first).unwrap().signalled);
    assert!(!ctx.kernel.events.get(&second).unwrap().signalled);
    assert!(ctx.kernel.wait_deadlines.is_empty());
}

#[test]
fn kernel_device_id_negotiates_size_and_returns_stable_offsets_and_bytes() {
    use pocket_kernel::device_identity::DeviceIdentity;
    let mut kernel = fresh_kernel();
    let identity = DeviceIdentity::from_hex("0102", "00112233445566778899AABBCCDDEEFF").unwrap();
    identity.save(&mut kernel.registry).unwrap();
    let expected = identity.encode().unwrap();
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (r, v) in [
        (ArmReg::R0, 0x01010054),
        (ArmReg::R1, 0),
        (ArmReg::R2, 0),
        (ArmReg::R3, 0x2000),
    ] {
        ctx.cpu.write_reg(r, v).unwrap();
    }
    ctx.cpu.write_mem(0x9000, &64u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x9004, &0x3000u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x2000, &[0xcc; 64]).unwrap();
    ctx.cpu.write_mem(0x2000, &0u32.to_le_bytes()).unwrap();
    ctx.cpu
        .write_mem(0x3000, &0xdeadbeefu32.to_le_bytes())
        .unwrap();
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(122)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x2000).unwrap(), expected.len() as u32);
    assert_eq!(ctx.cpu.read_mem(0x2004, 60).unwrap(), vec![0xcc; 60]);
    assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap(), 0xdeadbeef);
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        ctx.cpu.read_mem(0x2000, expected.len() as u32).unwrap(),
        expected
    );
    assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap(), 40);
    assert_eq!(ctx.cpu.read_u32_le(0x2004).unwrap(), 20);
    assert_eq!(ctx.cpu.read_u32_le(0x200c).unwrap(), 24);
    assert_eq!(ctx.cpu.read_mem(0x2000 + 40, 24).unwrap(), vec![0xcc; 24]);
    // Header-only clients retry using the required size in dwSize.
    ctx.cpu.write_mem(0x2000, &20u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x9000, &20u32.to_le_bytes()).unwrap();
    ctx.cpu
        .write_mem(0x3000, &0xdeadbeefu32.to_le_bytes())
        .unwrap();
    let payload = ctx.cpu.read_mem(0x2004, 60).unwrap();
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x2000).unwrap(), expected.len() as u32);
    assert_eq!(ctx.cpu.read_mem(0x2004, 60).unwrap(), payload);
    assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap(), 0xdeadbeef);
    ctx.cpu.write_mem(0x9000, &64u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x3000, &40u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x2000, &20u32.to_le_bytes()).unwrap();
    let unchanged = ctx.cpu.read_mem(0x2004, 60).unwrap();
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x2000).unwrap(), 40);
    assert_eq!(ctx.cpu.read_mem(0x2004, 60).unwrap(), unchanged);
    assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap(), 40);
    ctx.cpu.write_mem(0x9004, &0u32.to_le_bytes()).unwrap();
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_mem(0x2000, 40).unwrap(), expected);
    ctx.cpu.write_mem(0x2000, &[0xcc; 64]).unwrap();
    ctx.cpu.write_mem(0x2000, &16u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x9000, &16u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x9004, &0x3000u32.to_le_bytes()).unwrap();
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_mem(0x2000, 16).unwrap(), identity.platform);
    assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap(), 16);
    assert_eq!(ctx.cpu.read_mem(0x2010, 48).unwrap(), vec![0xcc; 48]);
}

#[test]
fn kernel_device_id_rejects_bad_buffers_and_unknown_requests_without_writes() {
    let mut kernel = fresh_kernel();
    let mut cpu = scanf_cpu();
    cpu.map_region(0x6000, 4096, Prot::READ).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (code, input, out, cap, returned, error) in [
        (0x1234u32, 0u32, 0x2000u32, 64u32, 0x3000u32, 50u32),
        (0x01010054, 1, 0x2000, 64, 0x3000, 87),
        (0x01010054, 0, 0, 64, 0x3000, 87),
        (0x01010054, 0, 0x2000, 3, 0x3000, 122),
        (0x01010054, 0, 0x2000, 20, 0x3000, 122),
        (0x01010054, 0, 0x6000, 64, 0x3000, 87),
        (0x01010054, 0, 0x2000, 64, 0x6000, 87),
    ] {
        ctx.cpu.write_mem(0x2000, &[0xcc; 64]).unwrap();
        ctx.cpu.write_mem(0x2000, &64u32.to_le_bytes()).unwrap();
        let before = ctx.cpu.read_mem(0x2000, 64).unwrap();
        ctx.cpu
            .write_mem(0x3000, &0xdeadbeefu32.to_le_bytes())
            .unwrap();
        for (r, v) in [
            (ArmReg::R0, code),
            (ArmReg::R1, input),
            (ArmReg::R2, 0),
            (ArmReg::R3, out),
        ] {
            ctx.cpu.write_reg(r, v).unwrap();
        }
        ctx.cpu.write_mem(0x9000, &cap.to_le_bytes()).unwrap();
        ctx.cpu.write_mem(0x9004, &returned.to_le_bytes()).unwrap();
        assert_eq!(
            kernel_io_control(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            get_last_error(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(error)
        );
        assert_eq!(ctx.cpu.read_mem(0x2000, 64).unwrap(), before);
        assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap(), 0xdeadbeef);
    }
}

#[test]
fn crt_search_wide_character_includes_terminator_and_stops_at_it() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (text, needle, first, last) in [
        (vec![0], 0, 0x1000, 0x1000),
        (vec![65, 0x3a9, 65, 0, 90, 0], 0, 0x1006, 0x1006),
        (vec![65, 0x3a9, 65, 0, 90, 0], 65, 0x1000, 0x1004),
        (vec![65, 0x3a9, 65, 0, 90, 0], 0x3a9, 0x1002, 0x1002),
        (vec![65, 0x3a9, 65, 0, 90, 0], 90, 0, 0),
    ] {
        ctx.cpu.write_mem(0x1000, &wide_to_bytes(&text)).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, needle).unwrap();
        assert_eq!(
            wcschr(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(first)
        );
        assert_eq!(
            wcsrchr(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(last)
        );
    }
}

#[test]
fn crt_search_byte_character_includes_terminator_and_stops_at_it() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (text, needle, first, last) in [
        (b"\0".as_slice(), 0, 0x1000, 0x1000),
        (b"ABA\0Z\0".as_slice(), 0, 0x1003, 0x1003),
        (b"ABA\0Z\0".as_slice(), 65, 0x1000, 0x1002),
        (b"ABA\0Z\0".as_slice(), 90, 0, 0),
    ] {
        ctx.cpu.write_mem(0x1000, text).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, needle).unwrap();
        assert_eq!(
            strchr(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(first)
        );
        assert_eq!(
            strrchr(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(last)
        );
    }
}

#[test]
fn dropdown_window_text_follows_selection_and_preserves_edit_controls() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut k, mut d) = setup();
    let combo = k.controls.create(
        0,
        ControlClass::ComboBox,
        1,
        "stale caption".into(),
        3,
        0,
        0,
        100,
        200,
    );
    k.controls.get_mut(combo).unwrap().list_items = vec![("First".into(), 0), ("Été 🚗".into(), 0)];
    macro_rules! api {
        ($name:literal,$args:expr) => {
            call(&mut cpu, &mut k, &mut d, "coredll.dll", $name, $args)
        };
    }
    assert_eq!(
        api!("GetWindowTextLengthW", &[combo]),
        DispatchOutcome::ReturnedR0(0)
    );
    api!("SendMessageW", &[combo, 0x14e, 1, 0]);
    let expected: Vec<u16> = "Été 🚗".encode_utf16().collect();
    assert_eq!(
        api!("GetWindowTextLengthW", &[combo]),
        DispatchOutcome::ReturnedR0(expected.len() as u32)
    );
    assert_eq!(
        api!("GetWindowTextW", &[combo, 0x1000, 32]),
        DispatchOutcome::ReturnedR0(expected.len() as u32)
    );
    let mut bytes = wide_to_bytes(&expected);
    bytes.extend_from_slice(&[0, 0]);
    assert_eq!(cpu.read_mem(0x1000, bytes.len() as u32).unwrap(), bytes);
    assert_eq!(
        api!("SendMessageW", &[combo, 0x0d, 3, 0x1200]),
        DispatchOutcome::ReturnedR0(2)
    );
    assert_eq!(
        cpu.read_mem(0x1200, 6).unwrap(),
        wide_to_bytes(&[0x00c9, 0x0074, 0])
    );
    assert_eq!(
        api!("SendMessageW", &[combo, 0x0e, 0, 0]),
        DispatchOutcome::ReturnedR0(expected.len() as u32)
    );
    api!("SendMessageW", &[combo, 0x14e, u32::MAX, 0]);
    assert_eq!(
        api!("GetWindowTextLengthW", &[combo]),
        DispatchOutcome::ReturnedR0(0)
    );
    let edit = k.controls.create(
        0,
        ControlClass::Edit,
        2,
        "Typed text".into(),
        0,
        0,
        0,
        100,
        20,
    );
    assert_eq!(
        api!("GetWindowTextLengthW", &[edit]),
        DispatchOutcome::ReturnedR0(10)
    );
}

#[test]
fn wide_line_reads_keep_the_newline_and_preserve_the_next_line() {
    use pocket_kernel::vfs::Access;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("lines"), b"# comment\r\nkey=value\r\nlast").unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount("\\Data\\", dir.path());
    let h = kernel
        .vfs
        .open("\\Data\\lines", Access::Read, false)
        .unwrap();
    kernel.vfs.mark_text_mode(h);
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (capacity, expected) in [
        (32, "# comment\n"),
        (5, "key="),
        (32, "value\n"),
        (32, "last"),
    ] {
        ctx.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, capacity).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, h).unwrap();
        assert_eq!(
            crt_fgetws(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0x1000)
        );
        assert_eq!(
            String::from_utf16_lossy(&read_wstr(&mut ctx, 0x1000, 32).unwrap()),
            expected
        );
    }
    ctx.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 32).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, h).unwrap();
    assert_eq!(
        crt_fgetws(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn focused_child_does_not_replace_active_dialog() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let dialog = 0xdead1000;
    let edit = kernel.controls.create(
        dialog,
        ControlClass::Edit,
        1544,
        String::new(),
        0x50010000,
        0,
        0,
        200,
        20,
    );
    kernel.activate_preserving_focus(dialog);
    kernel.controls.focus = edit;
    kernel.window_procs.insert(edit, 0x10000);
    kernel.window_procs.insert(0xdead1001, 0x20000);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        get_focus(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(edit)
    );
    assert_eq!(
        get_active_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(dialog)
    );
    assert_eq!(
        get_foreground_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(dialog)
    );
    assert_eq!(input_window(ctx.kernel), edit);
    ctx.cpu.write_reg(ArmReg::R0, 0xdead1001).unwrap();
    assert_eq!(
        set_active_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(dialog)
    );
    assert_eq!(
        get_active_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0xdead1001)
    );
    assert_eq!(
        get_focus(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(edit)
    );
    let messages = ctx.kernel.posted_messages.clone();
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        set_active_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0xdead1001)
    );
    assert_eq!(ctx.kernel.active_window(), 0);
    assert_eq!(ctx.kernel.controls.focus, edit);
    assert_eq!(ctx.kernel.posted_messages, messages);
}

#[test]
fn native_window_caption_roundtrips_and_default_messages_update_it() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let hwnd = FAKE_HWND;
    kernel.window_classes.insert(hwnd, "CaptionTest".into());
    let bytes = wide_to_bytes(&"Guest title\0".encode_utf16().collect::<Vec<_>>());
    cpu.write_mem(0x2000, &bytes).unwrap();
    cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    cpu.write_reg(ArmReg::R1, 0x0c).unwrap();
    cpu.write_reg(ArmReg::R3, 0x2000).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        def_window_proc_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.kernel.window_titles[&hwnd], "Guest title");
    assert_eq!(
        get_window_text_length_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(11)
    );
    ctx.cpu.write_reg(ArmReg::R1, 0x3000).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 32).unwrap();
    assert_eq!(
        get_window_text_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(11)
    );
    assert_eq!(ctx.cpu.read_mem(0x3000, bytes.len() as u32).unwrap(), bytes);
}

#[test]
fn mfc_window_text_length_then_read_preserves_address_query() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let hwnd = kernel.controls.create(
        0xdead1000,
        ControlClass::Edit,
        1544,
        "WA".into(),
        0x50010000,
        0,
        0,
        200,
        20,
    );
    cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        get_window_text_length_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(2)
    );
    ctx.cpu.write_reg(ArmReg::R1, 0x3000).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 3).unwrap();
    assert_eq!(
        get_window_text_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(2)
    );
    assert_eq!(
        ctx.cpu.read_mem(0x3000, 6).unwrap(),
        wide_to_bytes(&[87, 65, 0])
    );
    ctx.kernel.controls.get_mut(hwnd).unwrap().text = "A😀".into();
    assert_eq!(
        get_window_text_length_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(3)
    );
}

#[test]
fn subclassed_edit_preserves_native_shortcuts_and_processes_unhandled_characters() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let parent = 0xdead1000;
    kernel.window_classes.insert(parent, "EditParent".into());
    let hwnd = kernel.controls.create(
        parent,
        ControlClass::Edit,
        1544,
        "WA".into(),
        0x50010000,
        0,
        0,
        200,
        20,
    );
    kernel.window_procs.insert(hwnd, 0x11000);
    kernel.controls.focus = hwnd;
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        controls_take_input(&mut ctx, pocket_kernel::InputEvent::KeyDown { vk: 0x20 }),
        None
    );
    assert_eq!(ctx.kernel.controls.get(hwnd).unwrap().text, "WA");
    ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x204e).unwrap();
    assert_eq!(
        send_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x11000)
    );
    ctx.kernel.window_procs.insert(parent, 0x12000);
    ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x102).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, b'A' as u32).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0).unwrap();
    assert_eq!(
        def_window_proc_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x12000)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), (0x400 << 16) | 1544);
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        def_window_proc_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x12000)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), (0x300 << 16) | 1544);
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        def_window_proc_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.controls.get(hwnd).unwrap().text, "WAA");
    assert!(ctx.kernel.posted_messages.is_empty());
    assert!(ctx.kernel.control_notify_frames.is_empty());
}

#[test]
fn list_report_keeps_subitems_with_their_row_after_deletion() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let hwnd = kernel.controls.create(
        FAKE_HWND,
        ControlClass::ListView,
        1,
        String::new(),
        0x50000001,
        0,
        0,
        200,
        100,
    );
    let c = kernel.controls.get_mut(hwnd).unwrap();
    c.list_items.push(("folder".into(), 1));
    c.list_items.push(("disc.iso".into(), 2));
    cpu.write_mem(0x3000, &wide_to_bytes(&[73, 83, 79, 0]))
        .unwrap();
    let mut fields = [0u32; 9];
    fields[0] = 1;
    fields[1] = 1;
    fields[2] = 1;
    fields[5] = 0x3000;
    cpu.write_mem(
        0x2000,
        &fields
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        list_view_message(&mut ctx, hwnd, 0x104c, 0, 0x2000).unwrap(),
        1
    );
    assert_eq!(list_view_message(&mut ctx, hwnd, 0x1008, 0, 0).unwrap(), 1);
    let c = ctx.kernel.controls.get(hwnd).unwrap();
    assert_eq!(c.list_text(0, 0), "disc.iso");
    assert_eq!(c.list_text(0, 1), "ISO");
    assert_eq!(c.list_items[0].1, 2);
}

#[test]
fn list_getitem_returns_native_row_data_and_bounds_unicode_text() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let hwnd = kernel.controls.create(
        0xdead1000,
        ControlClass::ListView,
        1466,
        String::new(),
        0x50000000,
        0,
        0,
        200,
        100,
    );
    kernel
        .controls
        .get_mut(hwnd)
        .unwrap()
        .list_items
        .push(("Washington".into(), 0x12345678));
    let mut words = [0u32; 9];
    words[0] = 5;
    words[5] = 0x3000;
    words[6] = 4;
    cpu.write_mem(
        0x2000,
        &words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    cpu.write_mem(0x3000, &[0xcc; 12]).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        list_view_message(&mut ctx, hwnd, 0x104b, 0, 0x2000).unwrap(),
        1
    );
    assert_eq!(ctx.cpu.read_u32_le(0x2020).unwrap(), 0x12345678);
    assert_eq!(
        ctx.cpu.read_mem(0x3000, 8).unwrap(),
        wide_to_bytes(&[87, 97, 115, 0])
    );
    assert_eq!(ctx.cpu.read_mem(0x3008, 4).unwrap(), [0xcc; 4]);
}

#[test]
fn native_control_backing_does_not_duplicate_window_siblings() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let parent = 0xdead0001;
    let first = kernel.controls.create(
        parent,
        ControlClass::Button,
        10,
        String::new(),
        0x50000000,
        0,
        0,
        20,
        20,
    );
    let second = kernel.controls.create(
        parent,
        ControlClass::Button,
        11,
        String::new(),
        0x50000000,
        0,
        20,
        20,
        20,
    );
    for child in [first, second] {
        kernel.window_parents.insert(child, parent);
        kernel.window_styles.insert(child, (0x50000000, 0));
    }
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (hwnd, command, expected) in [(parent, 5, first), (first, 2, second), (second, 2, 0)] {
        ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, command).unwrap();
        assert_eq!(
            get_window(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
}

#[test]
fn dialog_return_queries_control_then_activates_declared_default_button() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let dialog = 0xdead1000;
    let edit = kernel.controls.create(
        dialog,
        ControlClass::Edit,
        42,
        String::new(),
        0x50010000,
        0,
        0,
        100,
        20,
    );
    let button = kernel.controls.create(
        dialog,
        ControlClass::Button,
        777,
        "Next".into(),
        0x50010001,
        0,
        30,
        100,
        20,
    );
    kernel.window_procs.insert(dialog, 0x12000);
    kernel.window_procs.insert(edit, 0x11000);
    kernel.controls.focus = edit;
    kernel.window_extra.insert((dialog, -1200), 777);
    cpu.write_mem(
        0x1000,
        &[edit, 0x100, 0xd, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, dialog).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x12340).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        crate::dialog_keys::is_dialog_message(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x11000)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x87);
    ctx.cpu.write_reg(ArmReg::R0, 4).unwrap(); // control requests Return itself
    assert_eq!(
        crate::dialog_keys::is_dialog_message(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x12340);
    ctx.cpu.write_reg(ArmReg::R0, dialog).unwrap();
    assert_eq!(
        crate::dialog_keys::is_dialog_message(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x11000)
    );
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        crate::dialog_keys::is_dialog_message(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x12000)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x111);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), 777);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), button);
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        crate::dialog_keys::is_dialog_message(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.kernel.dialog_key_frames.is_empty());
}

#[test]
fn destroy_window_notifies_native_parent_and_child_before_discarding_metadata() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let parent = 0xdead1000;
    let child = 0xdead1001;
    for (hwnd, proc) in [(parent, 0x11000), (child, 0x12000)] {
        kernel.window_classes.insert(hwnd, "Test".into());
        kernel.window_procs.insert(hwnd, proc);
        kernel.window_visibility.insert(hwnd, true);
    }
    kernel.window_parents.insert(child, parent);
    kernel.posted_messages.push_back((child, 0xf, 0, 0));
    cpu.write_reg(ArmReg::R0, parent).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x12340).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (hwnd, msg, proc) in [
        (parent, 2, 0x11000),
        (child, 2, 0x12000),
        (child, 0x82, 0x12000),
        (parent, 0x82, 0x11000),
    ] {
        assert_eq!(
            destroy_window(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(proc)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), hwnd);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), msg);
        assert!(ctx.kernel.window_procs.contains_key(&child));
        assert!(!window_is_visible(ctx.kernel, parent));
        assert!(!window_is_visible(ctx.kernel, child));
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    }
    assert_eq!(
        destroy_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(!ctx.kernel.window_classes.contains_key(&child));
    assert!(!ctx.kernel.window_classes.contains_key(&parent));
    assert!(ctx.kernel.posted_messages.is_empty());
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x12340);
}

#[test]
fn printf_dynamic_width_and_evc4_double_cross_register_stack() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let bits = 44.052158f64.to_bits();
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, b'N' as u32).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, bits as u32).unwrap();
    ctx.cpu
        .write_mem(sp, &((bits >> 32) as u32).to_le_bytes())
        .unwrap();
    assert_eq!(
        render_printf(&mut ctx, "Latitude=%c%f", false, 2).unwrap(),
        "Latitude=N44.052158"
    );
    ctx.cpu
        .write_mem(
            0x2000,
            &[b'N' as u32, bits as u32, (bits >> 32) as u32]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    assert_eq!(
        render_printf_va(&mut ctx, "Latitude=%c%f", false, 0x2000).unwrap(),
        "Latitude=N44.052158"
    );
    ctx.cpu.write_reg(ArmReg::R2, (-6i32) as u32).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 7).unwrap();
    assert_eq!(
        render_printf(&mut ctx, "[%*d]", false, 2).unwrap(),
        "[7     ]"
    );
}

#[test]
fn printf_precision_consumes_arguments_and_pads_digits_in_both_paths() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (format, args, expected) in [
        ("image_%.2d_%d", [3u32, 1], "image_03_1"),
        ("[%08.3d]", [(-7i32) as u32, 0], "[    -007]"),
        ("[%05d]", [(-7i32) as u32, 0], "[-0007]"),
        ("[%.0d]_%d", [0, 9], "[]_9"),
        ("%.4X", [10, 0], "000A"),
    ] {
        ctx.cpu.write_reg(ArmReg::R2, args[0]).unwrap();
        ctx.cpu.write_reg(ArmReg::R3, args[1]).unwrap();
        ctx.cpu
            .write_mem(
                0x2000,
                &args
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        for wide in [false, true] {
            assert_eq!(render_printf(&mut ctx, format, wide, 2).unwrap(), expected);
            assert_eq!(
                render_printf_va(&mut ctx, format, wide, 0x2000).unwrap(),
                expected
            );
        }
    }
}

fn passive_test_dll() -> Vec<u8> {
    fn put16(dst: &mut [u8], value: u16) {
        dst[..2].copy_from_slice(&value.to_le_bytes());
    }
    fn put32(dst: &mut [u8], value: u32) {
        dst[..4].copy_from_slice(&value.to_le_bytes());
    }
    // A two-section ARM PE with no executable entry/imports. This exercises
    // the real parser and mapper without relying on a shipped game.
    let mut bytes = vec![0u8; 0x600];
    bytes[..2].copy_from_slice(b"MZ");
    put32(&mut bytes[0x3c..], 0x80);
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    put16(&mut bytes[0x84..], pocket_pe::machine::ARM);
    put16(&mut bytes[0x86..], 2);
    put16(&mut bytes[0x94..], 224);
    put16(&mut bytes[0x96..], 0x2102);
    let opt = 0x98;
    put16(&mut bytes[opt..], 0x10b);
    for (offset, value) in [
        (28, 0x10000000),
        (32, 0x1000),
        (36, 0x200),
        (56, 0x3000),
        (60, 0x200),
        (92, 16),
    ] {
        put32(&mut bytes[opt + offset..], value);
    }
    put16(&mut bytes[opt + 68..], 9);
    for index in 0..2 {
        let header = 0x178 + index * 40;
        bytes[header..header + 5].copy_from_slice(b".data");
        for (offset, value) in [
            (8, 0x1000),
            (12, (index as u32 + 1) * 0x1000),
            (16, 0x200),
            (20, (index as u32 + 1) * 0x200),
            (36, 0x40000040),
        ] {
            put32(&mut bytes[header + offset..], value);
        }
        bytes[(index + 1) * 0x200] = 17 + index as u8;
    }
    bytes
}

pub(super) fn lifecycle_test_module(base: u32, entry: u32) -> pocket_kernel::LoadedModule {
    pocket_kernel::LoadedModule {
        dependencies: vec![],
        attached: true,
        satellites: vec![],
        resident_regions: vec![],
        handle: base,
        name: format!("{base:x}.dll"),
        base,
        guest_path: String::new(),
        image_size: 4096,
        image_entry: entry,
        resources: vec![],
        refcount: 2,
    }
}

#[test]
fn dll_reference_overflow_respects_the_load_mode() {
    let mut module = lifecycle_test_module(0x30000000, 0);
    module.refcount = u32::MAX;
    module.retain();
    assert!(!module.try_retain());
    assert_eq!(module.refcount, u32::MAX);
    assert!(module.release_reference());
    assert_eq!(module.refcount, u32::MAX - 1);
    module.refcount = 0;
    assert!(!module.release_reference());
    assert_eq!(module.refcount, 0);
}
#[test]
fn ordering_does_not_drop_unlisted_resident_mappings() {
    let mut kernel = fresh_kernel();
    let [old, a, b, c] = [0x30000000, 0x31000000, 0x32000000, 0x33000000];
    for base in [old, a, b, c] {
        kernel.publish_module(lifecycle_test_module(base, 0));
    }
    kernel.order_new_modules(&[a, b, c], &[b, a]);
    assert_eq!(
        kernel
            .loaded_modules()
            .iter()
            .map(|m| m.base)
            .collect::<Vec<_>>(),
        [old, b, a, c]
    );
    kernel.record_module_dependency(a, b);
    kernel.record_module_dependency(a, b);
    assert_eq!(kernel.module_by_handle(a).unwrap().dependencies, [b]);
}
#[test]
fn imported_shared_module_lives_until_all_roots_close() {
    let mut kernel = fresh_kernel();
    let mut leaf = lifecycle_test_module(0x30000000, 0);
    leaf.refcount = 0;
    let mut first = lifecycle_test_module(0x31000000, 0);
    first.refcount = 1;
    first.dependencies.push(leaf.base);
    let mut second = lifecycle_test_module(0x32000000, 0);
    second.refcount = 1;
    second.dependencies.push(leaf.base);
    for module in [leaf, first, second] {
        kernel.publish_module(module);
    }
    assert!(kernel.unreachable_runtime_modules().is_empty());
    assert_eq!(kernel.release_module_reference(0x31000000), Some(true));
    assert_eq!(kernel.unreachable_runtime_modules(), vec![0x31000000]);
    assert_eq!(kernel.release_module_reference(0x32000000), Some(true));
    kernel.retain_module(0x30000000); // explicit LoadLibrary of the dependency
    assert_eq!(
        kernel.unreachable_runtime_modules(),
        vec![0x31000000, 0x32000000]
    );
    assert_eq!(kernel.release_module_reference(0x30000000), Some(true));
    assert_eq!(
        kernel.unreachable_runtime_modules(),
        vec![0x30000000, 0x31000000, 0x32000000]
    );
}

#[test]
fn native_dependency_cycles_are_collected_after_the_last_root() {
    let mut kernel = fresh_kernel();
    let mut first = lifecycle_test_module(0x30000000, 0);
    first.refcount = 1;
    first.dependencies.push(0x31000000);
    let mut second = lifecycle_test_module(0x31000000, 0);
    second.refcount = 0;
    second.dependencies.push(first.base);
    for module in [second, first] {
        kernel.publish_module(module);
    } // dependency initialization order
    assert!(kernel.unreachable_runtime_modules().is_empty());
    assert_eq!(kernel.release_module_reference(0x30000000), Some(true));
    assert_eq!(
        kernel.unreachable_runtime_modules(),
        vec![0x31000000, 0x30000000]
    );
}

fn disable_test_thread_notifications(
    cpu: &mut dyn Cpu,
    kernel: &mut KernelState,
    handle: u32,
) -> u32 {
    let mut dispatcher = crate::WinCeDispatcher::new();
    let mut thunk = dummy_thunk();
    thunk.binding = pocket_pe::ImportBinding::Name("DisableThreadLibraryCalls".into());
    let handler = dispatcher.resolve_handler(&thunk).unwrap();
    cpu.write_arg(0, handle).unwrap();
    match handler(&mut CallCtx {
        cpu,
        kernel,
        thunk: &thunk,
    })
    .unwrap()
    {
        DispatchOutcome::ReturnedR0(value) => value,
        other => panic!("unexpected notification opt-out result: {other:?}"),
    }
}

#[test]
fn dll_thread_opt_out_validates_handles_and_keeps_process_detach() {
    use pocket_kernel::dll_lifecycle::DllContinuation;
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.publish_module(lifecycle_test_module(0x30000000, 0x30001000));
    kernel.publish_module(lifecycle_test_module(0x31000000, 0x31001000));
    for handle in [0, kernel.image_base, 0x40000000] {
        assert_eq!(
            disable_test_thread_notifications(&mut cpu, &mut kernel, handle),
            0
        );
        assert_eq!(kernel.recorded_error(0), Some(ERROR_INVALID_HANDLE));
    }
    kernel
        .dynamic_exports
        .insert(0x10000001, Default::default());
    assert_eq!(
        disable_test_thread_notifications(&mut cpu, &mut kernel, 0x10000001),
        1
    );
    assert!(kernel.disabled_dll_thread_notifications.is_empty());
    for _ in 0..2 {
        assert_eq!(
            disable_test_thread_notifications(&mut cpu, &mut kernel, 0x30000000),
            1
        );
    }
    assert_eq!(kernel.disabled_dll_thread_notifications.len(), 1);
    for reason in [2, 3] {
        assert_eq!(
            kernel
                .begin_dll_notifications(&mut cpu, reason, DllContinuation::Resume(0x11000))
                .unwrap(),
            Some(0x31001000)
        );
        assert_eq!(
            kernel.next_dll_notification(&mut cpu).unwrap(),
            Some(0x11000)
        );
    }
    assert_eq!(
        kernel
            .begin_dll_notifications(&mut cpu, 0, DllContinuation::ExitProcess(0))
            .unwrap(),
        Some(0x31001000)
    );
    assert_eq!(
        kernel.next_dll_notification(&mut cpu).unwrap(),
        Some(0x30001000)
    );
    kernel.next_dll_notification(&mut cpu).unwrap();
    assert!(kernel.loaded_modules().is_empty());
    assert!(kernel.disabled_dll_thread_notifications.is_empty());
    kernel.publish_module(lifecycle_test_module(0x30000000, 0x30001000));
    assert_eq!(
        kernel
            .begin_dll_notifications(&mut cpu, 2, DllContinuation::Resume(0x11000))
            .unwrap(),
        Some(0x30001000)
    );
}

#[test]
fn dll_thread_opt_out_applies_to_an_already_pending_callback() {
    use pocket_kernel::dll_lifecycle::DllContinuation;
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.publish_module(lifecycle_test_module(0x30000000, 0x30001000));
    kernel.publish_module(lifecycle_test_module(0x31000000, 0x31001000));
    assert_eq!(
        kernel
            .begin_dll_notifications(&mut cpu, 2, DllContinuation::Resume(0x11000))
            .unwrap(),
        Some(0x30001000)
    );
    assert_eq!(
        disable_test_thread_notifications(&mut cpu, &mut kernel, 0x31000000),
        1
    );
    assert_eq!(
        kernel.next_dll_notification(&mut cpu).unwrap(),
        Some(0x11000)
    );
}

#[test]
fn dll_thread_opt_out_survives_a_process_checkpoint() {
    use pocket_kernel::dll_lifecycle::DllContinuation;
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.publish_module(lifecycle_test_module(0x30000000, 0x30001000));
    assert_eq!(
        disable_test_thread_notifications(&mut cpu, &mut kernel, 0x30000000),
        1
    );
    let saved = kernel.capture_snapshot().unwrap();
    let mut restored = fresh_kernel();
    saved.restore(&mut restored).unwrap();
    assert!(restored
        .disabled_dll_thread_notifications
        .contains(&0x30000000));
    assert_eq!(
        restored
            .begin_dll_notifications(&mut cpu, 3, DllContinuation::Resume(0x11000))
            .unwrap(),
        None
    );
}

#[test]
fn dll_thread_callbacks_restore_context_and_reverse_detach_order() {
    use pocket_kernel::dll_lifecycle::DllContinuation;
    for reason in [2, 3] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        kernel.publish_module(lifecycle_test_module(0x30000000, 0x30001000));
        kernel.publish_module(lifecycle_test_module(0x31000000, 0x31001000));
        kernel.publish_module(lifecycle_test_module(0x32000000, 0)); // passive resources
        cpu.write_reg(ArmReg::R0, 77).unwrap();
        cpu.write_reg(ArmReg::R4, 123).unwrap();
        cpu.write_fpscr(0x400000).unwrap();
        kernel.set_last_error(42);
        let first = if reason == 2 { 0x30001000 } else { 0x31001000 };
        let second = if reason == 2 { 0x31001000 } else { 0x30001000 };
        assert_eq!(
            kernel
                .begin_dll_notifications(&mut cpu, reason, DllContinuation::Resume(0x11000))
                .unwrap(),
            Some(first)
        );
        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), reason);
        assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 0);
        let sp = cpu.read_reg(ArmReg::Sp).unwrap();
        cpu.write_reg(ArmReg::Sp, sp - 4).unwrap();
        assert!(kernel.next_dll_notification(&mut cpu).is_err());
        cpu.write_reg(ArmReg::Sp, sp).unwrap();
        kernel.current_thread = 1;
        assert!(kernel.next_dll_notification(&mut cpu).is_err());
        kernel.current_thread = 0;
        cpu.write_reg(ArmReg::R0, 0).unwrap(); // ignored callback return
        cpu.write_reg(ArmReg::R4, 999).unwrap();
        cpu.write_fpscr(0).unwrap();
        kernel.set_last_error(999);
        assert_eq!(
            kernel.next_dll_notification(&mut cpu).unwrap(),
            Some(second)
        );
        assert_eq!(
            kernel.next_dll_notification(&mut cpu).unwrap(),
            Some(0x11000)
        );
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 77);
        assert_eq!(cpu.read_reg(ArmReg::R4).unwrap(), 123);
        assert_eq!(cpu.read_fpscr().unwrap(), 0x400000);
        assert_eq!(kernel.recorded_error(0), Some(42));
        assert!(kernel.dll_notification_frame.is_none());
        assert!(kernel.next_dll_notification(&mut cpu).is_err());
    }
}

#[test]
fn process_detach_keeps_all_modules_resident_until_final_callback() {
    use pocket_kernel::dll_lifecycle::DllContinuation;
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(256 * 4096, 16).unwrap();
    kernel.heap.attach_ram(Some(ram.clone()));
    for base in [0x30000000, 0x31000000] {
        cpu.map_region(base, 4096, Prot::READ | Prot::WRITE)
            .unwrap();
        kernel.heap.retain_resident(base, 4096);
        let mut module = lifecycle_test_module(base, base + 0x100);
        module.resident_regions.push((base, 4096));
        kernel.publish_module(module);
    }
    assert_eq!(
        kernel
            .begin_dll_notifications(&mut cpu, 0, DllContinuation::ExitProcess(77))
            .unwrap(),
        Some(0x31000100)
    );
    assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 1);
    assert_eq!(ram.snapshot().program_used, 2);
    assert!(cpu.read_mem(0x30000000, 1).is_ok());
    assert_eq!(
        kernel.next_dll_notification(&mut cpu).unwrap(),
        Some(0x30000100)
    );
    assert_eq!(ram.snapshot().program_used, 2);
    assert!(cpu.read_mem(0x31000000, 1).is_ok());
    assert_eq!(kernel.next_dll_notification(&mut cpu).unwrap(), None);
    assert_eq!(ram.snapshot().program_used, 0);
    assert_eq!(kernel.process_exit_code, Some(77));
    assert!(kernel.loaded_modules().is_empty());
    assert!(cpu.read_mem(0x30000000, 1).is_err());
    assert!(cpu.read_mem(0x31000000, 1).is_err());
}

#[test]
fn forced_process_termination_does_not_enter_dll_callbacks() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.publish_module(lifecycle_test_module(0x30000000, 0x30001000));
    cpu.write_reg(ArmReg::R0, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    cpu.write_reg(ArmReg::R1, 77).unwrap();
    assert_eq!(
        terminate_process(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::Halt
    );
    assert_eq!(kernel.process_exit_code, Some(77));
    assert!(kernel.dll_notification_frame.is_none());
}

#[test]
fn bundled_middleware_is_loaded_instead_of_returning_fake_success() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fmodce.dll"), b"not a PE").unwrap();
    use pocket_kernel::Dispatcher;
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let mut dispatcher = crate::WinCeDispatcher::new();
    let thunk = pocket_kernel::Thunk {
        dll: "fmodce.dll".into(),
        binding: pocket_pe::ImportBinding::Name("FSOUND_Init".into()),
        friendly_name: Some("FSOUND_Init".into()),
        ..dummy_thunk()
    };
    // Only the dispatcher chooses between the fallback and a bundled DLL.
    // Reuse the same thunk to exercise the handler cache across that change.
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    kernel.module_search_dirs.push(dir.path().into());
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(kernel.last_error(), 193);
    assert!(kernel.loaded_modules().is_empty());
}

#[test]
fn stylus_velocity_is_pocketpc_only_and_real_touch_preempts_its_stroke() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.kernel
        .pending_input
        .push_back(InputEvent::StylusAim { x: 240, y: 0 });
    assert_eq!(take_pending_input(&mut ctx), None); // legacy/Gizmondo
    ctx.kernel.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
    ctx.kernel
        .pending_input
        .push_back(InputEvent::StylusAim { x: 240, y: 0 });
    assert!(matches!(
        take_pending_input(&mut ctx),
        Some(InputEvent::PointerDown { .. })
    ));
    let real = InputEvent::PointerDown { x: 5, y: 6 };
    ctx.kernel.pending_input.push_back(real);
    assert!(matches!(
        take_pending_input(&mut ctx),
        Some(InputEvent::PointerUp { .. })
    ));
    assert_eq!(take_pending_input(&mut ctx), Some(real));
    assert_eq!(take_pending_input(&mut ctx), None);
    ctx.kernel
        .pending_input
        .push_back(InputEvent::StylusAim { x: 240, y: 0 });
    assert!(matches!(
        take_pending_input(&mut ctx),
        Some(InputEvent::PointerDown { .. })
    ));
    ctx.kernel
        .pending_input
        .push_back(InputEvent::StylusAim { x: 0, y: 0 });
    assert!(matches!(
        take_pending_input(&mut ctx),
        Some(InputEvent::PointerUp { .. })
    ));
    assert_eq!(take_pending_input(&mut ctx), None);
    ctx.kernel.shell_keyboard.fixture_panel(true, false, 0);
    ctx.kernel
        .pending_input
        .push_back(InputEvent::StylusAim { x: 240, y: 0 });
    assert_eq!(take_pending_input(&mut ctx), None);
}

#[test]
fn invalid_runtime_image_sets_error_without_consuming_module_slot_or_ram() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("broken.dll"), b"not a PE").unwrap();
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.module_search_dirs.push(dir.path().into());
    let ram = pocket_kernel::memory_division::MemoryDivision::new(256 * 4096, 16).unwrap();
    kernel.heap.attach_ram(Some(ram.clone()));
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(load_resource_module(&mut ctx, "broken.dll").unwrap(), None);
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(193)
    );
    assert_eq!(
        ctx.kernel.module_slots().high_water_mark(),
        pocket_kernel::MODULE_REGION_BASE
    );
    assert!(ctx.kernel.loaded_modules().is_empty());
    assert_eq!(ram.snapshot().program_used, 0);
    assert_eq!(load_resource_module(&mut ctx, "absent.dll").unwrap(), None);
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(126)
    );
}

#[test]
fn repeated_module_loads_reuse_slots_and_release_owned_satellites() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["test.dll", "test.dll.0409.mui"] {
        std::fs::write(dir.path().join(name), passive_test_dll()).unwrap();
    }
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.module_search_dirs.push(dir.path().into());
    let ram = pocket_kernel::memory_division::MemoryDivision::new(256 * 4096, 16).unwrap();
    kernel.heap.attach_ram(Some(ram.clone()));
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for _ in 0..40 {
        let base = load_resource_module(&mut ctx, "test.dll").unwrap().unwrap();
        assert_eq!(base, pocket_kernel::MODULE_REGION_BASE);
        assert_eq!(ctx.kernel.loaded_modules().len(), 2);
        assert_eq!(ram.snapshot().program_used, 0); // both images are still cold
        assert_eq!(ctx.cpu.read_mem(base + 0x1000, 1).unwrap(), vec![17]);
        assert_eq!(ram.snapshot().program_used, 1);
        ctx.cpu.write_reg(ArmReg::R0, base).unwrap();
        assert_eq!(
            free_library(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(ctx.kernel.loaded_modules().is_empty());
        assert_eq!(ram.snapshot().program_used, 0);
        assert!(ctx.cpu.read_mem(base + 0x1000, 1).is_err());
        assert_eq!(
            ctx.kernel.module_slots().high_water_mark(),
            pocket_kernel::MODULE_REGION_BASE + 2 * MODULE_REGION_STRIDE
        );
    }
}

#[test]
fn mapping_failure_unmaps_partial_image_and_refunds_its_full_reservation() {
    struct FailSecondSection(StubCpu);
    impl Cpu for FailSecondSection {
        fn arch(&self) -> pocket_cpu::Arch {
            self.0.arch()
        }
        fn map_region(
            &mut self,
            va: u32,
            size: u32,
            prot: Prot,
        ) -> Result<(), pocket_cpu::CpuError> {
            if va == pocket_kernel::MODULE_REGION_BASE + 0x2000 {
                return Err(pocket_cpu::CpuError::BadMemory { va, size });
            }
            self.0.map_region(va, size, prot)
        }
        fn unmap_region(&mut self, va: u32, size: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.unmap_region(va, size)
        }
        fn write_mem(&mut self, va: u32, data: &[u8]) -> Result<(), pocket_cpu::CpuError> {
            self.0.write_mem(va, data)
        }
        fn read_mem(&mut self, va: u32, len: u32) -> Result<Vec<u8>, pocket_cpu::CpuError> {
            self.0.read_mem(va, len)
        }
        fn read_reg(&mut self, reg: ArmReg) -> Result<u32, pocket_cpu::CpuError> {
            self.0.read_reg(reg)
        }
        fn write_reg(&mut self, reg: ArmReg, value: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.write_reg(reg, value)
        }
        fn add_code_hook(&mut self, va: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.add_code_hook(va)
        }
        fn add_instruction_hook(&mut self, va: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.add_instruction_hook(va)
        }
        fn add_code_hook_range(&mut self, lo: u32, hi: u32) -> Result<(), pocket_cpu::CpuError> {
            self.0.add_code_hook_range(lo, hi)
        }
        fn run_until_hook(
            &mut self,
            va: u32,
            limit: u64,
        ) -> Result<pocket_cpu::StopReason, pocket_cpu::CpuError> {
            self.0.run_until_hook(va, limit)
        }
        fn request_stop(&mut self) {
            self.0.request_stop();
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.dll");
    std::fs::write(&path, passive_test_dll()).unwrap();
    let mut cpu = FailSecondSection(StubCpu::new());
    let mut kernel = fresh_kernel();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(256 * 4096, 16).unwrap();
    kernel.heap.attach_ram(Some(ram.clone()));
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert!(map_resource_module(&mut ctx, &path, "test.dll").is_err());
    assert_eq!(ram.snapshot().program_used, 0);
    assert!(ctx.kernel.loaded_modules().is_empty());
    assert_eq!(
        ctx.kernel.module_slots().high_water_mark(),
        pocket_kernel::MODULE_REGION_BASE
    );
    assert!(ctx
        .cpu
        .read_mem(pocket_kernel::MODULE_REGION_BASE + 0x1000, 1)
        .is_err());
}

#[test]
fn external_stack_is_unmapped_and_its_address_is_reused_after_termination() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut first = None;
    for index in 0..40 {
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        cpu.write_reg(ArmReg::R1, 0x100000).unwrap();
        cpu.write_reg(ArmReg::R2, 0x11000).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_mem(0x9000, &[0; 8]).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let DispatchOutcome::ReturnedR0(handle) = create_thread(&mut ctx).unwrap() else {
            panic!()
        };
        let region = ctx.kernel.threads[index].stack_region.unwrap();
        assert!(!region.2);
        if index == 0 {
            first = Some(region);
        } else {
            assert_eq!(Some(region), first);
        }
        ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 3).unwrap();
        terminate_thread(&mut ctx).unwrap();
        assert!(ctx.cpu.read_mem(region.0, 1).is_err());
    }
}

#[test]
fn main_thread_exit_releases_stack_while_workers_remain_alive() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x60000000, 0x2000, Prot::READ | Prot::WRITE)
        .unwrap();
    kernel.heap.retain_resident(0x60000000, 0x2000);
    kernel.main_thread.stack_region = Some((0x60000000, 0x2000));
    kernel.threads.push(GuestThread::new(
        0x11000, 0, 0x61000000, 0x40000, 0xf000fe00, 0x12000, 0xdead7c00, [0; 17],
    ));
    let initial = kernel.heap.program_pages();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        finish_main_thread(&mut ctx, 7).unwrap(),
        DispatchOutcome::JumpTo(pocket_kernel::THREAD_SCHEDULER_IDLE_VA)
    );
    assert_eq!(ctx.kernel.heap.program_pages(), initial - 2);
    assert_eq!(ctx.kernel.main_thread.exit_code, Some(7));
    assert!(!ctx.kernel.threads[0].finished);
    assert!(ctx.cpu.read_mem(0x60000000, 1).is_err());
}

#[test]
fn dll_last_reference_detaches_then_unmaps_and_refunds_ram() {
    for accept_attach in [true, false] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        let ram = pocket_kernel::memory_division::MemoryDivision::new(256 * 4096, 16).unwrap();
        kernel.heap.attach_ram(Some(ram.clone()));
        let base = pocket_kernel::MODULE_REGION_BASE;
        cpu.map_region(base, 0x2000, Prot::ALL).unwrap();
        kernel.heap.retain_resident(base, 0x2000);
        kernel.publish_module(LoadedModule {
            dependencies: vec![],
            attached: accept_attach,
            satellites: Vec::new(),
            resident_regions: vec![(base, 0x2000)],
            handle: base,
            base,
            name: "test.dll".into(),
            guest_path: String::new(),
            image_size: 0x2000,
            image_entry: base + 0x1000,
            resources: vec![],
            refcount: 2,
        });
        kernel
            .dynamic_exports
            .insert(base, [("Run".into(), base + 0x1100)].into_iter().collect());
        let thunk = thunk_at(0x70000900);
        cpu.write_reg(ArmReg::Lr, 0x12340).unwrap();
        cpu.write_reg(ArmReg::R0, base).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        if accept_attach {
            assert_eq!(
                free_library(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(ctx.kernel.loaded_modules()[0].refcount, 1);
            assert_eq!(ram.snapshot().program_used, 2);
            assert_eq!(
                free_library(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(base + 0x1000)
            );
            assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0);
        } else {
            assert_eq!(
                begin_module_attach(&mut ctx, base).unwrap(),
                DispatchOutcome::JumpTo(base + 0x1000)
            );
            assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 1);
        }
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap(); // detach return is ignored; attach fails
        assert_eq!(
            finish_module_attach(&mut ctx).unwrap(),
            Some(DispatchOutcome::ReturnedR0(u32::from(accept_attach)))
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x12340);
        assert!(ctx.cpu.read_mem(base, 1).is_err());
        assert_eq!(ram.snapshot().program_used, 0);
        assert!(ctx.kernel.loaded_modules().is_empty());
        assert!(!ctx.kernel.dynamic_exports.contains_key(&base));
        assert_eq!(ctx.kernel.module_slots().recycled(), vec![base]);
        ctx.cpu.write_reg(ArmReg::R0, base).unwrap();
        assert_eq!(
            free_library(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
    }
}

#[test]
fn terminated_thread_reuses_private_stack_but_keeps_exit_status() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.heap = Heap::new(0x100000, 0x100000);
    cpu.map_region(0x100000, 0x100000, Prot::READ | Prot::WRITE)
        .unwrap();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(512 * 4096, 16).unwrap();
    kernel.heap.attach_ram(Some(ram.clone()));
    let thunk = dummy_thunk();
    let initial = kernel.heap.free_bytes();
    let mut first_region = None;
    for n in 0..100 {
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        cpu.write_reg(ArmReg::R1, 0).unwrap();
        cpu.write_reg(ArmReg::R2, 0x11000).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
        cpu.write_mem(0x9000, &[0; 8]).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let DispatchOutcome::ReturnedR0(handle) = create_thread(&mut ctx).unwrap() else {
            panic!()
        };
        let region = ctx.kernel.threads[n].stack_region.unwrap();
        assert!(region.2);
        if n == 0 {
            first_region = Some(region);
        } else {
            assert_eq!(Some(region), first_region);
        }
        assert_eq!(ram.snapshot().program_used, region.1 / 4096);
        ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 42).unwrap();
        assert_eq!(
            terminate_thread(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ram.snapshot().program_used, 0);
        assert_eq!(ctx.kernel.heap.free_bytes(), initial);
        assert!(ctx.kernel.threads[n].stack_region.is_none());
        ctx.cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
        assert_eq!(
            get_exit_code_thread(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(
            u32::from_le_bytes(ctx.cpu.read_mem(0x2000, 4).unwrap().try_into().unwrap()),
            42
        );
    }
}

#[test]
fn failed_thread_creation_returns_its_reserved_pages() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(256 * 4096, 16).unwrap();
    kernel.heap.attach_ram(Some(ram.clone()));
    cpu.write_reg(ArmReg::R2, 0x11000).unwrap();
    cpu.write_mem(0x9000, &0u32.to_le_bytes()).unwrap();
    cpu.write_mem(0x9004, &0x12345678u32.to_le_bytes()).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert!(create_thread(&mut ctx).is_err());
    assert_eq!(ram.snapshot().program_used, 0);
    assert!(ctx.kernel.threads.is_empty());
    assert!(ctx.cpu.read_mem(0x62000000 - 0x40000, 1).is_err());
}

// Self-contained loader fixtures: source ZIPs intentionally exclude tools/*/dist.
// These tests exercise PE parsing, paging and imports, not execution of ARM C.
pub(super) fn loader_fixture_dll(import: Option<(&str, &str)>) -> Vec<u8> {
    fn u16_at(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn u32_at(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn rva(value: usize) -> usize {
        0x400 + value - 0x1000
    }
    let mut bytes = vec![0; 0x2400];
    bytes[..2].copy_from_slice(b"MZ");
    u32_at(&mut bytes, 0x3c, 0x80);
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    u16_at(&mut bytes, 0x84, pocket_pe::machine::ARM);
    u16_at(&mut bytes, 0x86, 2);
    u16_at(&mut bytes, 0x94, 224);
    u16_at(&mut bytes, 0x96, 0x2102);
    let opt = 0x98;
    u16_at(&mut bytes, opt, 0x10b);
    for (offset, value) in [
        (16, 0x1000),
        (20, 0x1000),
        (28, 0x30000000),
        (32, 0x1000),
        (36, 0x200),
        (56, 0x23000),
        (60, 0x400),
        (92, 16),
        (96, 0x1800),
        (100, 0x100),
        (136, 0x1e00),
        (140, 12),
    ] {
        u32_at(&mut bytes, opt + offset, value);
    }
    u16_at(&mut bytes, opt + 68, 9);
    for (index, name, size, address, raw, pointer, flags) in [
        (0, b".text", 0x2000, 0x1000, 0x2000, 0x400, 0x60000020),
        (1, b".data", 0x20000, 0x3000, 0, 0, 0xc0000040),
    ] {
        let section = 0x178 + index * 40;
        bytes[section..section + 5].copy_from_slice(name);
        for (offset, value) in [
            (8, size),
            (12, address),
            (16, raw),
            (20, pointer),
            (36, flags),
        ] {
            u32_at(&mut bytes, section + offset, value);
        }
    }
    for address in [0x1000, 0x1010, 0x1018] {
        u32_at(&mut bytes, rva(address), 0xe3a00001); // mov r0,#1
        u32_at(&mut bytes, rva(address) + 4, 0xe12fff1e); // bx lr
    }
    for (offset, value) in [
        (12, 0x1860),
        (16, 1),
        (20, 2),
        (24, 2),
        (28, 0x1828),
        (32, 0x1830),
        (36, 0x1838),
    ] {
        u32_at(&mut bytes, rva(0x1800) + offset, value);
    }
    for (address, value) in [
        (0x1828, 0x1010),
        (0x182c, 0x1018),
        (0x1830, 0x1880),
        (0x1834, 0x1890),
    ] {
        u32_at(&mut bytes, rva(address), value);
    }
    u16_at(&mut bytes, rva(0x183a), 1);
    for (address, text) in [
        (0x1860, "loader-test.dll"),
        (0x1880, "Helper"),
        (0x1890, "Value"),
    ] {
        let at = rva(address);
        bytes[at..at + text.len()].copy_from_slice(text.as_bytes());
    }
    // Position-independent code still needs a valid relocation directory
    // when the importer is assigned a non-preferred module slot.
    // Two IMAGE_REL_BASED_ABSOLUTE entries require no address adjustment.
    u32_at(&mut bytes, rva(0x1e00), 0x1000);
    u32_at(&mut bytes, rva(0x1e04), 12);
    if let Some((dll, name)) = import {
        for (offset, value) in [(104, 0x1a00), (108, 40), (192, 0x1c00), (196, 8)] {
            u32_at(&mut bytes, opt + offset, value);
        }
        for (address, value) in [
            (0x1a00, 0x1b00),
            (0x1a0c, 0x1a80),
            (0x1a10, 0x1c00),
            (0x1b00, 0x1c80),
            (0x1c00, 0x1c80),
        ] {
            u32_at(&mut bytes, rva(address), value);
        }
        for (address, text) in [(0x1a80, dll), (0x1c82, name)] {
            let at = rva(address);
            bytes[at..at + text.len()].copy_from_slice(text.as_bytes());
        }
    }
    bytes
}

#[test]
fn guest_3d_child_rejects_missing_driver_before_allocating_handles() {
    let root = tempfile::tempdir().unwrap();
    let mut bytes = loader_fixture_dll(Some(("libGLESv2.dll", "glCreateShader")));
    bytes[0x96..0x98].copy_from_slice(&0x0102u16.to_le_bytes()); // Clear IMAGE_FILE_DLL.
    std::fs::write(root.path().join("child.exe"), &bytes).unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount_read_only(r"\Programs\", root.path());
    kernel.launches.enable();
    kernel
        .dynamic_exports
        .entry(pocket_kernel::GLES_CM_MODULE_HANDLE)
        .or_default();
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let mut launch = |kernel: &mut KernelState| {
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel,
        };
        queue_child_launch(
            &mut ctx,
            r"\Programs\child.exe".into(),
            String::new(),
            0,
            (0, 0, 0),
        )
        .unwrap()
    };
    let processes = kernel.object_handles.checkpoint_process_ids();
    assert_eq!(launch(&mut kernel), DispatchOutcome::ReturnedR0(0));
    assert_eq!(kernel.last_error(), 126);
    assert!(kernel.launches.pending().is_none());
    assert_eq!(kernel.object_handles.checkpoint_process_ids(), processes);

    let mut image = pocket_pe::load_bytes(&bytes).unwrap();
    kernel.ce_version = Some((5, 0, 0));
    assert!(!missing_graphics_import(&kernel, &image));
    kernel.ce_version = None;
    image.machine = pocket_pe::machine::MIPS_R4000;
    assert!(!missing_graphics_import(&kernel, &image));
    image.machine = pocket_pe::machine::ARM;
    image.managed_runtime = Some("v2.0".into());
    assert!(!missing_graphics_import(&kernel, &image));

    kernel
        .dynamic_exports
        .entry(pocket_kernel::GLES2_MODULE_HANDLE)
        .or_default();
    assert_eq!(launch(&mut kernel), DispatchOutcome::JumpTo(thunk.thunk_va));
    assert!(kernel.launches.pending().is_some());
}

#[test]
fn ce_native_loader_uses_the_mounted_overlay_for_dependency_resolution() {
    let installed = tempfile::tempdir().unwrap();
    let overlay = tempfile::tempdir().unwrap();
    for (root, directory) in [
        (installed.path(), "Apps"),
        (installed.path(), "Plugins"),
        (installed.path(), "Windows"),
        (overlay.path(), "Plugins"),
        (overlay.path(), "Windows"),
    ] {
        std::fs::create_dir(root.join(directory)).unwrap();
    }
    let fixture = loader_fixture_dll(None);
    std::fs::write(installed.path().join("Windows/System.dll"), &fixture).unwrap();
    std::fs::write(installed.path().join("Apps/system.dll"), b"shadowed").unwrap();
    std::fs::write(installed.path().join("Plugins/neighbor.dll"), b"shadowed").unwrap();
    std::fs::write(overlay.path().join("Plugins/Neighbor.dll"), &fixture).unwrap();
    std::fs::write(overlay.path().join("Windows/System.dll"), &fixture).unwrap();
    std::fs::write(
        installed.path().join("Plugins/Decoder.dll"),
        loader_fixture_dll(Some(("neighbor.dll", "Value"))),
    )
    .unwrap();

    let mut kernel = fresh_kernel();
    kernel.ce_version = Some((4, 2, 0));
    kernel.module_path = r"\Apps\Program.exe".into();
    kernel.vfs.set_default_dir(r"\Apps");
    kernel
        .vfs
        .mount_read_only_filesystem(r"\", installed.path());
    kernel.vfs.mount_filesystem(r"\", overlay.path());
    kernel
        .module_search_dirs
        .push(installed.path().join("Apps"));
    kernel.vfs.delete(r"\Apps\system.dll").unwrap();
    assert_eq!(
        kernel.find_module_file("system.dll"),
        Some(overlay.path().join("Windows/System.dll"))
    );
    assert!(kernel.find_module_file(r"\Missing\system.dll").is_none());

    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let base = load_resource_module(&mut ctx, r"\Plugins\Decoder.dll")
        .unwrap()
        .unwrap();
    let parent = ctx.kernel.module_by_handle(base).unwrap();
    assert_eq!(parent.dependencies.len(), 1);
    let dependency = ctx.kernel.module_by_handle(parent.dependencies[0]).unwrap();
    assert_eq!(
        ctx.kernel.vfs.guest_path_key(&dependency.guest_path),
        "/plugins/neighbor.dll"
    );
    assert!(ctx
        .kernel
        .module_by_name(r"\Windows\neighbor.dll")
        .is_none());
    assert_eq!(
        ctx.kernel
            .module_by_name(r"\PLUGINS\NEIGHBOR")
            .unwrap()
            .handle,
        dependency.handle
    );
    let dependency_base = dependency.base;
    ctx.cpu.write_reg(ArmReg::R0, base).unwrap();
    assert_eq!(
        free_library(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.kernel.loaded_modules().is_empty());
    assert!(ctx.cpu.read_mem(base + 0x1000, 1).is_err());
    assert!(ctx.cpu.read_mem(dependency_base + 0x1000, 1).is_err());
}

#[test]
fn native_decoder_imports_use_hle_zlib_without_a_host_dll() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let fixtures = tempfile::tempdir().unwrap();
    let fixture = fixtures.path().join("decoder.dll");
    std::fs::write(&fixture, loader_fixture_dll(Some(("ZLIB.dll", "inflate")))).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let base = map_resource_module(&mut ctx, &fixture, "decoder.dll")
        .unwrap()
        .unwrap();
    assert_eq!(ctx.kernel.loaded_modules().len(), 1);
    assert!(ctx.kernel.loaded_modules()[0].dependencies.is_empty());
    assert!(ctx.kernel.runtime_thunks.values().any(|import| {
        import.dll.eq_ignore_ascii_case("zlib.dll")
            && import.binding == pocket_pe::ImportBinding::Name("inflate".into())
    }));
    unload_module(&mut ctx, base).unwrap();
    assert!(ctx.kernel.runtime_thunks.is_empty());
}

#[test]
fn native_decoder_keeps_a_supplied_zlib_and_its_exports() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let fixtures = tempfile::tempdir().unwrap();
    let fixture = fixtures.path().join("decoder.dll");
    std::fs::write(&fixture, loader_fixture_dll(Some(("ZLIB.dll", "Value")))).unwrap();
    std::fs::write(fixtures.path().join("zlib.dll"), loader_fixture_dll(None)).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let base = map_resource_module(&mut ctx, &fixture, "decoder.dll")
        .unwrap()
        .unwrap();
    assert_eq!(ctx.kernel.loaded_modules().len(), 2);
    let dependency = ctx.kernel.module_by_name("zlib.dll").unwrap().base;
    assert_eq!(
        ctx.kernel
            .module_by_name("decoder.dll")
            .unwrap()
            .dependencies,
        vec![dependency]
    );
    let iat = ctx.cpu.read_u32_le(base + 0x1c00).unwrap();
    assert_eq!(iat, ctx.kernel.dynamic_exports[&dependency]["Value"]);
    assert!(!ctx
        .kernel
        .runtime_thunks
        .values()
        .any(|import| import.dll.eq_ignore_ascii_case("zlib.dll")));
    unload_module(&mut ctx, base).unwrap();
    assert!(ctx.kernel.module_by_name("decoder.dll").is_none());
    // This low-level helper unloads one image; normal FreeLibrary walks
    // the collected dependency group after its detach callbacks.
    unload_module(&mut ctx, dependency).unwrap();
    assert!(ctx.kernel.loaded_modules().is_empty());
}

#[test]
fn image_entry_page_oom_rolls_back_loader_reservations() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(9 * 4096, 8).unwrap();
    assert!(kernel.heap.attach_ram(Some(ram.clone())));
    let allocation = kernel.heap.alloc(1).unwrap(); // all program RAM is occupied
    let thunk = dummy_thunk();
    let fixtures = tempfile::tempdir().unwrap();
    let fixture = fixtures.path().join("pageprobe.dll");
    std::fs::write(&fixture, loader_fixture_dll(None)).unwrap();
    let next = kernel.module_slots().high_water_mark();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        map_resource_module(&mut ctx, &fixture, "pageprobe.dll").unwrap(),
        None
    );
    assert_eq!(ctx.kernel.recorded_error(0), Some(8));
    assert_eq!(ctx.kernel.module_slots().high_water_mark(), next);
    assert!(ctx.kernel.module_slots().recycled().is_empty());
    assert!(ctx.kernel.loaded_modules().is_empty());
    assert!(ctx.kernel.dynamic_exports.is_empty());
    assert!(ctx.cpu.read_mem(next + 0x1000, 1).is_err());
    assert_eq!(ram.snapshot().program_used, 1);
    ctx.kernel.heap.free(allocation);
    // The full image spans 35 pages, but the loader needs only its entry page.
    let base = map_resource_module(&mut ctx, &fixture, "pageprobe.dll")
        .unwrap()
        .unwrap();
    assert_eq!(ram.snapshot().program_used, 1);
    assert!(matches!(
        ctx.cpu.read_mem(base + 0x3000, 1),
        Err(pocket_cpu::CpuError::ImageOutOfMemory { .. })
    ));
    unload_module(&mut ctx, base).unwrap();
    assert_eq!(ram.snapshot().program_used, 0);
}

#[test]
fn driver_load_requires_resident_ram_and_releases_it_on_unload() {
    let fixtures = tempfile::tempdir().unwrap();
    let image = fixtures.path().join("driver.dll");
    std::fs::write(&image, loader_fixture_dll(None)).unwrap();
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.heap = Heap::new(0x5000_0000, 0x40000);
    let ram = pocket_kernel::memory_division::MemoryDivision::new(72 * 4096, 8).unwrap();
    assert!(kernel.heap.attach_ram(Some(ram.clone())));
    let allocation = kernel.heap.alloc(40 * 4096).unwrap();
    let initial_usage = ram.snapshot().program_used;
    let next = kernel.module_slots().high_water_mark();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };

    assert_eq!(
        map_resource_module_mode(&mut ctx, &image, "driver.dll", ModuleLoadMode::Resident).unwrap(),
        None
    );
    assert_eq!(ctx.kernel.recorded_error(0), Some(8));
    assert!(ctx.kernel.loaded_modules().is_empty());
    assert_eq!(ctx.kernel.module_slots().high_water_mark(), next);
    assert_eq!(ram.snapshot().program_used, initial_usage);
    assert!(ctx.cpu.read_mem(next + 0x3000, 1).is_err());

    ctx.kernel.heap.free(allocation);
    let base = map_resource_module_mode(&mut ctx, &image, "driver.dll", ModuleLoadMode::Resident)
        .unwrap()
        .unwrap();
    let resident_usage = ram.snapshot().program_used;
    assert!(resident_usage > 1);
    ctx.cpu.read_mem(base + 0x3000, 1).unwrap();
    assert_eq!(ram.snapshot().program_used, resident_usage);
    unload_module(&mut ctx, base).unwrap();
    assert_eq!(ram.snapshot().program_used, 0);
}

#[test]
fn failed_native_import_preserves_cached_dependency_and_slot_allocator() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let fixtures = tempfile::tempdir().unwrap();
    let fixture = fixtures.path();
    for (name, import) in [
        ("depleaf.dll", None),
        ("depmissing.dll", Some(("does-not-exist.dll", "Value"))),
        ("depbadexport.dll", Some(("depleaf.dll", "Missing"))),
    ] {
        std::fs::write(fixture.join(name), loader_fixture_dll(import)).unwrap();
    }
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let leaf = map_resource_module(&mut ctx, &fixture.join("depleaf.dll"), "depleaf.dll")
        .unwrap()
        .unwrap();
    ctx.kernel.set_module_attached(leaf, true);
    ctx.cpu.read_mem(leaf + 0x1000, 1).unwrap();
    let pages = ctx.kernel.heap.program_pages();
    let next = ctx.kernel.module_slots().high_water_mark();
    let slots = ctx.kernel.module_slots().recycled().to_vec();
    let exports = ctx.kernel.dynamic_exports[&leaf].clone();
    let hooks = ctx.kernel.runtime_thunks.len();
    for (name, error) in [("depmissing.dll", 126), ("depbadexport.dll", 127)] {
        assert_eq!(
            map_resource_module(&mut ctx, &fixture.join(name), name).unwrap(),
            None
        );
        assert_eq!(ctx.kernel.loaded_modules().len(), 1);
        assert_eq!(ctx.kernel.loaded_modules()[0].refcount, 1);
        assert!(ctx.kernel.loaded_modules()[0].attached);
        assert_eq!(ctx.kernel.heap.program_pages(), pages);
        assert_eq!(ctx.kernel.module_slots().high_water_mark(), next);
        assert_eq!(ctx.kernel.module_slots().recycled(), slots);
        assert_eq!(ctx.kernel.dynamic_exports[&leaf], exports);
        assert_eq!(ctx.kernel.runtime_thunks.len(), hooks);
        assert_eq!(ctx.kernel.recorded_error(0), Some(error));
        assert!(ctx.cpu.read_mem(next + 0x1000, 1).is_err());
        assert!(ctx.cpu.read_mem(leaf + 0x1000, 1).is_ok());
    }
}

#[test]
fn rejected_importer_detaches_only_new_dependencies_and_keeps_cached_leaf() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let leaf = lifecycle_test_module(0x30000000, 0x30001000);
    let mut importer = lifecycle_test_module(0x31000000, 0x31001000);
    importer.attached = false;
    importer.refcount = 1;
    importer.dependencies.push(leaf.base);
    for module in [leaf, importer] {
        kernel.publish_module(module);
    }
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        begin_module_attach(&mut ctx, 0x31000000).unwrap(),
        DispatchOutcome::JumpTo(0x31001000)
    );
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        finish_module_attach(&mut ctx).unwrap(),
        Some(DispatchOutcome::ReturnedR0(0))
    );
    assert_eq!(ctx.kernel.loaded_modules().len(), 1);
    assert_eq!(ctx.kernel.loaded_modules()[0].base, 0x30000000);
    assert_eq!(ctx.kernel.loaded_modules()[0].refcount, 2);
    assert!(ctx.kernel.loaded_modules()[0].attached);
    assert_eq!(ctx.kernel.recorded_error(0), Some(1114));
    assert!(ctx.kernel.module_attach_frames.is_empty());
}

#[test]
fn supplied_mfc_runtime_preference_is_optional_and_scoped() {
    let root = tempfile::tempdir().unwrap();
    let mut kernel = fresh_kernel();
    kernel.module_search_dirs.push(root.path().to_path_buf());
    let mut thunk = dummy_thunk();
    thunk.dll = "mfcce300.dll".into();
    assert!(!native_import_preferred(&kernel, &thunk));
    std::fs::write(root.path().join("MFCCE300.DLL"), []).unwrap();
    assert!(native_import_preferred(&kernel, &thunk));
    thunk.dll = "zlib.dll".into();
    assert!(!native_import_preferred(&kernel, &thunk));
    std::fs::write(root.path().join("ZLIB.DLL"), []).unwrap();
    assert!(native_import_preferred(&kernel, &thunk));
    thunk.dll = "coredll.dll".into();
    std::fs::write(root.path().join("coredll.dll"), []).unwrap();
    assert!(!native_import_preferred(&kernel, &thunk));
    let mut resident = lifecycle_test_module(0x30000000, 0x30001000);
    resident.name = "mfcce300.dll".into();
    kernel.publish_module(resident);
    std::fs::remove_file(root.path().join("MFCCE300.DLL")).unwrap();
    thunk.dll = "mfcce300.dll".into();
    assert!(native_import_preferred(&kernel, &thunk));
}

#[test]
fn native_import_preserves_btdrt_discovery_thunks() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    let mut module = lifecycle_test_module(0x31000000, 0x31001000);
    module.name = "btdrt.dll".into();
    module.attached = true;
    kernel.publish_module(module);
    let names = [
        "BthSetSecurityUI",
        "BthNsLookupServiceBegin",
        "BthNsLookupServiceNext",
        "BthNsLookupServiceEnd",
    ];
    let mut exports = std::collections::HashMap::new();
    for (index, name) in names.into_iter().enumerate() {
        let iat_va = 0x1100 + index as u32 * 4;
        cpu.write_mem(iat_va, &(0x70000000u32 + index as u32 * 4).to_le_bytes())
            .unwrap();
        kernel.image_imports.push(pocket_pe::ImportSymbol {
            dll: "BTDRT.dll".into(),
            binding: pocket_pe::ImportBinding::Name(name.into()),
            iat_va,
        });
        exports.insert(name.into(), 0x31001000u32);
    }
    kernel.dynamic_exports.insert(0x31000000, exports);
    let thunk = pocket_kernel::Thunk {
        dll: "btdrt.dll".into(),
        binding: pocket_pe::ImportBinding::Name(names[0].into()),
        friendly_name: None,
        thunk_va: 0x70000000,
        iat_va: 0x1100,
    };
    assert_eq!(
        native_import(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(0x31001000)
    );
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 0x31001000);
    for index in 1..4 {
        assert_eq!(
            cpu.read_u32_le(0x1100 + index * 4).unwrap(),
            0x70000000 + index * 4
        );
    }
}

#[test]
fn native_data_import_is_bound_and_pins_the_dll_before_main() {
    let root = tempfile::tempdir().unwrap();
    let mut dll = loader_fixture_dll(None);
    // Export Value from .data instead of .text.
    dll[0xc2c..0xc30].copy_from_slice(&0x3000u32.to_le_bytes());
    std::fs::write(root.path().join("loader-test.dll"), dll).unwrap();
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(
        pocket_kernel::KERNEL_TRAP_BASE,
        0x1000,
        Prot::READ | Prot::EXEC,
    )
    .unwrap();
    let mut kernel = fresh_kernel();
    kernel.module_search_dirs.push(root.path().to_path_buf());
    kernel.image_imports.push(pocket_pe::ImportSymbol {
        dll: "loader-test.dll".into(),
        binding: pocket_pe::ImportBinding::Name("Value".into()),
        iat_va: 0x1100,
    });
    cpu.write_reg(ArmReg::R0, 0x1234).unwrap();
    let entry = attach_static_imports(&mut cpu, &mut kernel, false).unwrap();
    let base = kernel.loaded_modules()[0].base;
    assert_eq!(entry, Some(base + 0x1000));
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), base + 0x3000);
    cpu.write_reg(ArmReg::R0, 1).unwrap();
    assert_eq!(
        attach_static_imports(&mut cpu, &mut kernel, true).unwrap(),
        None
    );
    assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0x1234);
    assert!(kernel.loaded_modules()[0].attached);
    assert_eq!(kernel.loaded_modules()[0].refcount, 0);
    assert!(kernel.unreachable_runtime_modules().is_empty());
}

#[test]
fn native_import_binds_function_and_data_iat_as_one_runtime() {
    for missing_export in [false, true] {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(0x1100, &[0x55; 12]).unwrap();
        let mut kernel = fresh_kernel();
        let mut module = lifecycle_test_module(0x31000000, 0x31001000);
        module.name = "mfcce300.dll".into();
        module.attached = true;
        kernel.publish_module(module);
        let mut exports = std::collections::HashMap::from([
            ("#644".to_owned(), 0x31001000),
            ("#181".to_owned(), 0x31001100),
            ("class-data".to_owned(), 0x31002000),
        ]);
        if missing_export {
            exports.remove("class-data");
        }
        kernel.dynamic_exports.insert(0x31000000, exports);
        kernel.image_imports = vec![
            pocket_pe::ImportSymbol {
                dll: "MFCCE300.dll".into(),
                binding: pocket_pe::ImportBinding::Ordinal(644),
                iat_va: 0x1100,
            },
            pocket_pe::ImportSymbol {
                dll: "MFCCE300.dll".into(),
                binding: pocket_pe::ImportBinding::Ordinal(181),
                iat_va: 0x1104,
            },
            pocket_pe::ImportSymbol {
                dll: "MFCCE300.dll".into(),
                binding: pocket_pe::ImportBinding::Name("class-data".into()),
                iat_va: 0x1108,
            },
        ];
        let thunk = pocket_kernel::Thunk {
            dll: "mfcce300.dll".into(),
            binding: pocket_pe::ImportBinding::Ordinal(644),
            friendly_name: None,
            thunk_va: 0x70000000,
            iat_va: 0x1100,
        };
        let result = native_import(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        });
        if missing_export {
            assert!(result.is_err());
            assert_eq!(cpu.read_mem(0x1100, 12).unwrap(), [0x55; 12]);
        } else {
            assert_eq!(result.unwrap(), DispatchOutcome::JumpTo(0x31001000));
            let expected: Vec<_> = [0x31001000u32, 0x31001100, 0x31002000]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            assert_eq!(cpu.read_mem(0x1100, 12).unwrap(), expected);
        }
    }
}

#[test]
fn image_socket_lookup_is_scoped_for_both_get_proc_address_variants() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_kernel::{OLE32_MODULE_HANDLE, WS2_MODULE_HANDLE};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    kernel
        .gles_local_ordinals
        .insert("ws2.dll".into(), [(71, "listen".into())].into());
    kernel
        .dynamic_exports
        .insert(WS2_MODULE_HANDLE, [("#71".into(), 0x70001000)].into());
    kernel
        .dynamic_exports
        .insert(OLE32_MODULE_HANDLE, [("#11".into(), 0x70002000)].into());
    for api in ["GetProcAddressA", "GetProcAddressW"] {
        for (ordinal, expected) in [(71, 0x70001000), (11, 0)] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    api,
                    &[WS2_MODULE_HANDLE, ordinal]
                ),
                DispatchOutcome::ReturnedR0(expected)
            );
        }
    }
}

#[test]
fn runtime_module_attach_restores_caller_and_scopes_exports() {
    for success in [false, true] {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let base = 0x30000000;
        kernel.publish_module(LoadedModule {
            dependencies: vec![],
            attached: false,
            satellites: Vec::new(),
            resident_regions: Vec::new(),
            handle: base,
            base,
            name: "audio.dll".into(),
            guest_path: String::new(),
            image_size: 0x2000,
            image_entry: base + 0x1000,
            resources: vec![],
            refcount: 1,
        });
        kernel.dynamic_exports.insert(
            base,
            [
                ("Start".into(), base + 0x1100),
                ("#7".into(), base + 0x1100),
            ]
            .into_iter()
            .collect(),
        );
        cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
        cpu.write_reg(ArmReg::R1, 23).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x12340).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x50001000).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(resolve_dynamic_export(&ctx, base, "Start"), base + 0x1100);
        assert_eq!(resolve_dynamic_export(&ctx, base, "#7"), base + 0x1100);
        assert_eq!(resolve_dynamic_export(&ctx, base, "start"), 0);
        assert_eq!(
            resolve_dynamic_export(&ctx, base, "InitCommonControlsEx"),
            0
        );
        assert_eq!(
            begin_module_attach(&mut ctx, base).unwrap(),
            DispatchOutcome::JumpTo(base + 0x1000)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), base);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 1);
        // A nested invocation at a lower SP must not consume the callback.
        ctx.cpu.write_reg(ArmReg::Sp, 0x50000ff0).unwrap();
        assert_eq!(finish_module_attach(&mut ctx).unwrap(), None);
        ctx.cpu.write_reg(ArmReg::Sp, 0x50001000).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, u32::from(success)).unwrap();
        assert_eq!(
            finish_module_attach(&mut ctx).unwrap(),
            Some(DispatchOutcome::ReturnedR0(if success { base } else { 0 }))
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x12340);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 23);
        assert!(ctx.kernel.module_attach_frames.is_empty());
        assert_eq!(ctx.kernel.loaded_modules().len(), usize::from(success));
        assert_eq!(resolve_dynamic_export(&ctx, base, "Start") != 0, success);
    }
}

#[test]
fn masg_start_preserves_the_supplied_notification_event() {
    for manual_reset in [false, true] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let handle = kernel
            .vfs
            .open("MAS1:", pocket_kernel::vfs::Access::ReadWrite, false)
            .unwrap();
        let callback = 0xdeade020u32;
        kernel.events.insert(
            callback,
            pocket_kernel::EventObject {
                manual_reset,
                signalled: false,
            },
        );
        let count = kernel.events.len();
        cpu.write_mem(0x3000, &callback.to_le_bytes()).unwrap();
        cpu.write_reg(ArmReg::R0, handle).unwrap();
        cpu.write_reg(ArmReg::R1, 0x001d0ff0).unwrap();
        cpu.write_reg(ArmReg::R2, 0x2000).unwrap();
        cpu.write_reg(ArmReg::R3, 4).unwrap();
        for (offset, value) in [(0, 0x3000u32), (4, 4), (8, 0x4000), (12, 0)] {
            cpu.write_mem(0x9000 + offset, &value.to_le_bytes())
                .unwrap();
        }
        assert_eq!(
            device_io_control(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk
            })
            .unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(kernel.vfs.mp3_callback_event(handle), callback);
        assert_eq!(cpu.read_u32_le(0x3000).unwrap(), callback);
        assert_eq!(kernel.events.len(), count);
        assert_eq!(
            kernel.events.get(&callback).unwrap().manual_reset,
            manual_reset
        );
        // The stream still references the same event on restart.
        cpu.write_reg(ArmReg::R0, handle).unwrap();
        cpu.write_reg(ArmReg::R1, 0x001d0ff0).unwrap();
        cpu.write_reg(ArmReg::R2, 0x2000).unwrap();
        cpu.write_reg(ArmReg::R3, 4).unwrap();
        let _ = device_io_control(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        })
        .unwrap();
        assert_eq!(kernel.vfs.mp3_callback_event(handle), callback);
        assert_eq!(kernel.events.len(), count);
    }
}

#[test]
fn satisfied_wait_worker_yields_without_losing_result_or_event_semantics() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut main = [0; 17];
    main[15] = 0x10100;
    main[13] = 0x9000;
    kernel.threads.push(GuestThread::new(
        0x10200, 0, 0x9000, 0x1000, 0x10300, 0x10100, 0xdead7c00, main,
    ));
    kernel.threads[0].started = true;
    kernel.current_thread = 1;
    kernel.events.insert(
        0xdeade010,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: true,
        },
    );
    kernel.events.insert(
        0xdeade011,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    cpu.write_mem(0x2000, &0xdeade011u32.to_le_bytes()).unwrap();
    cpu.write_mem(0x2004, &0xdeade010u32.to_le_bytes()).unwrap();
    cpu.write_reg(ArmReg::R0, 2).unwrap();
    cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    cpu.write_reg(ArmReg::R3, u32::MAX).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x10280).unwrap();
    assert_eq!(
        wait_for_multiple_objects(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(0x10100)
    );
    assert_eq!(kernel.current_thread, 0);
    assert_eq!(kernel.threads[0].worker_regs[0], 1);
    assert_eq!(kernel.threads[0].worker_regs[15], 0x10280);
    assert!(!kernel.threads[0].parked_in_pump);
    assert!(kernel.events.get(&0xdeade010).unwrap().signalled);
    // The next eligible worker can run even though the first event stays set.
    let mut audio = GuestThread::new(
        0x10400, 0, 0x9000, 0x1000, 0x10500, 0x10100, 0xdead7c01, main,
    );
    audio.started = true;
    audio.worker_saved = true;
    audio.worker_regs[15] = 0x10400;
    kernel.threads.push(audio);
    kernel.worker_schedule_cursor = 1;
    assert_eq!(
        resume_worker(
            &mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk
            },
            0
        )
        .unwrap(),
        Some(DispatchOutcome::JumpTo(0x10400))
    );
    // Auto-reset events are consumed once, before the completed wait yields.
    kernel.events.get_mut(&0xdeade011).unwrap().signalled = true;
    cpu.write_reg(ArmReg::R0, 0xdeade011).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x10480).unwrap();
    assert!(matches!(
        wait_for_single_object(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(_)
    ));
    assert!(!kernel.events.get(&0xdeade011).unwrap().signalled);
    assert_eq!(kernel.threads[1].worker_regs[0], 0);
    assert_eq!(kernel.threads[1].worker_regs[15], 0x10480);
}

#[test]
fn post_quit_message_keeps_other_thread_cleanup_running() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.synthetic_message_budget = 0;
    kernel.threads.push(pocket_kernel::GuestThread::new(
        0x10000, 0, 0x9000, 0x1000, 0x20000, 0x10000, 0xdead1000, [0; 17],
    ));
    kernel.threads[0].messages.push_back((0x3bc, 0, 0));
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, 7).unwrap();
    post_quit_message(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert_eq!(kernel.synthetic_message_budget, 0);
    assert_eq!(kernel.posted_messages.front(), Some(&(0, WM_QUIT, 7, 0)));
    kernel.current_thread = 1;
    cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    assert_eq!(
        get_message_w(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(0x2004).unwrap(), 0x3bc);
    assert_eq!(kernel.posted_messages.len(), 1);
    cpu.write_reg(ArmReg::R0, 9).unwrap();
    post_quit_message(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    assert_eq!(
        get_message_w(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_u32_le(0x2004).unwrap(), WM_QUIT);
    assert_eq!(cpu.read_u32_le(0x2008).unwrap(), 9);
    kernel.current_thread = 0;
    cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    assert_eq!(
        get_message_w(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_u32_le(0x2008).unwrap(), 7);
}

#[test]
fn crt_absolute_save_failure_allows_battlestations_to_create_its_directories() {
    for parent_exists in [false, true] {
        let flash = tempfile::tempdir().unwrap();
        let card = tempfile::tempdir().unwrap();
        if parent_exists {
            std::fs::create_dir(flash.path().join("MyGames")).unwrap();
        }
        let mut kernel = fresh_kernel();
        kernel.vfs.mount_read_only("\\SD Card\\", card.path());
        kernel.vfs.mount_save_dir("\\Flash Disk\\", flash.path());
        kernel.vfs.set_default_dir("\\SD Card\\GZGA200038\\");
        let mut cpu = StubCpu::new();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let path = "\\Flash Disk\\MyGames\\Midway\\Midway96.sav";
        // Battlestations creates the directories only after fopen fails.
        assert_eq!(open_cstr_path(&mut ctx, path, "wb"), 0);
        assert!(!flash.path().join("midway96.sav").exists());
        if !parent_exists {
            ctx.kernel
                .vfs
                .create_directory("\\Flash Disk\\MyGames")
                .unwrap();
        }
        ctx.kernel
            .vfs
            .create_directory("\\Flash Disk\\MyGames\\Midway")
            .unwrap();
        let handle = open_cstr_path(&mut ctx, path, "wb");
        assert_ne!(handle, 0);
        let payload = vec![0x5a; 0x660];
        assert_eq!(ctx.kernel.vfs.write(handle, &payload), Some(payload.len()));
        assert!(ctx.kernel.vfs.close(handle));
        let handle = open_cstr_path(&mut ctx, path, "rb");
        assert_ne!(handle, 0);
        let mut bytes = vec![0; payload.len()];
        assert_eq!(ctx.kernel.vfs.read(handle, &mut bytes), Some(payload.len()));
        assert_eq!(bytes, payload);
        assert!(ctx.kernel.vfs.close(handle));
        assert!(!flash.path().join("midway96.sav").exists());
    }
}

#[test]
fn crt_absolute_writes_never_redirect_or_truncate_another_mount() {
    let flash = tempfile::tempdir().unwrap();
    let card = tempfile::tempdir().unwrap();
    std::fs::write(flash.path().join("midway96.sav"), b"existing save").unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount_read_only("\\SD Card\\", card.path());
    kernel.vfs.mount_save_dir("\\Flash Disk\\", flash.path());
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for path in [
        "\\SD Card\\Midway96.sav",
        "/SD Card/Midway96.sav",
        "\\Flash Disk\\missing\\Midway96.sav",
        "/Flash Disk/missing/Midway96.sav",
    ] {
        for mode in ["wb", "ab", "r+b"] {
            assert_eq!(open_cstr_path(&mut ctx, path, mode), 0, "{path} {mode}");
            assert_eq!(
                std::fs::read(flash.path().join("midway96.sav")).unwrap(),
                b"existing save"
            );
        }
    }
}

#[test]
fn crt_rooted_file_read_does_not_prepend_the_module_directory() {
    let root = std::env::temp_dir().join(format!("pockethle-rooted-read-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Game/SD Card/Game")).unwrap();
    std::fs::write(root.join("Game/asset.bin"), b"right").unwrap();
    std::fs::write(root.join("Game/SD Card/Game/asset.bin"), b"wrong").unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount("\\SD Card", &root);
    kernel.vfs.set_default_dir("\\SD Card\\Game");
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    for path in ["\\SD Card\\Game\\asset.bin", "/SD Card/Game/asset.bin"] {
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let handle = open_cstr_path(&mut ctx, path, "rb");
        assert_ne!(handle, 0);
        let mut bytes = [0; 5];
        assert_eq!(ctx.kernel.vfs.read(handle, &mut bytes), Some(5));
        assert_eq!(&bytes, b"right");
        ctx.kernel.vfs.close(handle);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn soft_single_to_i64_ignores_r1_and_returns_both_words() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    for (input, expected) in [
        (0.0_f32, 0_i64),
        (123.75, 123),
        (-123.75, -123),
        (4294967296.0, 4294967296),
    ] {
        for unrelated_r1 in [0_u32, 0x7ff0_0000, 0xffff_ffff] {
            cpu.write_reg(ArmReg::R0, input.to_bits()).unwrap();
            cpu.write_reg(ArmReg::R1, unrelated_r1).unwrap();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                thunk: &thunk,
                kernel: &mut kernel,
            };
            assert_eq!(soft_stoi64(&mut ctx).unwrap(), ret_i64(expected));
        }
    }
}

#[test]
fn soft_single_to_u64_ignores_r1_and_returns_both_words() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    for (input, expected) in [
        (0.0_f32, 0_u64),
        (123.75, 123),
        (4294967296.0, 4294967296),
        (-1.0, 0),
        (f32::NAN, 0),
    ] {
        for unrelated_r1 in [0_u32, 0x7ff0_0000, 0xffff_ffff] {
            cpu.write_reg(ArmReg::R0, input.to_bits()).unwrap();
            cpu.write_reg(ArmReg::R1, unrelated_r1).unwrap();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                thunk: &thunk,
                kernel: &mut kernel,
            };
            assert_eq!(
                soft_stou64(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0R1(expected as u32, (expected >> 32) as u32)
            );
        }
    }
}

#[test]
fn power_notifications_register_stop_and_close_queue() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    kernel.msg_queues.insert(
        1,
        pocket_kernel::MsgQueue::new(
            None,
            pocket_kernel::message_queue::QueueOptions {
                flags: 0,
                max_messages: 4,
                max_message_size: 36,
                read_access: true,
            },
        ),
    );
    cpu.write_reg(ArmReg::R0, 1).unwrap();
    cpu.write_reg(ArmReg::R1, 8).unwrap();
    let mut c = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    set_thread_error(&mut c, 123);
    let DispatchOutcome::ReturnedR0(h) = request_power_notifications(&mut c).unwrap() else {
        panic!()
    };
    assert_ne!(h, 0);
    assert_eq!(
        get_last_error(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(123)
    );
    c.cpu.write_reg(ArmReg::R0, h).unwrap();
    assert_eq!(
        stop_power_notifications(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        stop_power_notifications(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(6)
    );
    c.cpu.write_reg(ArmReg::R0, 1).unwrap();
    c.cpu.write_reg(ArmReg::R1, 16).unwrap();
    assert_eq!(
        request_power_notifications(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(87)
    );
    c.cpu.write_reg(ArmReg::R1, 8).unwrap();
    request_power_notifications(&mut c).unwrap();
    assert!(!c.kernel.power_notifications.is_empty());
    assert_eq!(
        close_msg_queue(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(c.kernel.power_notifications.is_empty());
}

#[test]
fn power_status_writes_ce_layout_and_rejects_invalid_outputs() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x3000, 0x1000, Prot::READ).unwrap();
    for update in [0, 1] {
        for (extended, length, returned, written) in
            [(false, 0, 1, 24), (true, 56, 56, 56), (true, 64, 56, 56)]
        {
            cpu.write_mem(0x1100, &[0xa5; 64]).unwrap();
            cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
            cpu.write_reg(ArmReg::R1, if extended { length } else { update })
                .unwrap();
            cpu.write_reg(ArmReg::R2, update).unwrap();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            };
            let result = if extended {
                get_system_power_status_ex2(&mut ctx)
            } else {
                get_system_power_status_ex(&mut ctx)
            };
            assert_eq!(result.unwrap(), DispatchOutcome::ReturnedR0(returned));
            let bytes = cpu.read_mem(0x1100, 64).unwrap();
            assert!(bytes[2] <= 100 || bytes[2] == 255);
            assert_eq!(bytes[3], 0);
            // Remaining/full lifetime may be available from the host.
            assert_eq!(&bytes[13..15], &[255, 255]);
            assert!(bytes[written..].iter().all(|byte| *byte == 0xa5));
        }
    }
    for (pointer, length) in [
        (0, 56),
        (0x1100, 55),
        (0x1ff0, 56),
        (0x3000, 56),
        (u32::MAX - 8, 56),
    ] {
        cpu.write_mem(0x1100, &[0xa5; 64]).unwrap();
        cpu.write_reg(ArmReg::R0, pointer).unwrap();
        cpu.write_reg(ArmReg::R1, length).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            get_system_power_status_ex2(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            get_last_error(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(87)
        );
        assert_eq!(cpu.read_mem(0x1100, 64).unwrap(), vec![0xa5; 64]);
    }
}

#[test]
fn wave_break_loop_shortens_pending_cursors_without_early_completion() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let handle = 0xdead4100;
    let format = pocket_kernel::audio::GuestFormat {
        sample_rate: 44100,
        channels: 1,
        bits_per_sample: 16,
    };
    kernel.wave_out.devices.insert(
        handle,
        pocket_kernel::WaveOutDevice {
            format,
            callback_kind: WaveCallbackKind::None,
            callback_target: 0,
            instance: 0,
            owner_thread: 0,
            paused: false,
        },
    );
    let tap = kernel.audio.tap();
    tap.drain_into(&mut []);
    kernel.audio.open_wave_stream(handle, format);
    assert!(kernel.audio.queue_wave_loop(handle, vec![10, 20, 30], 4));
    kernel.audio.push_wave_samples(handle, &[40]);
    for (index, (h, end)) in [(handle, 12), (handle, 13), (123, 12)]
        .into_iter()
        .enumerate()
    {
        let hdr = 0x1100 + index as u32 * 32;
        cpu.write_mem(hdr + 16, &WHDR_INQUEUE.to_le_bytes())
            .unwrap();
        kernel
            .wave_out
            .pending
            .push_back(pocket_kernel::PendingWaveBuffer {
                handle: h,
                hdr,
                end_cursor: end,
            });
    }
    tap.drain_into(&mut [0; 4]);
    cpu.write_reg(ArmReg::R0, handle).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        wave_out_break_loop(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        ctx.kernel
            .wave_out
            .pending
            .iter()
            .map(|v| v.end_cursor)
            .collect::<Vec<_>>(),
        vec![6, 7, 12]
    );
    retire_completed_wave_buffers(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.wave_out.pending.len(), 3);
    assert_eq!(
        ctx.cpu.read_mem(0x1110, 4).unwrap(),
        WHDR_INQUEUE.to_le_bytes()
    );
    ctx.cpu.write_reg(ArmReg::R0, 123).unwrap();
    assert_eq!(
        wave_out_break_loop(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(5)
    );
    let mut output = [0; 2];
    tap.drain_into(&mut output);
    assert_eq!(output, [20, 30]);
    retire_completed_wave_buffers(&mut ctx).unwrap();
    assert_eq!(
        ctx.cpu.read_mem(0x1110, 4).unwrap(),
        WHDR_DONE.to_le_bytes()
    );
    assert_eq!(
        ctx.cpu.read_mem(0x1130, 4).unwrap(),
        WHDR_INQUEUE.to_le_bytes()
    );
    let mut suffix = [0];
    tap.drain_into(&mut suffix);
    assert_eq!(suffix, [40]);
    retire_completed_wave_buffers(&mut ctx).unwrap();
    assert_eq!(
        ctx.cpu.read_mem(0x1130, 4).unwrap(),
        WHDR_DONE.to_le_bytes()
    );
    assert_eq!(ctx.kernel.wave_out.pending.len(), 1); // other handle unaffected
}

#[test]
fn send_message_to_desktop_does_not_enter_application_wndproc() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.wnd_proc = 0x0007_ca14;
    cpu.write_reg(ArmReg::R0, FAKE_DESKTOP_HWND).unwrap();
    cpu.write_reg(ArmReg::R1, 0x0368).unwrap();
    cpu.write_reg(ArmReg::R2, 1).unwrap();
    cpu.write_reg(ArmReg::R3, 0).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        send_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn hidden_main_window_waits_for_explicit_show_before_sizing_and_focus() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x10000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x11000).unwrap();
    kernel.heap = Heap::new(0x12000, 0x8000);
    kernel.wnd_proc = 0x10000;
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        create_window_ex_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10000)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_CREATE);
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        create_window_ex_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(FAKE_HWND)
    );
    assert!(ctx.kernel.pending_startup.is_empty());

    ctx.kernel
        .pending_startup
        .extend([(WM_ACTIVATE, 1, 0), (WM_SETFOCUS, 0, 0)]);
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, SW_HIDE).unwrap();
    assert!(matches!(
        show_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(_)
    ));
    assert!(ctx.kernel.pending_startup.is_empty());
    assert!(!ctx.kernel.synthetic_size_sent);

    ctx.cpu.write_reg(ArmReg::R1, 5).unwrap(); // SW_SHOW
    assert_eq!(
        show_window(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10000)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_SIZE);
    assert_eq!(ctx.kernel.active_window(), FAKE_HWND);
    assert!(ctx
        .kernel
        .pending_startup
        .iter()
        .map(|m| m.0)
        .eq([WM_SHOWWINDOW, WM_SETFOCUS]));
}

// Observed before the active HWND reader was introduced. Check complete
// queues, including the absence of duplicate or unexpected notifications.
#[track_caller]
pub(super) fn assert_window_state(
    k: &KernelState,
    active_and_focus: (u32, u32),
    visibility: &[(u32, bool)],
    panels: &[u32],
    z_order: &[u32],
    posted: &[(u32, u32, u32, u32)],
) {
    assert_eq!((k.active_window(), k.controls.focus), active_and_focus);
    assert_eq!(k.window_visibility.len(), visibility.len());
    for &(hwnd, visible) in visibility {
        assert_eq!(k.window_visibility.get(&hwnd), Some(&visible));
    }
    assert_eq!(k.controls.panel_handles().collect::<Vec<_>>(), panels);
    for &hwnd in panels {
        assert!(k.controls.panel(hwnd).unwrap().visible);
    }
    assert_eq!(k.window_aux.classic.z_order.as_slice(), z_order);
    assert_eq!(
        k.posted_messages.iter().copied().collect::<Vec<_>>(),
        posted
    );
}

#[track_caller]
pub(super) fn assert_modal_stack(k: &KernelState, panels: &[u32]) {
    let active = panels.last().copied().unwrap_or(FAKE_HWND);
    let visible = panels.iter().map(|&h| (h, true)).collect::<Vec<_>>();
    let paints = panels
        .iter()
        .map(|&h| (h, WM_PAINT, 0, 0))
        .collect::<Vec<_>>();
    assert_window_state(k, (active, 0), &visible, panels, &[], &paints);
}

#[test]
fn active_window_fallback_does_not_change_the_stored_handle() {
    let k = fresh_kernel();
    assert_eq!(k.active_window(), 0);
    assert_eq!(active_window(&k), FAKE_HWND);
    assert_eq!(k.active_window(), 0);
}

#[test]
fn ce_first_show_activates_once_before_focus_unless_suppressed() {
    check_first_show_activation(|kernel| {
        kernel.ce_version = Some((6, 0, 0));
        kernel.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
    });
}

#[test]
fn gizmondo_first_show_activates_once_before_focus_unless_suppressed() {
    check_first_show_activation(|kernel| {
        kernel.registry.set_volatile_value(
            r"HKLM\System\Platform",
            "PlatformType",
            pocket_kernel::registry::RegistryValue::Sz("Gizmondo Terminal".into()),
        );
    });
}

fn check_first_show_activation(configure: impl Fn(&mut KernelState)) {
    for (cmd, ex_style, activates) in [
        (1, 0, true),
        (5, 0, true),
        (4, 0, false),
        (8, 0, false),
        (7, 0, false),
        (5, 0x0800_0000, false),
    ] {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        configure(&mut kernel);
        kernel.activate_preserving_focus(42);
        kernel.window_procs.insert(FAKE_HWND, 0x10000);
        kernel.window_styles.insert(FAKE_HWND, (0, ex_style));
        kernel.window_visibility.insert(FAKE_HWND, false);
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_window_state(ctx.kernel, (42, 0), &[(FAKE_HWND, false)], &[], &[], &[]);
        assert!(ctx.kernel.pending_startup.is_empty());
        ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, cmd).unwrap();
        assert_eq!(
            show_window(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x10000)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_SIZE);
        assert_eq!(
            show_window(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        let mut expected = vec![(WM_SHOWWINDOW, 1, 0)];
        if activates {
            expected.extend([(WM_ACTIVATE, 1, 42), (WM_SETFOCUS, 0, 0)]);
        }
        assert_eq!(ctx.kernel.pending_startup, expected);
        let check_shown = |k: &KernelState| {
            let z_order: &[u32] = if activates { &[FAKE_HWND] } else { &[] };
            assert_window_state(
                k,
                (if activates { FAKE_HWND } else { 42 }, 0),
                &[(FAKE_HWND, true)],
                &[],
                z_order,
                &[(FAKE_HWND, WM_PAINT, 0, 0)],
            );
        };
        check_shown(ctx.kernel);
        ctx.kernel.pending_startup.clear();
        ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, cmd).unwrap();
        show_window(&mut ctx).unwrap();
        check_shown(ctx.kernel);
        assert!(ctx.kernel.pending_startup.is_empty());
    }
}

#[test]
fn show_window_invalidates_a_newly_visible_window_once() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.synthetic_size_sent = true;
    kernel.window_procs.insert(FAKE_HWND, 0x10000);
    kernel.window_rects.insert(FAKE_HWND, (0, 0, 320, 240));
    kernel.window_styles.insert(FAKE_HWND, (0, 0));
    kernel.window_visibility.insert(FAKE_HWND, false);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 5).unwrap(); // SW_SHOW
    show_window(&mut ctx).unwrap();
    assert!(ctx
        .kernel
        .gdi
        .pending_window_updates
        .contains_key(&FAKE_HWND));

    ctx.kernel.gdi.pending_window_updates.remove(&FAKE_HWND);
    ctx.kernel.posted_messages.clear();
    show_window(&mut ctx).unwrap();
    assert!(!ctx
        .kernel
        .gdi
        .pending_window_updates
        .contains_key(&FAKE_HWND));
    assert!(ctx.kernel.posted_messages.is_empty());
}

#[test]
fn initial_focus_follows_implicit_show_but_waits_for_explicitly_positioned_windows() {
    const POPUP: u32 = 0x8000_0000;
    const DEFAULT_X: u32 = 0x8000_0000;
    for (action, visible, extra, x, deferred) in [
        (pocket_kernel::gapi::VK_RETURN, true, POPUP, 0, false),
        (pocket_kernel::gapi::VK_RETURN, true, 0, DEFAULT_X, false),
        (pocket_kernel::gapi::VK_RETURN, true, 0, 0, true),
        (pocket_kernel::gapi::VK_RETURN, true, 0, 32, true),
        (pocket_kernel::gapi::VK_RETURN, false, 0, DEFAULT_X, false),
        (pocket_kernel::gapi::VK_A, true, 0, DEFAULT_X, false),
    ] {
        let mut cpu = StubCpu::new();
        let rw = pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE;
        cpu.map_region(0x8000, 0x1000, rw).unwrap();
        cpu.write_mem(0x8000, &x.to_le_bytes()).unwrap();
        let mut kernel = fresh_kernel();
        kernel.gapi_action_key = action;
        kernel.window_procs.insert(FAKE_HWND, 0x10000);
        kernel.window_visibility.insert(FAKE_HWND, visible);
        kernel
            .window_styles
            .insert(FAKE_HWND, (if visible { WS_VISIBLE | extra } else { 0 }, 0));
        let sequence = [
            (WM_SHOWWINDOW, 1, 0),
            (WM_ACTIVATE, 1, 0),
            (WM_SETFOCUS, 0, 0),
        ];
        kernel.pending_startup.extend(sequence);
        let frame = GuestCallFrame {
            args: [0, 0x2000, 0x3000, WS_VISIBLE | extra],
            sp: 0x8000,
            lr: 0x12345678,
        };
        begin_window_callback(&mut kernel, frame, CreateStage::Size, FAKE_HWND);
        cpu.write_reg(ArmReg::Sp, frame.sp).unwrap();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let sent = action == pocket_kernel::gapi::VK_RETURN && visible;
        if sent {
            for (msg, wp, lp) in sequence
                .into_iter()
                .filter(|m| m.0 != WM_ACTIVATE && (!deferred || m.0 != WM_SETFOCUS))
            {
                ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
                assert_eq!(
                    create_window_ex_w(&mut ctx).unwrap(),
                    DispatchOutcome::JumpTo(0x10000)
                );
                assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), FAKE_HWND);
                assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), msg);
                assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), wp);
                assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), lp);
            }
        }
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert_eq!(
            create_window_ex_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(FAKE_HWND)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), frame.lr);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), frame.args[1]);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), frame.args[2]);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), frame.args[3]);
        assert_eq!(
            ctx.kernel.pending_startup.len(),
            if sent { 1 + usize::from(deferred) } else { 3 }
        );
        if sent {
            assert_eq!(
                ctx.kernel.pending_startup.front(),
                Some(&(WM_ACTIVATE, 1, 0))
            );
        }
        if sent {
            // The caller can initialize its running clock here. A later
            // redundant ShowWindow must not send another initial focus.
            ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
            ctx.cpu.write_reg(ArmReg::R1, 1).unwrap();
            assert_eq!(
                show_window(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(0x10000)
            );
            assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_SIZE);
            ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
            assert_eq!(
                show_window(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(
                ctx.kernel.pending_startup.front(),
                Some(&(WM_ACTIVATE, 1, 0))
            );
            let expected = if deferred {
                &sequence[1..]
            } else {
                &sequence[1..2]
            };
            assert!(ctx.kernel.pending_startup.iter().eq(expected.iter()));
        }
    }
}

#[test]
fn gapi_pocket_pc_focus_is_sent_before_show_returns_legacy_queue_unchanged() {
    for action in [pocket_kernel::gapi::VK_A, pocket_kernel::gapi::VK_RETURN] {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        kernel.gapi_action_key = action;
        let proc_va = 0x10000;
        kernel.window_procs.insert(FAKE_HWND, proc_va);
        kernel.pending_startup.push_back((WM_SETFOCUS, 0, 0));
        cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
        cpu.write_reg(ArmReg::R1, 1).unwrap();
        cpu.write_reg(ArmReg::R2, 0x1234).unwrap();
        cpu.write_reg(ArmReg::R3, 0x5678).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x8000).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x11223344).unwrap();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            show_window(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(proc_va)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_SIZE);
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        let result = show_window(&mut ctx).unwrap();
        if action == pocket_kernel::gapi::VK_RETURN {
            assert_eq!(result, DispatchOutcome::JumpTo(proc_va));
            assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_SETFOCUS);
            assert!(ctx.kernel.pending_startup.is_empty());
            ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
            assert_eq!(
                show_window(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(1)
            );
        } else {
            assert_eq!(result, DispatchOutcome::ReturnedR0(1));
            assert_eq!(
                ctx.kernel.pending_startup.front(),
                Some(&(WM_SETFOCUS, 0, 0))
            );
        }
        assert_eq!(ctx.kernel.creation.stage(), CreateStage::Idle);
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x11223344);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 1);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), 0x1234);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), 0x5678);
        assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x8000);
    }
}

pub(super) use pocket_kernel::test_support::fresh_kernel;

pub(super) fn dummy_thunk() -> Thunk {
    Thunk {
        thunk_va: 0x70000000,
        iat_va: 0x20000,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name("test".into()),
        friendly_name: None,
    }
}

fn call_class_info_w(
    cpu: &mut StubCpu,
    kernel: &mut KernelState,
    name_ptr: u32,
    info_ptr: u32,
) -> DispatchOutcome {
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    cpu.write_reg(ArmReg::R1, name_ptr).unwrap();
    cpu.write_reg(ArmReg::R2, info_ptr).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu,
        thunk: &thunk,
        kernel,
    };
    get_class_info_w(&mut ctx).unwrap()
}

#[test]
fn get_class_info_w_rejects_unknown_classes_without_writing() {
    const NAME: u32 = 0x11000;
    const INFO: u32 = 0x12000;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x10000, 0x4000, Prot::READ | Prot::WRITE)
        .unwrap();
    let name: Vec<u8> = "UnknownClass\0"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(NAME, &name).unwrap();
    cpu.write_mem(INFO, &[0xA5; 40]).unwrap();

    assert_eq!(
        call_class_info_w(&mut cpu, &mut kernel, NAME, INFO),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(INFO, 40).unwrap(), vec![0xA5; 40]);
}

#[test]
fn create_window_ex_w_rejects_unknown_class_without_using_another_class_proc() {
    const NAME: u32 = 0x11000;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x10000, 0x4000, Prot::READ | Prot::WRITE)
        .unwrap();
    let name: Vec<u8> = "tooltips_class32\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    cpu.write_mem(NAME, &name).unwrap();
    cpu.write_reg(ArmReg::R1, NAME).unwrap();
    kernel.wnd_proc = 0x1234_5678;
    kernel
        .window_class_procs
        .insert("Internet Explorer_Server".into(), kernel.wnd_proc);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        create_window_ex_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1407)
    );
    assert!(ctx.kernel.window_classes.is_empty());
    assert!(ctx.kernel.window_procs.is_empty());
}

#[test]
fn get_class_info_w_returns_registered_procs_case_insensitively() {
    const NAME: u32 = 0x11000;
    const INFO: u32 = 0x12000;
    const WND_PROC: u32 = 0x1234_5678;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x10000, 0x4000, Prot::READ | Prot::WRITE)
        .unwrap();
    let name: Vec<u8> = "minifc_window\0"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(NAME, &name).unwrap();
    kernel
        .window_class_procs
        .insert("MiniFC_WINDOW".into(), WND_PROC);

    assert_eq!(
        call_class_info_w(&mut cpu, &mut kernel, NAME, INFO),
        DispatchOutcome::ReturnedR0(1)
    );
    let data = cpu.read_mem(INFO, 40).unwrap();
    assert_eq!(u32::from_le_bytes(data[4..8].try_into().unwrap()), WND_PROC);
    assert_eq!(
        u32::from_le_bytes(data[16..20].try_into().unwrap()),
        FAKE_MODULE_HANDLE
    );
    assert_eq!(u32::from_le_bytes(data[36..40].try_into().unwrap()), NAME);
}

#[test]
fn get_class_info_w_recognizes_builtin_controls() {
    const NAME: u32 = 0x11000;
    const INFO: u32 = 0x12000;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x10000, 0x4000, Prot::READ | Prot::WRITE)
        .unwrap();
    let name: Vec<u8> = "BUTTON\0"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(NAME, &name).unwrap();

    assert_eq!(
        call_class_info_w(&mut cpu, &mut kernel, NAME, INFO),
        DispatchOutcome::ReturnedR0(1)
    );
}

#[test]
fn default_close_destroys_window_and_restores_callback_arguments() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let hwnd = 0xdead1000;
    kernel.window_classes.insert(hwnd, "Window".into());
    kernel.window_procs.insert(hwnd, 0x11000);
    kernel.window_threads.insert(hwnd, 0);
    cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    cpu.write_reg(ArmReg::R1, 0x10).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x12340).unwrap();
    let mut c = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for msg in [WM_DESTROY, 0x82] {
        assert_eq!(
            def_window_proc_w(&mut c).unwrap(),
            DispatchOutcome::JumpTo(0x11000)
        );
        assert_eq!(c.cpu.read_reg(ArmReg::R1).unwrap(), msg);
        c.cpu.write_reg(ArmReg::R0, 0).unwrap();
    }
    assert_eq!(
        def_window_proc_w(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(!c.kernel.window_classes.contains_key(&hwnd));
    assert!(!c.kernel.window_threads.contains_key(&hwnd));
    assert_eq!(c.cpu.read_reg(ArmReg::Lr).unwrap(), 0x12340);
}

#[test]
fn worker_window_messages_keep_owner_hwnd_and_wake_the_message_pump() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut worker = GuestThread::new(0x11000, 0, 0x9000, 0x1000, 0x12000, 0, 0xdead7c00, [0; 17]);
    worker.started = true;
    worker.parked_in_pump = true;
    worker.id = 42;
    kernel.threads.push(worker);
    let hwnd = 0xdead1000;
    kernel.window_threads.insert(hwnd, 1);
    kernel.posted_messages.push_back((hwnd, 0x10, 123, 456));
    assert!(worker_is_ready(&kernel, 0, &kernel.threads[0], 0));
    let mut c = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(take_posted_message(&mut c), None); // main cannot steal it
    c.kernel.current_thread = 1;
    c.cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    assert_eq!(
        get_message_w(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(c.cpu.read_u32_le(0x2000).unwrap(), hwnd);
    assert_eq!(c.cpu.read_u32_le(0x2004).unwrap(), 0x10);
    c.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    c.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        get_window_thread_process_id(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(42)
    );
    c.kernel.posted_messages.push_back((hwnd, 0x111, 1, 2));
    assert_eq!(
        message_queue::peek(&mut c, 0x2000, hwnd, 0x111, 0x111, 2).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(c.kernel.posted_messages.len(), 1); // PM_NOREMOVE
    assert_eq!(
        message_queue::peek(&mut c, 0x2000, hwnd, 0x111, 0x111, 3).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(c.kernel.posted_messages.is_empty());
}

#[test]
fn flash_card_search_enumerates_real_mounts_and_validates_output_without_consuming() {
    let dir = tempfile::tempdir().unwrap();
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.vfs.mount_read_only("\\SD Card\\", dir.path());
    kernel.vfs.mount_read_only("\\Storage Card\\", dir.path());
    let mut c = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    c.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        find_first_flash_card(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE)
    );
    assert!(c.kernel.searches.is_empty());
    c.cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    let DispatchOutcome::ReturnedR0(handle) = find_first_flash_card(&mut c).unwrap() else {
        panic!()
    };
    assert_ne!(handle, INVALID_HANDLE_VALUE);
    assert_eq!(c.cpu.read_u32_le(0x2000).unwrap(), 0x110);
    assert_eq!(
        String::from_utf16_lossy(&read_wstr(&mut c, 0x2028, 260).unwrap()),
        "SD Card"
    );
    c.cpu.write_reg(ArmReg::R0, handle).unwrap();
    c.cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
    assert_eq!(
        find_next_file_w(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(18)
    );
    c.cpu.write_reg(ArmReg::R0, handle).unwrap();
    assert_eq!(find_close(&mut c).unwrap(), DispatchOutcome::ReturnedR0(1));
}

#[test]
fn blocked_main_get_message_preserves_call_until_worker_or_message_is_ready() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000100);
    kernel.pending_startup.clear();
    kernel.pending_create = None;
    kernel.posted_messages.clear();
    kernel.synthetic_paint_next_ms = monotonic_ms() + 60_000;
    let mut worker = GuestThread::new(
        0x10200, 0, 0x2000, 0x1000, 0x10300, 0x10400, 0xdead7c00, [0; 17],
    );
    worker.started = true;
    worker.worker_saved = true;
    worker.worker_regs[15] = 0x10200;
    worker.worker_regs[13] = 0x1800;
    worker.sleep_until_ms = monotonic_ms() + 60_000;
    kernel.threads.push(worker);
    for (reg, value) in [
        (ArmReg::R0, 0x2000),
        (ArmReg::R1, 0),
        (ArmReg::R2, 0),
        (ArmReg::R3, 0),
        (ArmReg::Sp, 0x1900),
        (ArmReg::Lr, 0x10500),
    ] {
        cpu.write_reg(reg, value).unwrap();
    }
    cpu.write_mem(0x2000, &[0xa5; 28]).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        get_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x2000);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x10500);
    assert_eq!(ctx.cpu.read_u32_le(0x2000).unwrap(), 0xa5a5a5a5);
    assert_eq!(ctx.kernel.synthetic_message_count, 0);
    // Expiring the worker sleep wakes it without a synthetic paint. The
    // main continuation must retry GetMessage with its original MSG pointer.
    ctx.kernel.threads[0].sleep_until_ms = 0;
    assert_eq!(
        get_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10200)
    );
    assert_eq!(ctx.kernel.current_thread, 1);
    assert_eq!(ctx.kernel.threads[0].saved_regs[0], 0x2000);
    assert_eq!(ctx.kernel.threads[0].saved_regs[15], thunk.thunk_va);
    park_worker(&mut ctx, 0).unwrap();
    ctx.kernel.threads[0].sleep_until_ms = monotonic_ms() + 60_000;
    ctx.kernel
        .posted_messages
        .push_back((FAKE_HWND, WM_QUIT, 0, 0));
    assert_eq!(
        get_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x2004).unwrap(), WM_QUIT);
}

#[test]
fn worker_window_receives_stylus_input_in_its_own_message_pump() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.activate_preserving_focus(FAKE_HWND);
    kernel.window_threads.insert(FAKE_HWND, 1);
    kernel
        .pending_input
        .push_back(InputEvent::PointerDown { x: 42, y: 31 });
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(next_host_input_message(&mut ctx), None);
    ctx.kernel.current_thread = 1;
    for mode in [0u32, 1] {
        ctx.cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
        ctx.cpu.write_mem(0x9000, &mode.to_le_bytes()).unwrap();
        assert_eq!(
            peek_message_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.cpu.read_u32_le(0x2000).unwrap(), FAKE_HWND);
        assert_eq!(ctx.cpu.read_u32_le(0x2004).unwrap(), WM_LBUTTONDOWN);
    }
    assert!(ctx.kernel.pending_input.is_empty());
    assert!(ctx.kernel.posted_messages.is_empty());
}

#[test]
fn ce_copysign_ordinal_returns_both_soft_float_words() {
    let (mut cpu, mut kernel, mut dispatcher) = crate::bluetooth::tests::setup();
    for (args, expected) in [
        ([0, 0x3ff8_0000, 0, 0x8000_0000], 0xbff8_0000),
        ([0, 0, 0, 0x8000_0000], 0x8000_0000),
    ] {
        assert_eq!(
            crate::bluetooth::tests::call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "#1003",
                &args,
            ),
            DispatchOutcome::ReturnedR0R1(0, expected)
        );
    }
}

#[test]
fn blocking_wait_yields_outside_the_gate_when_no_worker_can_run() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000100);
    let handle = 0xdead8080;
    kernel.events.insert(
        handle,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    cpu.write_reg(ArmReg::R0, handle).unwrap();
    cpu.write_reg(ArmReg::R1, u32::MAX).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    assert_eq!(
        ctx.kernel.wait_retry_delay.take(),
        Some(std::time::Duration::from_millis(1))
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), handle);
    ctx.kernel.events.get_mut(&handle).unwrap().signalled = true;
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(ctx.kernel.wait_retry_delay.is_none());
}

#[test]
fn queued_repaints_do_not_starve_mouse_input_in_get_message() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.pending_startup.clear();
    kernel.pending_create = None;
    kernel
        .posted_messages
        .push_back((FAKE_HWND, WM_PAINT, 0, 0));
    kernel
        .pending_input
        .push_back(InputEvent::PointerDown { x: 265, y: 219 });
    kernel
        .pending_input
        .push_back(InputEvent::PointerUp { x: 265, y: 219 });
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for expected in [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_PAINT] {
        ctx.cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
        assert_eq!(
            get_message_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.cpu.read_u32_le(0x2004).unwrap(), expected);
    }
    assert!(ctx.kernel.posted_messages.is_empty());
    // Ordinary posted traffic retains its existing priority.
    ctx.kernel
        .posted_messages
        .push_back((FAKE_HWND, 0x400, 1, 2));
    ctx.kernel
        .pending_input
        .push_back(InputEvent::PointerDown { x: 1, y: 2 });
    ctx.cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    assert_eq!(
        get_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x2004).unwrap(), 0x400);
    assert_eq!(ctx.kernel.pending_input.len(), 1);
}

#[test]
fn classic_worker_moves_input_ahead_of_its_queued_repaint() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.set_classic_windows(true);
    kernel.current_thread = 1;
    kernel.activate_preserving_focus(FAKE_HWND);
    kernel.window_threads.insert(FAKE_HWND, 1);
    kernel
        .posted_messages
        .extend([(FAKE_HWND, 0x400, 0, 0), (FAKE_HWND, WM_PAINT, 0, 0)]);
    kernel
        .pending_input
        .push_back(InputEvent::PointerDown { x: 42, y: 31 });
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for expected in [0x400, WM_LBUTTONDOWN, WM_PAINT] {
        ctx.cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
        assert_eq!(
            get_message_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.cpu.read_u32_le(0x2004).unwrap(), expected);
    }
}

#[test]
fn get_message_sends_double_click_only_to_registered_classes() {
    for class_style in [0, 0x0008] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        kernel.pending_startup.clear();
        kernel.pending_create = None;
        kernel
            .window_classes
            .insert(FAKE_HWND, "ClickTarget".into());
        kernel
            .gdi
            .class_values
            .insert(("clicktarget".into(), -26), class_style);
        let down = InputEvent::PointerDown { x: 17, y: 31 };
        let up = InputEvent::PointerUp { x: 17, y: 31 };
        kernel.pending_input.extend([down, up, down, up]);
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let second_down = if class_style == 0 {
            WM_LBUTTONDOWN
        } else {
            WM_LBUTTONDBLCLK
        };
        for (message, buttons) in [
            (WM_LBUTTONDOWN, MK_LBUTTON),
            (WM_LBUTTONUP, 0),
            (second_down, MK_LBUTTON),
            (WM_LBUTTONUP, 0),
        ] {
            ctx.cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
            assert_eq!(
                get_message_w(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(ctx.cpu.read_u32_le(0x2000).unwrap(), FAKE_HWND);
            assert_eq!(ctx.cpu.read_u32_le(0x2004).unwrap(), message);
            assert_eq!(ctx.cpu.read_u32_le(0x2008).unwrap(), buttons);
            assert_eq!(ctx.cpu.read_u32_le(0x200c).unwrap(), (31 << 16) | 17);
        }
    }
}

#[test]
fn pointer_messages_report_left_button_state_per_event() {
    let x = 17u16;
    let y = 31u16;
    let lparam = ((y as u32) << 16) | x as u32;
    assert_eq!(
        input_to_message(InputEvent::PointerDown { x, y }),
        Some((WM_LBUTTONDOWN, MK_LBUTTON, lparam))
    );
    assert_eq!(
        input_to_message(InputEvent::PointerUp { x, y }),
        Some((WM_LBUTTONUP, 0, lparam))
    );
}

#[test]
fn translate_message_posts_the_character_for_a_letter_key() {
    const MESSAGE: u32 = 0x1100;
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut bytes = Vec::new();
    for value in [FAKE_HWND, 0x0100u32, 0x4Cu32, 1u32] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    cpu.write_mem(MESSAGE, &bytes).unwrap();
    cpu.write_reg(ArmReg::R0, MESSAGE).unwrap();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        thunk: &thunk,
        kernel: &mut kernel,
    };
    assert_eq!(
        translate_message(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        kernel.posted_messages.pop_front(),
        Some((FAKE_HWND, 0x0102, b'l' as u32, 1))
    );
}

fn call_get_current_object(
    cpu: &mut StubCpu,
    kernel: &mut KernelState,
    hdc: u32,
    object_type: u32,
) -> DispatchOutcome {
    cpu.write_reg(ArmReg::R0, hdc).unwrap();
    cpu.write_reg(ArmReg::R1, object_type).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu,
        thunk: &thunk,
        kernel,
    };
    get_current_object(&mut ctx).unwrap()
}

#[test]
fn create_dc_with_null_driver_returns_deletable_screen_dc() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    for register in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3] {
        cpu.write_reg(register, 0).unwrap();
    }
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        thunk: &thunk,
        kernel: &mut kernel,
    };
    assert_eq!(
        create_dc(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(GDI_SCREEN_DC)
    );
    ctx.cpu.write_reg(ArmReg::R0, GDI_SCREEN_DC).unwrap();
    assert_eq!(delete_dc(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
}

#[test]
fn gdi_queries_return_selected_objects_and_text_color() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let hdc = kernel.gdi.create_memory_dc();
    let dc = kernel.gdi.dc_mut(hdc).unwrap();
    dc.selected_pen = 0x1010;
    dc.selected_brush = 0x2020;
    dc.selected_font = 0x3030;
    dc.selected_bitmap = Some(0x4040);
    dc.text_color = 0x0012_3456;

    for (object_type, expected) in [(1, 0x1010), (2, 0x2020), (6, 0x3030), (7, 0x4040)] {
        assert_eq!(
            call_get_current_object(&mut cpu, &mut kernel, hdc, object_type),
            DispatchOutcome::ReturnedR0(expected)
        );
    }

    cpu.write_reg(ArmReg::R0, hdc).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        thunk: &thunk,
        kernel: &mut kernel,
    };
    assert_eq!(
        get_text_color(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x0012_3456)
    );
}

#[test]
fn get_object_w_reports_font_height_and_logfontw_size() {
    const OUT: u32 = 0x1100;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let font = kernel.gdi.create_font(-13);
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, font).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    {
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        assert_eq!(
            get_object_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(92)
        );
    }
    cpu.write_reg(ArmReg::R1, 92).unwrap();
    cpu.write_reg(ArmReg::R2, OUT).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        thunk: &thunk,
        kernel: &mut kernel,
    };
    assert_eq!(
        get_object_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(92)
    );
    let data = ctx.cpu.read_mem(OUT, 92).unwrap();
    assert_eq!(i32::from_le_bytes(data[..4].try_into().unwrap()), -13);
}

#[test]
fn zero_sized_dib_sections_fail_instead_of_inventing_a_display_bitmap() {
    for (width, height, valid) in [(240i32, 0i32, false), (0, 136, false), (2, 2, true)] {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x2000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let mut kernel = fresh_kernel();
        let mut header = [0u8; 40];
        header[0..4].copy_from_slice(&40u32.to_le_bytes());
        header[4..8].copy_from_slice(&width.to_le_bytes());
        header[8..12].copy_from_slice(&height.to_le_bytes());
        header[12..14].copy_from_slice(&1u16.to_le_bytes());
        header[14..16].copy_from_slice(&16u16.to_le_bytes());
        cpu.write_mem(0x1000, &header).unwrap();
        cpu.write_mem(0x1100, &0xfeedfaceu32.to_le_bytes()).unwrap();
        for (reg, value) in [
            (ArmReg::R0, GDI_SCREEN_DC),
            (ArmReg::R1, 0x1000),
            (ArmReg::R2, 0),
            (ArmReg::R3, 0x1100),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        let thunk = dummy_thunk();
        let result = create_dib_section(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        })
        .unwrap();
        if valid {
            let DispatchOutcome::ReturnedR0(bitmap) = result else {
                panic!("DIB result");
            };
            assert_ne!(bitmap, 0);
            let bitmap = kernel.gdi.bitmap(bitmap).unwrap();
            assert_eq!((bitmap.width, bitmap.height), (2, 2));
        } else {
            assert_eq!(result, DispatchOutcome::ReturnedR0(0));
            assert_eq!(cpu.read_mem(0x1100, 4).unwrap(), [0; 4]);
            assert_eq!(kernel.recorded_error(0), Some(ERROR_INVALID_PARAMETER));
        }
    }
}

#[test]
fn dib_scan_bands_only_read_supplied_rows_and_preserve_other_lines() {
    use crate::bluetooth::tests::{call, setup};
    for height in [-3i32, 3] {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let dc = kernel.gdi.create_memory_dc();
        let bitmap = kernel.gdi.create_compatible_bitmap(2, 3);
        kernel.gdi.select_into(dc, bitmap);
        let info = [
            40u32,
            2,
            height as u32,
            0x00100001,
            3,
            0,
            0,
            0,
            0,
            0,
            0xf800,
            0x7e0,
            0x1f,
        ];
        cpu.write_mem(0x1000, &info.map(u32::to_le_bytes).concat())
            .unwrap();
        let bits = 0x4ffc;
        cpu.write_mem(bits, &[1, 2, 3, 4]).unwrap();
        for (start, count, actual) in [
            (0, 0, 0),
            (3, 1, 0),
            (u32::MAX, 1, 0),
            (0, 1, 1),
            (1, 1, 1),
            (2, 2, 1),
        ] {
            kernel.gdi.bitmap_mut(bitmap).unwrap().pixels.fill(0);
            let result = call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "SetDIBitsToDevice",
                &[dc, 0, 0, 2, 3, 0, 0, start, count, bits, 0x1000, 0],
            );
            assert_eq!(result, DispatchOutcome::ReturnedR0(actual));
            let mut expected = [0u8; 12];
            if actual == 1 {
                let row = if height < 0 { start } else { 2 - start } as usize;
                expected[row * 4..row * 4 + 4].copy_from_slice(&[1, 2, 3, 4]);
            }
            assert_eq!(kernel.gdi.bitmap(bitmap).unwrap().pixels, expected);
        }
    }
}

#[test]
fn dib_rectangles_preserve_stride_orientation_and_untouched_pixels() {
    use crate::bluetooth::tests::{call, setup};
    // Even-width top-down RGB565 is packed. Odd widths have row padding.
    for (width, height) in [(4u32, -2i32), (3, -2), (4, 2)] {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let dc = kernel.gdi.create_memory_dc();
        let bitmap = kernel.gdi.create_compatible_bitmap(4, 3);
        kernel.gdi.select_into(dc, bitmap);
        let mut info = [0u8; 52];
        for (off, value) in [
            (0, 40u32),
            (4, width),
            (8, height as u32),
            (12, 0x00100001),
            (16, 3),
            (40, 0xf800),
            (44, 0x07e0),
            (48, 0x001f),
        ] {
            info[off..off + 4].copy_from_slice(&value.to_le_bytes());
        }
        cpu.write_mem(0x1000, &info).unwrap();
        let rows = [[0u16, 0xf800, 0x07e0, 0xdead], [0, 0x001f, 0xffff, 0xbeef]];
        let mut bits = Vec::new();
        for row in if height < 0 { rows } else { [rows[1], rows[0]] } {
            for color in row {
                bits.extend_from_slice(&color.to_le_bytes());
            }
        }
        cpu.write_mem(0x2000, &bits).unwrap();
        for (dx, expected) in [
            (1u32, [0, 0xf800, 0x07e0, 0, 0, 0x001f, 0xffff, 0]),
            (u32::MAX, [0x07e0, 0, 0, 0, 0xffff, 0, 0, 0]),
        ] {
            kernel.gdi.bitmap_mut(bitmap).unwrap().pixels.fill(0);
            let result = call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "StretchDIBits",
                &[dc, dx, 1, 2, 2, 1, 0, 2, 2, 0x2000, 0x1000, 0, 0x00cc0020],
            );
            assert_eq!(result, DispatchOutcome::ReturnedR0(2));
            let bm = kernel.gdi.bitmap(bitmap).unwrap();
            let pixels: Vec<_> = bm
                .pixels
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            assert_eq!(&pixels[..4], &[0; 4]);
            assert_eq!(&pixels[4..], &expected);
            assert!(bm.host_dirty);
        }
    }
}

#[test]
fn blits_preserve_direct_guest_dib_pixels_outside_the_destination() {
    for stretch in [false, true] {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x2000, Prot::READ | Prot::WRITE)
            .unwrap();
        let mut kernel = fresh_kernel();
        let dst = kernel.gdi.create_memory_dc();
        let src = kernel.gdi.create_memory_dc();
        for (dc, bits) in [(dst, 0x1000), (src, 0x2000)] {
            let bitmap =
                pocket_kernel::gdi::Bitmap::new_dib(2, 2, 16, bits, 4, false, Vec::new(), false);
            let bitmap = kernel.gdi.register_dib(bitmap);
            kernel.gdi.select_into(dc, bitmap);
        }
        cpu.write_mem(0x1000, &[0, 0, 0, 0, 0, 0, 0xe0, 0x07])
            .unwrap();
        cpu.write_mem(0x2000, &[0, 0xf8, 0, 0, 0, 0, 0, 0]).unwrap();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        if stretch {
            stretch_blt_inner(&mut ctx, dst, 0, 0, 1, 1, src, 0, 0, 1, 1, 0x00cc0020).unwrap();
        } else {
            bit_blt_inner(&mut ctx, dst, 0, 0, 1, 1, src, 0, 0, 0x00cc0020).unwrap();
        }
        assert_eq!(
            ctx.cpu.read_mem(0x1000, 8).unwrap(),
            [0, 0xf8, 0, 0, 0, 0, 0xe0, 0x07]
        );
    }
}

#[test]
fn text_output_preserves_guest_dib_pixels_and_publishes_glyphs() {
    const TEXT: u32 = 0x1100;
    const BITS: u32 = 0x2000;
    const STACK: u32 = 0x1800;
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x2000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    let width = 16u32;
    let height = 16u32;
    let stride = width * 2;
    let far_pixel = ((height - 1) * stride + (width - 1) * 2) as usize;
    let mut initial = vec![0u8; (stride * height) as usize];
    initial[far_pixel..far_pixel + 2].copy_from_slice(&0x07e0u16.to_le_bytes());
    cpu.write_mem(BITS, &initial).unwrap();
    let text: Vec<u8> = "A\0"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(TEXT, &text).unwrap();

    let bitmap = pocket_kernel::gdi::Bitmap::new_dib(
        width,
        height,
        16,
        BITS,
        stride,
        false,
        Vec::new(),
        false,
    );
    let bitmap_handle = kernel.gdi.register_dib(bitmap);
    let hdc = kernel.gdi.create_memory_dc();
    kernel.gdi.select_into(hdc, bitmap_handle);
    cpu.write_reg(ArmReg::R0, hdc).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    cpu.write_reg(ArmReg::R3, TEXT).unwrap();
    cpu.write_reg(ArmReg::Sp, STACK).unwrap();
    let stack_arg = STACK + cpu.stack_arg_offset();
    cpu.write_mem(stack_arg, &1u32.to_le_bytes()).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        thunk: &thunk,
        kernel: &mut kernel,
    };

    assert_eq!(
        text_out_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    let after = ctx.cpu.read_mem(BITS, stride * height).unwrap();
    assert_eq!(&after[far_pixel..far_pixel + 2], &0x07e0u16.to_le_bytes());
    assert_ne!(&after[..32], &initial[..32]);
}

#[test]
fn rand_matches_microsoft_crt_seeded_reference_values() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (seed, expected) in [
        (1, [41, 18467, 6334, 26500, 19169, 15724, 11478, 29358]),
        (123, [440, 19053, 23075, 13104, 32363, 3265, 30749, 32678]),
        (u32::MAX, [35, 29739, 3374, 11141, 31308, 7870, 5253, 2445]),
    ] {
        ctx.cpu.write_reg(ArmReg::R0, seed).unwrap();
        srand_handler(&mut ctx).unwrap();
        for value in expected {
            assert_eq!(
                rand_handler(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(value)
            );
        }
    }
}

#[test]
fn paired_random_binary_choices_do_not_lock_to_one_direction() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for seed in [0, 1, 5, 123, u32::MAX] {
        ctx.cpu.write_reg(ArmReg::R0, seed).unwrap();
        srand_handler(&mut ctx).unwrap();
        let mut choices = [false; 4];
        for _ in 0..64 {
            let DispatchOutcome::ReturnedR0(axis) = rand_handler(&mut ctx).unwrap() else {
                panic!("rand did not return an integer");
            };
            let DispatchOutcome::ReturnedR0(sign) = rand_handler(&mut ctx).unwrap() else {
                panic!("rand did not return an integer");
            };
            choices[((axis & 1) * 2 + (sign & 1)) as usize] = true;
        }
        assert_eq!(choices, [true; 4], "seed {seed}");
    }
}

#[test]
fn srand_override_is_opt_in_and_repeats_the_normal_generator_sequence() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 123).unwrap();
    srand_handler(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.random_seed, 123);
    ctx.kernel.registry.set_volatile_value(
        r"HKLM\System\PocketHLE\Compatibility",
        "CrtSrandSeed",
        pocket_kernel::registry::RegistryValue::Dword(5),
    );
    for requested in [0, 123, u32::MAX] {
        ctx.cpu.write_reg(ArmReg::R0, requested).unwrap();
        srand_handler(&mut ctx).unwrap();
        assert_eq!(
            rand_handler(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(54)
        );
        assert_eq!(
            rand_handler(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(28693)
        );
    }
}

#[test]
fn spi_identity_writes_unicode_and_rejects_short_or_invalid_outputs() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    kernel.registry.set_volatile_value(
        r"HKLM\System\Platform",
        "OEMInfo",
        pocket_kernel::registry::RegistryValue::Sz("PDA é".into()),
    );
    for (action, text) in [(0x102, "PDA é"), (0x101, "PocketPC")] {
        let expected: Vec<_> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        for (capacity, ptr, result) in [
            ((expected.len() / 2) as u32, 0x1100, 1),
            (1, 0x1100, 0),
            (64, 0, 0),
        ] {
            cpu.write_mem(0x1100, &[0xcc; 64]).unwrap();
            for (reg, value) in [
                (ArmReg::R0, action),
                (ArmReg::R1, capacity),
                (ArmReg::R2, ptr),
                (ArmReg::R3, 0),
            ] {
                cpu.write_reg(reg, value).unwrap();
            }
            let thunk = dummy_thunk();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            };
            assert_eq!(
                system_parameters_info_w(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(result)
            );
            let bytes = ctx.cpu.read_mem(0x1100, expected.len() as u32).unwrap();
            if result == 1 {
                assert_eq!(bytes, expected);
            } else {
                assert!(bytes.iter().all(|b| *b == 0xcc));
            }
        }
    }
}

#[test]
fn fwprintf_formats_wide_arguments_and_reports_stream_errors() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("wide.log");
    std::fs::write(&path, []).unwrap();
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    for (addr, text) in [(0x1100, "%s:%d"), (0x1200, "é")] {
        let bytes: Vec<_> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(addr, &bytes).unwrap();
    }
    let mut kernel = fresh_kernel();
    kernel.vfs.mount(r"\Program Files\Game\", root.path());
    let stream = kernel
        .vfs
        .open(r"\Program Files\Game\wide.log", Access::Write, false)
        .unwrap();
    for (reg, value) in [
        (ArmReg::R0, stream),
        (ArmReg::R1, 0x1100),
        (ArmReg::R2, 0x1200),
        (ArmReg::R3, 42),
    ] {
        cpu.write_reg(reg, value).unwrap();
    }
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        crt_fwprintf(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(4)
    );
    assert_eq!(std::fs::read(&path).unwrap(), "é:42".as_bytes());
    ctx.cpu.write_reg(ArmReg::R0, 0xdeadbeef).unwrap();
    assert_eq!(
        crt_fwprintf(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
}

#[test]
fn crt_fputws_writes_wide_text_to_an_open_vfs_stream() {
    const TEXT: u32 = 0x1100;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("chopper.log");
    std::fs::write(&path, []).unwrap();

    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let wide: Vec<u8> = "Chopper Fight ready\r\n"
        .encode_utf16()
        .chain([0])
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(TEXT, &wide).unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount(r"\Program Files\Game\", root.path());
    let stream = kernel
        .vfs
        .open(r"\Program Files\Game\chopper.log", Access::Write, false)
        .unwrap();
    cpu.write_reg(ArmReg::R0, TEXT).unwrap();
    cpu.write_reg(ArmReg::R1, stream).unwrap();
    let thunk = dummy_thunk();
    let result = {
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        crt_fputws(&mut ctx).unwrap()
    };

    assert_eq!(result, DispatchOutcome::ReturnedR0(0));
    assert_eq!(std::fs::read(&path).unwrap(), b"Chopper Fight ready\r\n");
}

#[test]
fn wtol_parses_numeric_prefixes_before_suffixes() {
    assert_eq!(parse_wtol_prefix("100%"), 100);
    assert_eq!(parse_wtol_prefix("  -12px"), -12);
    assert_eq!(parse_wtol_prefix("not a number"), 0);
}

#[test]
fn wcstod_parses_a_wide_decimal_prefix_and_end_pointer() {
    const STRING: u32 = 0x1400;
    const END_PTR: u32 = 0x1500;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let string: Vec<u8> = "  -1.25e2px\0"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(STRING, &string).unwrap();
    cpu.write_reg(ArmReg::R0, STRING).unwrap();
    cpu.write_reg(ArmReg::R1, END_PTR).unwrap();
    let outcome = {
        let thunk = dummy_thunk();
        wcstod(&mut CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        })
        .unwrap()
    };
    let bits = (-125.0f64).to_bits();
    assert_eq!(
        outcome,
        DispatchOutcome::ReturnedR0R1(bits as u32, (bits >> 32) as u32)
    );
    assert_eq!(
        cpu.read_u32_le(END_PTR).unwrap(),
        STRING + "  -1.25e2".encode_utf16().count() as u32 * 2
    );

    let percentage: Vec<u8> = "100%\0"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(STRING, &percentage).unwrap();
    cpu.write_reg(ArmReg::R0, STRING).unwrap();
    cpu.write_reg(ArmReg::R1, END_PTR).unwrap();
    let outcome = {
        let thunk = dummy_thunk();
        wcstod(&mut CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        })
        .unwrap()
    };
    let bits = 100.0f64.to_bits();
    assert_eq!(
        outcome,
        DispatchOutcome::ReturnedR0R1(bits as u32, (bits >> 32) as u32)
    );
    assert_eq!(cpu.read_u32_le(END_PTR).unwrap(), STRING + 6);
}

#[test]
fn get_class_info_w_only_finds_registered_classes() {
    const CLASS_NAME: u32 = 0x11000;
    const WND_CLASS: u32 = 0x12000;
    const INFO: u32 = 0x13000;
    const WND_PROC: u32 = 0x4100;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x10000, 0x4000, Prot::READ | Prot::WRITE)
        .unwrap();
    let class_name: Vec<u8> = "MiniFC_WINDOW\0"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(CLASS_NAME, &class_name).unwrap();
    let canary = [0xA5; 40];
    cpu.write_mem(INFO, &canary).unwrap();
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    cpu.write_reg(ArmReg::R1, CLASS_NAME).unwrap();
    cpu.write_reg(ArmReg::R2, INFO).unwrap();
    let outcome = {
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        get_class_info_w(&mut ctx).unwrap()
    };
    assert_eq!(outcome, DispatchOutcome::ReturnedR0(0));
    assert_eq!(cpu.read_mem(INFO, 40).unwrap(), canary);

    let mut wnd_class = [0u8; 40];
    wnd_class[4..8].copy_from_slice(&WND_PROC.to_le_bytes());
    wnd_class[36..40].copy_from_slice(&CLASS_NAME.to_le_bytes());
    cpu.write_mem(WND_CLASS, &wnd_class).unwrap();
    cpu.write_reg(ArmReg::R0, WND_CLASS).unwrap();
    let outcome = {
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        register_class_w(&mut ctx).unwrap()
    };
    assert_eq!(outcome, DispatchOutcome::ReturnedR0(1));

    cpu.write_reg(ArmReg::R0, 0).unwrap();
    cpu.write_reg(ArmReg::R1, CLASS_NAME).unwrap();
    cpu.write_reg(ArmReg::R2, INFO).unwrap();
    let outcome = {
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        get_class_info_w(&mut ctx).unwrap()
    };
    assert_eq!(outcome, DispatchOutcome::ReturnedR0(1));
    let info = cpu.read_mem(INFO, 40).unwrap();
    assert_eq!(u32::from_le_bytes(info[4..8].try_into().unwrap()), WND_PROC);
    assert_eq!(
        u32::from_le_bytes(info[16..20].try_into().unwrap()),
        FAKE_MODULE_HANDLE
    );
}

/// Drive the `qsort` state machine to completion with a host-side
/// stand-in for the guest comparator: every `JumpTo` is a request to
/// compare the two `u32`s at R0 / R1, and the answer goes back in R0
/// exactly the way a guest `compar` would leave it.
#[test]
fn qsort_sorts_through_guest_comparator_round_trips() {
    const BASE: u32 = 0x1000;
    const COMPAR: u32 = 0x4000;
    let input: [u32; 8] = [5, 1, 5, 9, 2, 6, 5, 3];

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    for (i, v) in input.iter().enumerate() {
        cpu.write_mem(BASE + (i as u32) * 4, &v.to_le_bytes())
            .unwrap();
    }
    cpu.write_reg(ArmReg::R0, BASE).unwrap();
    cpu.write_reg(ArmReg::R1, input.len() as u32).unwrap();
    cpu.write_reg(ArmReg::R2, 4).unwrap();
    cpu.write_reg(ArmReg::R3, COMPAR).unwrap();
    cpu.write_reg(ArmReg::Lr, 0xDEAD_BEEF).unwrap();

    let t = dummy_thunk();
    let mut comparisons = 0;
    loop {
        let outcome = {
            let mut c = CallCtx {
                cpu: &mut cpu,
                thunk: &t,
                kernel: &mut kernel,
            };
            qsort(&mut c).unwrap()
        };
        match outcome {
            DispatchOutcome::JumpTo(target) => {
                assert_eq!(target, COMPAR);
                comparisons += 1;
                assert!(comparisons < 1000, "state machine is not terminating");
                let a = cpu.read_reg(ArmReg::R0).unwrap();
                let b = cpu.read_reg(ArmReg::R1).unwrap();
                let va = u32::from_le_bytes(cpu.read_mem(a, 4).unwrap().try_into().unwrap());
                let vb = u32::from_le_bytes(cpu.read_mem(b, 4).unwrap().try_into().unwrap());
                let r = match va.cmp(&vb) {
                    std::cmp::Ordering::Less => -1i32,
                    std::cmp::Ordering::Equal => 0,
                    std::cmp::Ordering::Greater => 1,
                };
                cpu.write_reg(ArmReg::R0, r as u32).unwrap();
            }
            DispatchOutcome::ReturnedR0(_) => break,
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    let mut expected = input;
    expected.sort();
    let got: Vec<u32> = (0..input.len() as u32)
        .map(|i| u32::from_le_bytes(cpu.read_mem(BASE + i * 4, 4).unwrap().try_into().unwrap()))
        .collect();
    assert_eq!(got, expected.to_vec());
    // LR has to be restored so the guest resumes at qsort's caller.
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0xDEAD_BEEF);
    // Binary insertion sort: at most ceil(log2(i+1)) comparisons per
    // element, so nowhere near the O(n^2) a linear scan would need.
    assert!(comparisons <= 8 * 3, "too many round-trips: {comparisons}");
    assert!(kernel.qsort_frames.is_empty());
}

/// Zuma's `Board` ctor runs `??_L` over two sub-objects, and each
/// sub-object's ctor runs `??_L` again over its own 200-element
/// array. The iterator state therefore has to nest: the inner run
/// must not be mistaken for "the outer element's ctor returned",
/// which used to corrupt the outer loop and hand the guest a bogus
/// `this`.
#[test]
fn vector_ctor_iterator_nests() {
    const OUTER_BEGIN: u32 = 0x2000;
    const OUTER_STRIDE: u32 = 0x100;
    const INNER_STRIDE: u32 = 8;
    const OUTER_CTOR: u32 = 0x4000;
    const INNER_CTOR: u32 = 0x5000;
    const OUTER_SP: u32 = 0x7800;
    const INNER_SP: u32 = 0x7700;
    const OUTER_LR: u32 = 0xDEAD_BEEF;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x7000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();

    let begin_outer = |cpu: &mut StubCpu| {
        cpu.write_reg(ArmReg::R0, OUTER_BEGIN).unwrap();
        cpu.write_reg(ArmReg::R1, OUTER_STRIDE).unwrap();
        cpu.write_reg(ArmReg::R2, 2).unwrap();
        cpu.write_reg(ArmReg::R3, OUTER_CTOR).unwrap();
        cpu.write_reg(ArmReg::Sp, OUTER_SP).unwrap();
        cpu.write_reg(ArmReg::Lr, OUTER_LR).unwrap();
    };
    begin_outer(&mut cpu);

    let t = dummy_thunk();
    let mut outer_elems: Vec<u32> = Vec::new();
    let mut inner_elems: Vec<u32> = Vec::new();
    // `true` while the inner iterator owns the round-trips.
    let mut in_inner = false;
    let mut steps = 0;
    loop {
        steps += 1;
        assert!(steps < 100, "state machine is not terminating");
        let outcome = {
            let mut c = CallCtx {
                cpu: &mut cpu,
                thunk: &t,
                kernel: &mut kernel,
            };
            vector_ctor_iterator(&mut c).unwrap()
        };
        match outcome {
            DispatchOutcome::JumpTo(OUTER_CTOR) => {
                let elem = cpu.read_reg(ArmReg::R0).unwrap();
                outer_elems.push(elem);
                // The element ctor immediately starts its own
                // nested iteration, one frame deeper on the stack.
                cpu.write_reg(ArmReg::R0, elem + 0x10).unwrap();
                cpu.write_reg(ArmReg::R1, INNER_STRIDE).unwrap();
                cpu.write_reg(ArmReg::R2, 3).unwrap();
                cpu.write_reg(ArmReg::R3, INNER_CTOR).unwrap();
                cpu.write_reg(ArmReg::Sp, INNER_SP).unwrap();
                cpu.write_reg(ArmReg::Lr, 0x4100).unwrap();
                in_inner = true;
            }
            DispatchOutcome::JumpTo(INNER_CTOR) => {
                inner_elems.push(cpu.read_reg(ArmReg::R0).unwrap());
                // Inner element ctor returns: same SP as its call.
                cpu.write_reg(ArmReg::Sp, INNER_SP).unwrap();
            }
            DispatchOutcome::JumpTo(other) => panic!("unexpected target 0x{other:08x}"),
            DispatchOutcome::ReturnedR0(_) if in_inner => {
                // Inner iteration done, so the outer element's ctor
                // now returns to the outer iterator's thunk.
                assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x4100);
                in_inner = false;
                cpu.write_reg(ArmReg::Sp, OUTER_SP).unwrap();
            }
            DispatchOutcome::ReturnedR0(_) => break,
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    assert_eq!(outer_elems, vec![OUTER_BEGIN, OUTER_BEGIN + OUTER_STRIDE]);
    assert_eq!(
        inner_elems,
        vec![
            OUTER_BEGIN + 0x10,
            OUTER_BEGIN + 0x18,
            OUTER_BEGIN + 0x20,
            OUTER_BEGIN + OUTER_STRIDE + 0x10,
            OUTER_BEGIN + OUTER_STRIDE + 0x18,
            OUTER_BEGIN + OUTER_STRIDE + 0x20,
        ]
    );
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), OUTER_LR);
    assert!(kernel.vector_iter_stack.is_empty());
}

#[test]
fn qsort_with_fewer_than_two_elements_is_a_noop() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    cpu.write_reg(ArmReg::R1, 1).unwrap();
    cpu.write_reg(ArmReg::R2, 4).unwrap();
    cpu.write_reg(ArmReg::R3, 0x4000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(qsort(&mut c).unwrap(), DispatchOutcome::ReturnedR0(0));
    assert!(kernel.qsort_frames.is_empty());
}

#[test]
fn narrow_printf_preserves_bytes_and_wide_printf_decodes_ansi_arguments() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    // Literal bytes, string precision, padding and %c must count ANSI bytes.
    cpu.write_mem(0x1000, b"\xe4:%4.2s:%c\0").unwrap();
    cpu.write_mem(0x1800, b"\xe4\xf6x\0").unwrap();
    cpu.write_reg(ArmReg::R0, 0x3000).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
    cpu.write_reg(ArmReg::R2, 0x1800).unwrap();
    cpu.write_reg(ArmReg::R3, 0x80).unwrap();
    assert_eq!(
        sprintf(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(8)
    );
    assert_eq!(cpu.read_mem(0x3000, 9).unwrap(), b"\xe4:  \xe4\xf6:\x80\0");
    // Raw UTF-8-looking byte pairs are also preserved, without transcoding.
    cpu.write_mem(0x1000, b"%s\0").unwrap();
    cpu.write_mem(0x1800, b"\xc3\xa4\x81\0").unwrap();
    sprintf(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert_eq!(cpu.read_mem(0x3000, 4).unwrap(), b"\xc3\xa4\x81\0");
    write_wide_str(&mut cpu, 0x1000, 32, "%hs").unwrap();
    cpu.write_mem(0x1800, b"\xe4\x80\0").unwrap();
    swprintf(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert_eq!(
        cpu.read_mem(0x3000, 6).unwrap(),
        [0xe4, 0, 0xac, 0x20, 0, 0]
    );
}

#[test]
fn crt_large_map_strings_keep_the_xml_tail() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x10000, 0x40000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut xml = vec![b'A'; 100000];
    xml.extend_from_slice(b"</image-data></getmapview>");
    let length = xml.len();
    xml.push(0);
    cpu.write_mem(0x10000, &xml).unwrap();
    let t = dummy_thunk();
    cpu.write_reg(ArmReg::R0, 0x10000).unwrap();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            strlen(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(length as u32)
        );
    }
    cpu.write_reg(ArmReg::R0, 0x30000).unwrap();
    cpu.write_reg(ArmReg::R1, 0x10000).unwrap();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            strcpy(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(0x30000)
        );
    }
    assert_eq!(cpu.read_mem(0x30000, xml.len() as u32).unwrap(), xml);
    cpu.write_reg(ArmReg::R0, 0x30000).unwrap();
    cpu.write_reg(ArmReg::R1, 0x10000).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            vsprintf(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(length as u32)
        );
    }
    assert_eq!(cpu.read_mem(0x30000, xml.len() as u32).unwrap(), xml);
    cpu.write_mem(0x4f000, b"</image-data>\0").unwrap();
    cpu.write_reg(ArmReg::R0, 0x10000).unwrap();
    cpu.write_reg(ArmReg::R1, 0x4f000).unwrap();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            strstr(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(0x10000 + 100000)
        );
    }
}

#[test]
fn strlen_walks_until_null() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(0x1000, b"hello\0").unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = strlen(&mut c).unwrap();
    match r {
        DispatchOutcome::ReturnedR0(v) => assert_eq!(v, 5),
        _ => panic!(),
    }
}

#[test]
fn setjmp_then_longjmp_restores_state() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    c.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    c.cpu.write_reg(ArmReg::R4, 0xCAFE).unwrap();
    c.cpu.write_reg(ArmReg::Sp, 0x1ff0).unwrap();
    c.cpu.write_reg(ArmReg::Lr, 0xBADC0DE).unwrap();
    let _ = setjmp(&mut c).unwrap();
    // Trash registers so we can prove longjmp restores them.
    c.cpu.write_reg(ArmReg::R4, 0).unwrap();
    c.cpu.write_reg(ArmReg::Lr, 0).unwrap();
    c.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    c.cpu.write_reg(ArmReg::R1, 42).unwrap();
    let r = longjmp(&mut c).unwrap();
    match r {
        DispatchOutcome::ReturnedR0(v) => assert_eq!(v, 42),
        _ => panic!(),
    }
    assert_eq!(c.cpu.read_reg(ArmReg::R4).unwrap(), 0xCAFE);
    assert_eq!(c.cpu.read_reg(ArmReg::Lr).unwrap(), 0xBADC0DE);
    assert_eq!(c.cpu.read_reg(ArmReg::Sp).unwrap(), 0x1ff0);
}

#[test]
fn wcsrev_reverses_utf16_units_and_preserves_terminator_and_guard() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let t = dummy_thunk();
    for units in [
        vec![0x41, 0xe9, 0x4e2d],
        vec![0xd83d, 0xde00],
        vec![0x78],
        vec![],
    ] {
        let mut input: Vec<u8> = units.iter().copied().flat_map(u16::to_le_bytes).collect();
        input.extend_from_slice(&[0, 0, 0xa5, 0x5a]);
        cpu.write_mem(0x1001, &input).unwrap();
        cpu.write_reg(ArmReg::R0, 0x1001).unwrap();
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(wcsrev(&mut c).unwrap(), DispatchOutcome::ReturnedR0(0x1001));
        let mut expected: Vec<u8> = units.into_iter().rev().flat_map(u16::to_le_bytes).collect();
        expected.extend_from_slice(&[0, 0, 0xa5, 0x5a]);
        let actual = c.cpu.read_mem(0x1001, expected.len() as u32).unwrap();
        assert_eq!(actual, expected);
    }
}

#[test]
fn wcsrev_empty_at_page_end_null_and_invalid_access() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    for address in [0, 0x1ffe] {
        cpu.write_reg(ArmReg::R0, address).unwrap();
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            wcsrev(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(address)
        );
    }
    cpu.write_mem(0x1ffe, &[0x41, 0]).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1ffe).unwrap();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert!(wcsrev(&mut c).is_err());
    let actual = c.cpu.read_mem(0x1ffe, 2).unwrap();
    assert_eq!(actual, [0x41, 0]);
}

#[test]
fn wcslen_counts_until_null() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let s: Vec<u8> = "hi\0"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &s).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = wcslen(&mut c).unwrap();
    match r {
        DispatchOutcome::ReturnedR0(v) => assert_eq!(v, 2),
        _ => panic!(),
    }
}

#[test]
fn malloc_then_free_round_trips() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let initial_free = kernel.heap.free_bytes();
    cpu.write_reg(ArmReg::R0, 64).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let p = match malloc(&mut c).unwrap() {
        DispatchOutcome::ReturnedR0(p) => p,
        _ => panic!(),
    };
    assert!(p >= 0x5000_0000);
    c.cpu.write_reg(ArmReg::R0, p).unwrap();
    let _ = free(&mut c).unwrap();
    assert_eq!(c.kernel.heap.free_bytes(), initial_free);
}

#[test]
fn stale_c_free_cannot_reclaim_a_reused_cpp_allocation() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut api = |name, arg| {
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            name,
            &[arg],
        )
    };
    let DispatchOutcome::ReturnedR0(pointer) = api("malloc", 512) else {
        panic!("expected allocation");
    };
    assert_ne!(pointer, 0);
    assert_eq!(api("free", pointer), DispatchOutcome::ReturnedR0(0));
    assert_eq!(
        api("??2@YAPAXI@Z", 20),
        DispatchOutcome::ReturnedR0(pointer)
    );
    assert_eq!(api("free", pointer), DispatchOutcome::ReturnedR0(0));
    assert_eq!(api("_msize", pointer), DispatchOutcome::ReturnedR0(20));
    assert_eq!(api("??3@YAXPAX@Z", pointer), DispatchOutcome::ReturnedR0(0));
    assert_eq!(api("malloc", 512), DispatchOutcome::ReturnedR0(pointer));
}

#[test]
fn mfc_new_ordinal_allocates_real_writable_memory_releasable_by_crt() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut k, mut d) = setup();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let before = k.heap.free_bytes();
    for (api, size) in [("ord:315", 32u32), ("??2@YAPAXI@Z", 8192)] {
        let DispatchOutcome::ReturnedR0(p) =
            call(&mut cpu, &mut k, &mut d, "mfcce300.dll", api, &[size])
        else {
            panic!("allocation did not return");
        };
        assert_ne!(p, 0);
        cpu.write_mem(p + size - 1, &[0xa5]).unwrap();
        assert_eq!(cpu.read_mem(p + size - 1, 1).unwrap(), [0xa5]);
        call(&mut cpu, &mut k, &mut d, "mfcce300.dll", "ord:317", &[p]);
        assert_eq!(k.heap.free_bytes(), before);
    }
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "mfcce300.dll",
            "ord:315",
            &[u32::MAX]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(k.heap.free_bytes(), before);
}

#[test]
fn create_file_w_with_no_mount_is_invalid() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x2000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    // Write a wide-string "\X\foo.txt" at 0x1000.
    let s: Vec<u8> = "\\X\\foo.txt\0"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &s).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    cpu.write_reg(ArmReg::R1, 0x8000_0000).unwrap(); // GENERIC_READ
    cpu.write_reg(ArmReg::Sp, 0x2800).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = create_file_w(&mut c).unwrap();
    assert_eq!(r, DispatchOutcome::ReturnedR0(INVALID_HANDLE_VALUE));
}

#[test]
fn create_file_w_with_mount_returns_real_handle() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("hello.txt"), b"hi").unwrap();
    kernel.vfs.mount("\\App\\", dir.path());
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x2000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let s: Vec<u8> = "\\App\\hello.txt\0"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &s).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    cpu.write_reg(ArmReg::R1, 0x8000_0000).unwrap(); // GENERIC_READ
    cpu.write_reg(ArmReg::Sp, 0x2800).unwrap();
    cpu.write_mem(0x2800, &3u32.to_le_bytes()).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = create_file_w(&mut c).unwrap();
    match r {
        DispatchOutcome::ReturnedR0(h) => {
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert!(c.kernel.vfs.is_open(h));
        }
        _ => panic!(),
    }
}

/// CeGCC's `crt3.c` calls `_fcloseall` on its way into `ExitProcess`.
/// It has to flush and drop every open stream and answer with how many
/// it closed.
#[test]
fn fcloseall_closes_every_open_handle() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
    std::fs::write(dir.path().join("b.txt"), b"b").unwrap();
    kernel.vfs.mount("\\App\\", dir.path());
    let a = kernel
        .vfs
        .open("\\App\\a.txt", Access::Read, false)
        .unwrap();
    let b = kernel
        .vfs
        .open("\\App\\b.txt", Access::Read, false)
        .unwrap();
    assert!(kernel.vfs.is_open(a) && kernel.vfs.is_open(b));

    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        crt_fcloseall(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(2)
    );
    assert!(!kernel.vfs.is_open(a));
    assert!(!kernel.vfs.is_open(b));
}

/// `_fpreset` is `void` and has nothing to reset in our FPU model, but
/// it must be *registered*: it is the first call CeGCC startup makes,
/// and an unimplemented stub there warns on every mingw32ce binary.
#[test]
fn fpreset_is_a_no_op_that_returns_cleanly() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(crt_fpreset(&mut c).unwrap(), DispatchOutcome::ReturnedR0(0));
}

#[test]
fn remove_directory_w_deletes_empty_writable_directory() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("scratch")).unwrap();
    kernel.vfs.mount("\\App\\", dir.path());
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let s: Vec<u8> = "\\App\\scratch\0"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &s).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        remove_directory_w(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(!dir.path().join("scratch").exists());
}

#[test]
fn remove_directory_w_null_pointer_fails() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        remove_directory_w(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn unterminated_path_does_not_delete_a_valid_prefix() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("A"), b"keep").unwrap();
    let mut cpu = scanf_cpu();
    cpu.map_region(0x6000, 0x1000, Prot::READ).unwrap();
    cpu.write_mem(0x6ffe, &u16::from(b'A').to_le_bytes())
        .unwrap();
    cpu.write_reg(ArmReg::R0, 0x6ffe).unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount_filesystem(r"\", dir.path());
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        delete_file_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(ERROR_INVALID_PARAMETER)
    );
    assert_eq!(std::fs::read(dir.path().join("A")).unwrap(), b"keep");
}

#[test]
fn file_mutation_handlers_write_through_vfs() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    kernel.vfs.mount("\\Save\\", dir.path());
    cpu.map_region(0x1000, 0x2000, Prot::READ | Prot::WRITE)
        .unwrap();
    let wide = |text: &str| -> Vec<u8> {
        text.encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    };
    cpu.write_mem(0x1000, &wide("\\Save\\old.dat")).unwrap();
    cpu.write_mem(0x1400, &wide("\\Save\\new.dat")).unwrap();
    cpu.write_mem(0x1800, b"data").unwrap();
    cpu.write_mem(0x1c00, &wide("\\Save\\nested")).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1c00).unwrap();
    cpu.write_mem(0x1e00, &wide("\\Save\\nested\\old.dat"))
        .unwrap();
    cpu.write_mem(0x2200, &wide("\\Save\\nested\\new.dat"))
        .unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        create_directory_w(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    let handle = c
        .kernel
        .vfs
        .open("\\Save\\nested\\old.dat", Access::Write, true)
        .unwrap();
    c.cpu.write_reg(ArmReg::R0, handle).unwrap();
    c.cpu.write_reg(ArmReg::R1, 0x1800).unwrap();
    c.cpu.write_reg(ArmReg::R2, 4).unwrap();
    c.cpu.write_reg(ArmReg::R3, 0).unwrap();
    assert_eq!(write_file(&mut c).unwrap(), DispatchOutcome::ReturnedR0(1));
    assert!(c.kernel.vfs.close(handle));
    c.cpu.write_reg(ArmReg::R0, 0x1e00).unwrap();
    c.cpu.write_reg(ArmReg::R1, 0x2200).unwrap();
    assert_eq!(move_file_w(&mut c).unwrap(), DispatchOutcome::ReturnedR0(1));
    c.cpu.write_reg(ArmReg::R0, 0x2200).unwrap();
    assert_eq!(
        delete_file_w(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(!dir.path().join("nested").join("new.dat").exists());
}

#[test]
fn write_file_preserves_image_oom_without_writing() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(9 * 4096, 8).unwrap();
    assert!(kernel.heap.attach_ram(Some(ram)));
    let allocation = kernel.heap.alloc(1).unwrap();
    cpu.map_image_region(
        0x3000,
        4096,
        Prot::READ,
        b"data",
        kernel.heap.image_page_budget(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    kernel.vfs.mount("\\Save\\", dir.path());
    let handle = kernel
        .vfs
        .open("\\Save\\data", Access::Write, true)
        .unwrap();
    cpu.write_reg(ArmReg::R0, handle).unwrap();
    cpu.write_reg(ArmReg::R1, 0x3000).unwrap();
    cpu.write_reg(ArmReg::R2, 4).unwrap();
    cpu.write_reg(ArmReg::R3, 0).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert!(matches!(
        write_file(&mut ctx),
        Err(KernelError::Cpu(pocket_cpu::CpuError::ImageOutOfMemory {
            va: 0x3000
        }))
    ));
    assert_eq!(ctx.kernel.vfs.size(handle), Some(0));
    ctx.kernel.heap.free(allocation);
    assert_eq!(
        write_file(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.kernel.vfs.close(handle));
    assert_eq!(std::fs::read(dir.path().join("data")).unwrap(), b"data");
}

#[test]
fn host_virtual_reservation_commit_query_and_release() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    fn args(ctx: &mut CallCtx<'_>, values: [u32; 4]) {
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
            .into_iter()
            .zip(values)
        {
            ctx.cpu.write_reg(reg, value).unwrap();
        }
    }
    let initial = ctx.kernel.heap.physical_free_bytes();
    args(&mut ctx, [0, 0x20000, 0x2000, 1]);
    let DispatchOutcome::ReturnedR0(base) = virtual_alloc(&mut ctx).unwrap() else {
        panic!("reserve");
    };
    assert_ne!(base, 0);
    assert_eq!(ctx.kernel.heap.physical_free_bytes(), initial);
    assert!(ctx.cpu.check_guest_access(base, 1, Prot::READ).is_err());
    args(&mut ctx, [base, 0x1100, 28, 0]);
    assert_eq!(
        virtual_query(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(28)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x1110).unwrap(), 0x2000);
    args(&mut ctx, [base, 4096, 0x1000, 4]);
    assert_eq!(
        virtual_alloc(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(base)
    );
    assert_eq!(ctx.kernel.heap.physical_free_bytes(), initial - 4096);
    assert!(ctx
        .cpu
        .check_guest_access(base, 4096, Prot::READ | Prot::WRITE)
        .is_ok());
    assert!(ctx
        .cpu
        .check_guest_access(base + 4096, 1, Prot::READ)
        .is_err());
    ctx.cpu.write_mem(base, b"data").unwrap();
    assert_eq!(
        virtual_alloc(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(base)
    );
    assert_eq!(ctx.cpu.read_mem(base, 4).unwrap(), b"data".to_vec());
    args(&mut ctx, [base, 4096, 0x4000, 0]);
    assert_eq!(
        virtual_free(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.cpu.check_guest_access(base, 1, Prot::READ).is_err());
    args(&mut ctx, [base, 4096, 0x1000, 4]);
    virtual_alloc(&mut ctx).unwrap();
    assert_eq!(ctx.cpu.read_mem(base, 4).unwrap(), vec![0; 4]);
    args(&mut ctx, [base, 0, 0x8000, 0]);
    assert_eq!(
        virtual_free(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.kernel.heap.physical_free_bytes(), initial);
    assert!(ctx.cpu.read_mem(base, 1).is_err());
}

#[test]
fn get_store_information_writes_store_size_and_free_size() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        get_store_information(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(0x1000).unwrap(), 64 * 1024 * 1024);
    assert_eq!(cpu.read_u32_le(0x1004).unwrap(), 48 * 1024 * 1024);
}

#[test]
fn get_file_attributes_ex_returns_ce_layout_and_preserves_last_error() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("asset.dat"), b"ten bytes!").unwrap();
    kernel.vfs.mount_read_only("/App/", dir.path());
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let path: Vec<u8> = "/App/asset.dat\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    cpu.write_mem(0x1000, &path).unwrap();
    cpu.write_mem(0x1100, &[0x5a; 40]).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    cpu.write_reg(ArmReg::R2, 0x1100).unwrap();
    kernel.set_last_error(123);
    let t = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        get_file_attributes_ex_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x1100).unwrap(), 0x81);
    assert_eq!(ctx.cpu.read_u32_le(0x111c).unwrap(), 0);
    assert_eq!(ctx.cpu.read_u32_le(0x1120).unwrap(), 10);
    assert_eq!(ctx.cpu.read_mem(0x1124, 4).unwrap(), [0x5a; 4]);
    assert_ne!(ctx.cpu.read_mem(0x1114, 8).unwrap(), [0; 8]);
    assert_eq!(
        ctx.kernel
            .recorded_error(ctx.kernel.current_thread)
            .unwrap(),
        123
    );
    let dispatcher = crate::WinCeDispatcher::new();
    assert!(dispatcher.supports_import("COREDLL.dll", &pocket_pe::ImportBinding::Ordinal(1237)));
    assert!(dispatcher.registered_iter().any(|(dll, name)| dll
        .eq_ignore_ascii_case("coredll.dll")
        && name == "GetFileAttributesExW"));
}

#[test]
fn get_file_attributes_ex_rejects_invalid_queries_without_touching_output() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    kernel.vfs.mount("/App/", dir.path());
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let path: Vec<u8> = "/App/missing.dat\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    cpu.write_mem(0x1000, &path).unwrap();
    let t = dummy_thunk();
    for (path, level, out, error) in [
        (0x1000, 1, 0x1100, 87),
        (0x1000, 0, 0, 87),
        (0x1000, 0, 0x1ff0, 87),
        (0, 0, 0x1100, 87),
        (0x1000, 0, 0x1100, 2),
    ] {
        cpu.write_mem(0x1100, &[0x5a; 36]).unwrap();
        cpu.write_reg(ArmReg::R0, path).unwrap();
        cpu.write_reg(ArmReg::R1, level).unwrap();
        cpu.write_reg(ArmReg::R2, out).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            get_file_attributes_ex_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            ctx.kernel
                .recorded_error(ctx.kernel.current_thread)
                .unwrap(),
            error
        );
        assert_eq!(ctx.cpu.read_mem(0x1100, 36).unwrap(), [0x5a; 36]);
    }
}

#[test]
fn get_file_attributes_w_null_pointer_is_invalid() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = get_file_attributes_w(&mut c).unwrap();
    assert_eq!(r, DispatchOutcome::ReturnedR0(0xFFFF_FFFF));
}

#[test]
fn get_file_attributes_w_unmounted_prefix_is_invalid() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let s: Vec<u8> = "\\Nope\\foo.txt\0"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &s).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = get_file_attributes_w(&mut c).unwrap();
    assert_eq!(r, DispatchOutcome::ReturnedR0(0xFFFF_FFFF));
}

#[test]
fn get_file_attributes_w_returns_normal_for_real_file() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("hello.txt"), b"hi").unwrap();
    kernel.vfs.mount("\\App\\", dir.path());
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let s: Vec<u8> = "\\App\\hello.txt\0"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &s).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = get_file_attributes_w(&mut c).unwrap();
    assert_eq!(r, DispatchOutcome::ReturnedR0(0x0000_0080));
}

#[test]
fn class_background_resolves_every_hbrbackground_form() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let green = kernel.gdi.create_solid_brush(0x0000_8000);
    let t = dummy_thunk();
    let c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };

    // NULL means "the app paints the whole client area".
    assert_eq!(class_background_color(&c, 0), None);
    // A real brush handle keeps its own colour (Solitaire's felt).
    assert_eq!(class_background_color(&c, green), Some(0x0000_8000));
    // COLOR_WINDOW + 1, the documented shorthand.
    assert_eq!(class_background_color(&c, 6), Some(0x00FF_FFFF));
    // The same shorthand with HelloWorld's bit-30 tag.
    assert_eq!(class_background_color(&c, 0x4000_0006), Some(0x00FF_FFFF));
    // A handle we never issued and cannot read as a shorthand.
    assert_eq!(class_background_color(&c, 0x1234_5678), None);
}

#[test]
fn register_class_requests_the_initial_background_erase() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut wnd_class = [0u8; 40];
    wnd_class[4..8].copy_from_slice(&0x20000u32.to_le_bytes());
    wnd_class[28..32].copy_from_slice(&6u32.to_le_bytes());
    wnd_class[36..40].copy_from_slice(&0x1100u32.to_le_bytes());
    cpu.write_mem(
        0x1100,
        &"BackgroundClass\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    cpu.write_mem(0x1000, &wnd_class).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();

    let result = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        register_class_w(&mut c).unwrap()
    };

    assert_eq!(result, DispatchOutcome::ReturnedR0(1));
    assert_eq!(kernel.window_background, Some(0x00FF_FFFF));
    assert!(kernel.window_background_erase_pending);
}

#[test]
fn def_window_proc_erases_background_and_reports_it() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.window_background = Some(0x00FF_FFFF);
    cpu.write_reg(ArmReg::Sp, 0x4000).unwrap();
    // WM_ERASEBKGND must answer "handled" so DefWindowProc's caller
    // doesn't erase a second time.
    cpu.write_reg(ArmReg::R1, WM_ERASEBKGND).unwrap();
    let t = dummy_thunk();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            def_window_proc_w(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
    }
    // White, little-endian RGB565.
    assert_eq!(
        &kernel.framebuffer.resident_cpu().unwrap().pixels[0..2],
        &[0xff, 0xff]
    );

    // A guest holding the GAPI framebuffer owns every pixel, so the
    // erase has to stay out of its way.
    kernel.framebuffer.cpu_mut().unwrap().pixels[0..2].copy_from_slice(&[0x00, 0x00]);
    kernel.fb_mapped = true;
    kernel.window_background_erase_pending = true;
    cpu.write_reg(ArmReg::R1, WM_PAINT).unwrap();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            def_window_proc_w(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
    }
    assert_eq!(
        &kernel.framebuffer.resident_cpu().unwrap().pixels[0..2],
        &[0x00, 0x00]
    );
}

#[test]
fn synthetic_paint_only_erases_when_a_background_erase_is_pending() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.window_background = Some(0x00FF_FFFF);
    kernel.window_background_erase_pending = true;
    cpu.write_reg(ArmReg::Sp, 0x4000).unwrap();
    cpu.write_reg(ArmReg::R0, 0xDEAD_0001).unwrap();
    cpu.write_reg(ArmReg::R1, WM_PAINT).unwrap();
    let t = dummy_thunk();

    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            def_window_proc_w(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
    }
    assert_eq!(
        &kernel.framebuffer.resident_cpu().unwrap().pixels[0..2],
        &[0xff, 0xff]
    );
    assert!(!kernel.window_background_erase_pending);

    kernel.framebuffer.fill(0xf800);
    let rendered_frame = kernel.framebuffer.frame_counter;
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            def_window_proc_w(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
    }
    assert_eq!(
        &kernel.framebuffer.resident_cpu().unwrap().pixels[0..2],
        &[0x00, 0xf8]
    );
    assert_eq!(kernel.framebuffer.frame_counter, rendered_frame);

    cpu.write_reg(ArmReg::R0, 0xDEAD_0001).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    cpu.write_reg(ArmReg::R2, 1).unwrap();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            invalidate_rect(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
    }
    assert!(kernel.window_background_erase_pending);

    cpu.write_reg(ArmReg::R1, WM_PAINT).unwrap();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            def_window_proc_w(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
    }
    assert_eq!(
        &kernel.framebuffer.resident_cpu().unwrap().pixels[0..2],
        &[0xff, 0xff]
    );
    assert!(!kernel.window_background_erase_pending);
}

#[test]
fn begin_paint_reports_and_consumes_only_a_pending_erase() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.window_background = Some(0x00FF_FFFF);
    kernel.framebuffer.fill(0xf800);
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
    let t = dummy_thunk();

    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            begin_paint(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(GDI_SCREEN_DC)
        );
    }
    assert_eq!(
        &kernel.framebuffer.resident_cpu().unwrap().pixels[0..2],
        &[0x00, 0xf8]
    );
    assert_eq!(cpu.read_u32_le(0x1004).unwrap(), 0);

    kernel.window_background_erase_pending = true;
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            begin_paint(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(GDI_SCREEN_DC)
        );
    }
    assert_eq!(
        &kernel.framebuffer.resident_cpu().unwrap().pixels[0..2],
        &[0xff, 0xff]
    );
    assert_eq!(cpu.read_u32_le(0x1004).unwrap(), 1);
    assert!(!kernel.window_background_erase_pending);
}

#[test]
fn get_file_attributes_w_returns_directory_for_real_dir() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sounds")).unwrap();
    kernel.vfs.mount("\\App\\", dir.path());
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let s: Vec<u8> = "\\App\\sounds\0"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &s).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = get_file_attributes_w(&mut c).unwrap();
    assert_eq!(r, DispatchOutcome::ReturnedR0(0x0000_0010));
}

#[test]
fn get_file_attributes_w_missing_file_is_invalid() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let dir = tempfile::tempdir().unwrap();
    kernel.vfs.mount("\\App\\", dir.path());
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let s: Vec<u8> = "\\App\\does-not-exist.txt\0"
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &s).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = get_file_attributes_w(&mut c).unwrap();
    assert_eq!(r, DispatchOutcome::ReturnedR0(0xFFFF_FFFF));
}

#[test]
fn desktop_client_rect_is_available_before_window_creation() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let desktop = match call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "GetDesktopWindow",
        &[],
    ) {
        DispatchOutcome::ReturnedR0(hwnd) => hwnd,
        other => panic!("unexpected {other:?}"),
    };
    assert_ne!(desktop, 0);
    for (width, height) in [(240, 320), (640, 480)] {
        kernel.framebuffer.resize(width, height);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "GetClientRect",
                &[desktop, 0x2100]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        for (index, expected) in [0, 0, width, height].into_iter().enumerate() {
            assert_eq!(
                cpu.read_u32_le(0x2100 + index as u32 * 4).unwrap(),
                expected
            );
        }
    }
}

#[test]
fn pocketpc_version_override_keeps_packed_and_structured_queries_in_sync() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    for (identity, image, (major, minor, build)) in [
        (None, None, (5u32, 2u32, 19208u32)),
        (Some((4, 20, 1081)), None, (4, 20, 1081)),
        (Some((4, 21, 1088)), None, (4, 21, 1088)),
        (Some((4, 20, 1081)), Some((5, 0, 1400)), (5, 0, 1400)),
    ] {
        kernel.ce_version = image;
        kernel.pocketpc_version = identity;
        for size in [0u32, 276] {
            cpu.write_mem(0x2100, &size.to_le_bytes()).unwrap();
            cpu.write_reg(ArmReg::R0, 0x2100).unwrap();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            };
            assert_eq!(
                get_version_ex_w(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(
                get_version(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0((build << 16) | (minor << 8) | major)
            );
            assert_eq!(cpu.read_u32_le(0x2104).unwrap(), major);
            assert_eq!(cpu.read_u32_le(0x2108).unwrap(), minor);
            assert_eq!(cpu.read_u32_le(0x210c).unwrap(), build);
            assert_eq!(kernel.ce_version, image);
        }
    }
}

#[test]
fn get_client_rect_rejects_unknown_handles() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(0x1000, &[0xAA; 16]).unwrap();
    cpu.write_reg(ArmReg::R0, 0xDEAD_BEEF).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
    let t = dummy_thunk();
    let result = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        get_client_rect(&mut c).unwrap()
    };
    assert_eq!(result, DispatchOutcome::ReturnedR0(0));
    assert_eq!(cpu.read_u32_le(0x1000).unwrap(), 0);
    assert_eq!(cpu.read_u32_le(0x1004).unwrap(), 0);
    assert_eq!(cpu.read_u32_le(0x1008).unwrap(), 0);
    assert_eq!(cpu.read_u32_le(0x100C).unwrap(), 0);
}

#[test]
fn get_text_extent_ex_point_w_reports_fixed_font_metrics() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x3000, Prot::READ | Prot::WRITE)
        .unwrap();
    let text: Vec<u8> = "Hello"
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    cpu.write_mem(0x1000, &text).unwrap();
    cpu.write_reg(ArmReg::R0, GDI_SCREEN_DC).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
    cpu.write_reg(ArmReg::R2, 5).unwrap();
    cpu.write_reg(ArmReg::R3, 24).unwrap();
    cpu.write_reg(ArmReg::Sp, 0x2000).unwrap();
    let stack = 0x2000 + cpu.stack_arg_offset();
    cpu.write_mem(stack, &0x1100u32.to_le_bytes()).unwrap();
    cpu.write_mem(stack + 4, &0x1200u32.to_le_bytes()).unwrap();
    cpu.write_mem(stack + 8, &0x1300u32.to_le_bytes()).unwrap();
    let t = dummy_thunk();
    let result = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        get_text_extent_ex_point_w(&mut c).unwrap()
    };
    assert_eq!(result, DispatchOutcome::ReturnedR0(1));
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 4);
    assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 6);
    assert_eq!(cpu.read_u32_le(0x1204).unwrap(), 12);
    assert_eq!(cpu.read_u32_le(0x1208).unwrap(), 18);
    assert_eq!(cpu.read_u32_le(0x120C).unwrap(), 24);
    assert_eq!(cpu.read_u32_le(0x1210).unwrap(), 30);
    assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 30);
    assert_eq!(cpu.read_u32_le(0x1304).unwrap(), 8);
}

// ---- GDI handler tests ----

#[test]
fn fill_rect_paints_into_framebuffer() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    // RECT { 5, 7, 25, 27 }
    let mut rect = Vec::new();
    rect.extend_from_slice(&5i32.to_le_bytes());
    rect.extend_from_slice(&7i32.to_le_bytes());
    rect.extend_from_slice(&25i32.to_le_bytes());
    rect.extend_from_slice(&27i32.to_le_bytes());
    cpu.write_mem(0x1000, &rect).unwrap();

    // Allocate a brush.
    cpu.write_reg(ArmReg::R0, 0x00ff0000).unwrap(); // COLORREF: red
    let t = dummy_thunk();
    let hbr = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        match create_solid_brush(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(h) => h,
            _ => panic!(),
        }
    };
    // FillRect(GDI_SCREEN_DC, 0x1000, hbr).
    cpu.write_reg(ArmReg::R0, GDI_SCREEN_DC).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
    cpu.write_reg(ArmReg::R2, hbr).unwrap();
    let pre = kernel.framebuffer.frame_counter;
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    let r = fill_rect(&mut c).unwrap();
    assert_eq!(r, DispatchOutcome::ReturnedR0(1));
    assert!(kernel.framebuffer.frame_counter > pre);
    // Pixel at (5,7) must now be non-zero (red 0xF800 in RGB565,
    // little-endian on the wire).
    let off = (7 * pocket_kernel::framebuffer::FB_WIDTH as usize + 5) * 2;
    assert_ne!(kernel.framebuffer.resident_cpu().unwrap().pixels[off], 0);
}

#[test]
fn hidden_controls_repaint_preserves_gpu_authority_without_readback() {
    use pocket_kernel::framebuffer::deferred::{CpuPixelSource, MaterializedPixels};
    #[derive(Debug)]
    struct NoReadback;
    impl CpuPixelSource for NoReadback {
        fn logical_size(&self) -> (u32, u32) {
            (240, 320)
        }
        fn native_size(&self) -> (u32, u32) {
            (240, 320)
        }
        fn materialize(&self) -> Result<MaterializedPixels, String> {
            panic!("hidden repaint must not read GPU pixels")
        }
    }
    let mut kernel = fresh_kernel();
    let hwnd = 0xdead1000;
    kernel.window_visibility.insert(hwnd, false);
    kernel
        .controls
        .add_panel(pocket_kernel::controls::DialogPanel {
            hwnd,
            x: 0,
            y: 0,
            w: 40,
            h: 50,
            visible: false,
            border: false,
            caption: None,
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: false,
        });
    assert!(!kernel.controls.is_empty());
    kernel
        .framebuffer
        .publish_gpu(std::sync::Arc::new(NoReadback))
        .unwrap();
    let counter = kernel.framebuffer.frame_counter;
    let epoch = kernel.framebuffer.authority_epoch();
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    repaint_controls(&mut ctx);
    assert!(ctx.kernel.framebuffer.gpu_source().is_some());
    assert!(!ctx.kernel.framebuffer.cpu_resident());
    assert_eq!(ctx.kernel.framebuffer.frame_counter, counter);
    assert_eq!(ctx.kernel.framebuffer.authority_epoch(), epoch);
    // The same control becoming visible must still be considered paintable.
    ctx.kernel.window_visibility.insert(hwnd, true);
    ctx.kernel.controls.panel_mut(hwnd).unwrap().visible = true;
    ctx.kernel.refresh_control_visibility();
    assert!(ctx.kernel.controls.has_visible_content());
}

#[test]
fn modeless_dialog_native_paint_survives_control_composition() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let hwnd = 0xdead1000;
    kernel
        .controls
        .add_panel(pocket_kernel::controls::DialogPanel {
            hwnd,
            x: 10,
            y: 20,
            w: 40,
            h: 50,
            visible: true,
            border: false,
            caption: None,
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: false,
        });
    assert!(!kernel.window_rects.contains_key(&hwnd));
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let dc = window_dc(&mut ctx, hwnd);
    ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        begin_paint(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(dc)
    );
    assert_ne!(dc, GDI_SCREEN_DC);
    surface_for_dc(ctx.kernel, dc)
        .unwrap()
        .fill_rect(0, 0, 40, 50, 0xf800);
    ctx.kernel.composite_controls();
    let at = ((20 * ctx.kernel.framebuffer.width + 10) * 2) as usize;
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[at..at + 2],
        &0xf800u16.to_le_bytes()
    );
}

#[test]
fn create_bitmap_copies_top_down_word_aligned_pixels() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 4096, Prot::READ | Prot::WRITE)
        .unwrap();
    let thunk = dummy_thunk();
    for (w, h, bpp, data, expected) in [
        (
            2,
            2,
            16,
            vec![0x00, 0xf8, 0xe0, 0x07, 0x1f, 0x00, 0xff, 0xff],
            vec![0xf800u16, 0x07e0, 0x001f, 0xffff],
        ),
        // Monochrome rows are WORD aligned, not DWORD aligned or bottom-up.
        (
            3,
            2,
            1,
            vec![0xa0, 0, 0x40, 0],
            vec![0xffff, 0, 0xffff, 0, 0xffff, 0],
        ),
        (
            2,
            2,
            24,
            vec![0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255],
            vec![0xf800, 0x07e0, 0x001f, 0xffff],
        ),
    ] {
        cpu.write_mem(0x1200, &data).unwrap();
        cpu.write_mem(0x1100, &0x1200u32.to_le_bytes()).unwrap();
        for (r, v) in [
            (ArmReg::R0, w),
            (ArmReg::R1, h),
            (ArmReg::R2, 1),
            (ArmReg::R3, bpp),
            (ArmReg::Sp, 0x1100),
        ] {
            cpu.write_reg(r, v).unwrap();
        }
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let DispatchOutcome::ReturnedR0(handle) = create_bitmap(&mut ctx).unwrap() else {
            panic!("bitmap handle");
        };
        assert_ne!(handle, 0);
        ctx.cpu.write_mem(0x1200, &vec![0; data.len()]).unwrap();
        let bitmap = ctx.kernel.gdi.bitmap(handle).unwrap();
        assert_eq!(bitmap.dib_bits_va, None);
        let actual: Vec<u16> = bitmap
            .pixels
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn set_bitmap_bits_copies_guest_rgb565_into_a_ddb() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x30000, Prot::READ | Prot::WRITE)
        .unwrap();
    let bits_va = 0x2000;
    let mut source = vec![0u8; 240 * 320 * 2];
    source[0..2].copy_from_slice(&0xF800u16.to_le_bytes());
    source[2..4].copy_from_slice(&0x07E0u16.to_le_bytes());
    cpu.write_mem(bits_va, &source).unwrap();

    let t = thunk_at(0x7000_0190);
    cpu.write_reg(ArmReg::R0, 240).unwrap();
    cpu.write_reg(ArmReg::R1, 320).unwrap();
    cpu.write_reg(ArmReg::R2, 1).unwrap();
    cpu.write_reg(ArmReg::R3, 16).unwrap();
    cpu.map_region(0x8000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x8800).unwrap();
    cpu.write_mem(0x8800, &bits_va.to_le_bytes()).unwrap();
    let bitmap = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        match create_bitmap(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(handle) => handle,
            other => panic!("CreateBitmap returned {other:?}"),
        }
    };

    cpu.write_reg(ArmReg::R0, bitmap).unwrap();
    cpu.write_reg(ArmReg::R1, source.len() as u32).unwrap();
    cpu.write_reg(ArmReg::R2, bits_va).unwrap();
    let copied = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        match set_bitmap_bits(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(count) => count,
            other => panic!("SetBitmapBits returned {other:?}"),
        }
    };

    assert_eq!(copied, source.len() as u32);
    let bitmap = kernel.gdi.bitmap(bitmap).expect("bitmap must exist");
    assert_eq!(&bitmap.pixels[..4], &source[..4]);
}

#[test]
fn is_window_visible_follows_show_window_for_controls() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();

    // A hidden control reports invisible, and a visible one reports
    // visible — never a blanket "exists means shown".
    let hidden = kernel.controls.create(
        FAKE_MODAL_HWND,
        ControlClass::Static,
        1004,
        String::new(),
        0,
        0,
        0,
        77,
        17,
    );
    let shown = kernel.controls.create(
        FAKE_MODAL_HWND,
        ControlClass::Static,
        1006,
        String::new(),
        WS_VISIBLE,
        0,
        0,
        77,
        17,
    );

    let call = |cpu: &mut StubCpu, kernel: &mut KernelState, hwnd: u32| -> DispatchOutcome {
        cpu.write_reg(ArmReg::R0, hwnd).unwrap();
        is_window_visible(&mut CallCtx {
            cpu,
            thunk: &t,
            kernel,
        })
        .unwrap()
    };
    assert_eq!(
        call(&mut cpu, &mut kernel, hidden),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        call(&mut cpu, &mut kernel, shown),
        DispatchOutcome::ReturnedR0(1)
    );

    // Showing the hidden one flips the answer, as Solitaire's status
    // updater expects.
    cpu.write_reg(ArmReg::R0, hidden).unwrap();
    cpu.write_reg(ArmReg::R1, 5).unwrap(); // SW_SHOW
    show_window(&mut CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    })
    .unwrap();
    assert_eq!(
        call(&mut cpu, &mut kernel, hidden),
        DispatchOutcome::ReturnedR0(1)
    );
}

/// Drive `sscanf` with `input`/`fmt` and up to four out-pointers,
/// all pointing into a scratch page. Returns the raw `int` result.
fn run_scanf(
    cpu: &mut StubCpu,
    kernel: &mut KernelState,
    input: &str,
    fmt: &str,
    outs: &[u32],
) -> i32 {
    const SRC: u32 = 0x1000;
    const FMT: u32 = 0x1400;
    cpu.write_mem(SRC, format!("{input}\0").as_bytes()).unwrap();
    cpu.write_mem(FMT, format!("{fmt}\0").as_bytes()).unwrap();
    cpu.write_reg(ArmReg::R0, SRC).unwrap();
    cpu.write_reg(ArmReg::R1, FMT).unwrap();
    for (i, o) in outs.iter().enumerate() {
        match i {
            0 => cpu.write_reg(ArmReg::R2, *o).unwrap(),
            1 => cpu.write_reg(ArmReg::R3, *o).unwrap(),
            n => {
                // Args 4+ live on the stack at the ABI offset.
                let sp = cpu.read_reg(ArmReg::Sp).unwrap();
                let off = sp + cpu.stack_arg_offset() + (n as u32 - 2) * 4;
                cpu.write_mem(off, &o.to_le_bytes()).unwrap();
            }
        }
    }
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu,
        thunk: &t,
        kernel,
    };
    match sscanf(&mut c).unwrap() {
        DispatchOutcome::ReturnedR0(v) => v as i32,
        other => panic!("unexpected outcome: {other:?}"),
    }
}

#[test]
fn ce_run_app_at_time_replaces_cancels_and_drains_once() {
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("alarm.exe");
    std::fs::write(&executable, b"guest executable placeholder").unwrap();
    let mut kernel = fresh_kernel();
    kernel.launches.enable();
    kernel.vfs.mount_read_only(r"\SD Card\", root.path());
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let mut invoke = |kernel: &mut KernelState, name: &str, time: Option<[u16; 8]>| {
        write_wide_str(&mut cpu, 0x1000, 200, name).unwrap();
        let time_ptr = if let Some(words) = time {
            let bytes: Vec<_> = words.into_iter().flat_map(u16::to_le_bytes).collect();
            cpu.write_mem(0x1800, &bytes).unwrap();
            0x1800
        } else {
            0
        };
        cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
        cpu.write_reg(ArmReg::R1, time_ptr).unwrap();
        ce_run_app_at_time(&mut CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel,
        })
        .unwrap()
    };
    let name = r"\SD Card\alarm.exe";
    let future = [2099, 1, 0, 1, 0, 0, 0, 0];
    let invalid = [2099, 2, 0, 29, 0, 0, 0, 0];
    let past = [2000, 2, 0, 29, 0, 0, 0, 0];
    assert!(matches!(
        invoke(&mut kernel, name, Some(future)),
        DispatchOutcome::ReturnedR0(1)
    ));
    assert!(matches!(
        invoke(&mut kernel, name, Some(invalid)),
        DispatchOutcome::ReturnedR0(0)
    ));
    assert!(kernel
        .take_scheduled_process_launch(std::time::SystemTime::now())
        .is_none());
    assert_eq!(kernel.launches.scheduled().len(), 1);
    assert!(kernel
        .capture_snapshot()
        .err()
        .is_some_and(|error| error.contains("scheduled executable launch")));
    assert!(matches!(
        invoke(&mut kernel, "/SD CARD/ALARM.EXE", None),
        DispatchOutcome::ReturnedR0(1)
    ));
    assert!(kernel.launches.scheduled().is_empty());
    invoke(&mut kernel, name, Some(future));
    invoke(&mut kernel, name, Some(past));
    let now = std::time::SystemTime::now();
    let launch = kernel.take_scheduled_process_launch(now).unwrap();
    assert_eq!(launch.executable, executable);
    assert_eq!(launch.command_line, "AppRunAtTime");
    assert!(launch.concurrent && launch.call_key.is_none());
    assert!(kernel.take_scheduled_process_launch(now).is_none());

    let mut kernel = fresh_kernel();
    let event = kernel.object_handles.reserve().unwrap();
    let object = HandleObject::Event(event);
    kernel.object_handles.bind(event, object);
    kernel.object_handles.name("Ready".into(), object);
    kernel.events.insert(
        event,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: false,
        },
    );
    let name = r"\\.\Notifications\NamedEvents\Ready";
    assert!(matches!(
        invoke(&mut kernel, name, Some(future)),
        DispatchOutcome::ReturnedR0(1)
    ));
    let key = name.to_lowercase();
    let scheduled = kernel.launches.scheduled()[&key].clone();
    let checkpoint = kernel.capture_snapshot().unwrap();
    let mut kernel = fresh_kernel();
    checkpoint.restore(&mut kernel).unwrap();
    assert_eq!(kernel.launches.scheduled().get(&key), Some(&scheduled));
    assert!(kernel.take_scheduled_process_launch(now).is_none());
    assert!(!kernel.events.get(&event).unwrap().signalled);
    assert!(kernel.take_scheduled_process_launch(scheduled.0).is_none());
    assert!(kernel.events.get(&event).unwrap().signalled);
    assert!(kernel.launches.scheduled().is_empty());
    kernel.events.get_mut(&event).unwrap().signalled = false;
    assert!(matches!(
        invoke(&mut kernel, name, Some(past)),
        DispatchOutcome::ReturnedR0(1)
    ));
    assert!(kernel.take_scheduled_process_launch(now).is_none());
    assert!(kernel.events.get(&event).unwrap().signalled);
    assert!(kernel.launches.scheduled().is_empty());
}

#[test]
fn sdlaunch_handoff_validates_executable_and_output_before_queueing() {
    let root = std::env::temp_dir().join(format!("pockethle-sdlaunch-{}", std::process::id()));
    std::fs::create_dir_all(root.join("Agaju")).unwrap();
    let executable = root.join("Agaju/autorun.exe");
    // Minimal ARM PE with one executable section, valid for load_file.
    let mut pe = vec![0u8; 0x400];
    pe[..2].copy_from_slice(b"MZ");
    pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");
    pe[0x84..0x86].copy_from_slice(&0x01c0u16.to_le_bytes());
    pe[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
    pe[0x94..0x96].copy_from_slice(&224u16.to_le_bytes());
    pe[0x96..0x98].copy_from_slice(&0x0102u16.to_le_bytes());
    let optional = &mut pe[0x98..0x178];
    optional[0..2].copy_from_slice(&0x10bu16.to_le_bytes());
    optional[16..20].copy_from_slice(&0x1000u32.to_le_bytes());
    optional[28..32].copy_from_slice(&0x10000u32.to_le_bytes());
    optional[32..36].copy_from_slice(&0x1000u32.to_le_bytes());
    optional[36..40].copy_from_slice(&0x200u32.to_le_bytes());
    optional[56..60].copy_from_slice(&0x2000u32.to_le_bytes());
    optional[60..64].copy_from_slice(&0x200u32.to_le_bytes());
    optional[68..70].copy_from_slice(&9u16.to_le_bytes());
    optional[92..96].copy_from_slice(&16u32.to_le_bytes());
    let section = &mut pe[0x178..0x1a0];
    section[..5].copy_from_slice(b".text");
    section[8..12].copy_from_slice(&4u32.to_le_bytes());
    section[12..16].copy_from_slice(&0x1000u32.to_le_bytes());
    section[16..20].copy_from_slice(&0x200u32.to_le_bytes());
    section[20..24].copy_from_slice(&0x200u32.to_le_bytes());
    section[36..40].copy_from_slice(&0x60000020u32.to_le_bytes());
    pe[0x200..0x204].copy_from_slice(&[0x1e, 0xff, 0x2f, 0xe1]);
    std::fs::write(&executable, pe).unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount_read_only("\\SD Card\\", &root);
    let mut cpu = scanf_cpu();
    write_wide_str(&mut cpu, 0x1000, 200, "\\SD Card\\Agaju\\autorun.exe").unwrap();
    write_wide_str(&mut cpu, 0x1800, 20, "resume menu").unwrap();
    let thunk = dummy_thunk();
    let mut invoke = |kernel: &mut KernelState, flags: u32, output: u32| {
        cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
        cpu.write_reg(ArmReg::R1, 0x1800).unwrap();
        cpu.write_reg(ArmReg::R2, flags).unwrap();
        cpu.write_reg(ArmReg::R3, output).unwrap();
        sd_create_process(&mut CallCtx {
            cpu: &mut cpu,
            kernel,
            thunk: &thunk,
        })
    };
    assert_eq!(
        invoke(&mut kernel, 0, 0x2000).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    kernel.launches.enable();
    assert_eq!(
        invoke(&mut kernel, 4, 0x2000).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(kernel.launches.pending().is_none());
    assert!(invoke(&mut kernel, 0, 0xdead0000).is_err());
    assert!(kernel.launches.pending().is_none());
    assert_eq!(
        invoke(&mut kernel, 0, 0x2000).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    // A second launch cannot overwrite a pending request or allocate handles.
    let first = kernel.launches.pending().unwrap().process_handle;
    let handles = kernel.child_processes.len();
    assert_eq!(
        invoke(&mut kernel, 0, 0x2100).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(kernel.launches.pending().unwrap().process_handle, first);
    assert_eq!(kernel.child_processes.len(), handles);
    // Compare the actual file, not the string representation of its path:
    // Windows treats Agaju and agaju (and / vs. \) as the same directory.
    let queued = kernel.launches.take_pending().unwrap();
    assert_eq!(queued.command_line, "resume menu");
    let queued_executable = queued.executable;
    assert_eq!(
        std::fs::canonicalize(&queued_executable).unwrap(),
        std::fs::canonicalize(&executable).unwrap()
    );
    std::fs::remove_file(executable).unwrap();
    assert_eq!(
        invoke(&mut kernel, 0, 0x2000).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(kernel.launches.pending().is_none());
    drop(invoke);
    let handle = *kernel.child_processes.keys().next().unwrap();
    let thread_handle = kernel.child_processes[&handle].thread_handle;
    assert!(!kernel.events.get(&handle).unwrap().signalled);
    cpu.write_reg(ArmReg::R0, handle).unwrap();
    cpu.write_reg(ArmReg::R1, 0x2100).unwrap();
    assert_eq!(
        get_exit_code_process(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(0x2100).unwrap(), 259);
    kernel.child_processes.get_mut(&handle).unwrap().exit_code = Some(7);
    get_exit_code_process(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert_eq!(cpu.read_u32_le(0x2100).unwrap(), 7);
    close_handle(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert!(kernel.child_processes[&handle].process_handle_closed);
    assert!(!kernel.events.contains_key(&handle));
    assert!(kernel.events.contains_key(&thread_handle));
    cpu.write_reg(ArmReg::R0, thread_handle).unwrap();
    assert_eq!(
        get_exit_code_thread(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(0x2100).unwrap(), 7);
    close_handle(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert!(!kernel.events.contains_key(&thread_handle));
    assert_eq!(
        get_exit_code_thread(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    std::fs::remove_dir_all(root).unwrap();
}

fn cross_duplicate_test_handle(
    cpu: &mut StubCpu,
    kernel: &mut KernelState,
    source_process: u32,
    source: u32,
    target_process: u32,
    flags: u32,
) -> u32 {
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, source_process).unwrap();
    cpu.write_reg(ArmReg::R1, source).unwrap();
    cpu.write_reg(ArmReg::R2, target_process).unwrap();
    cpu.write_reg(ArmReg::R3, 0x1100).unwrap();
    let sp = cpu.read_reg(ArmReg::Sp).unwrap();
    cpu.write_mem(
        sp,
        &[0u32.to_le_bytes(), 0u32.to_le_bytes(), flags.to_le_bytes()].concat(),
    )
    .unwrap();
    assert_eq!(
        duplicate_handle(&mut CallCtx {
            cpu,
            kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    cpu.read_u32_le(0x1100).unwrap()
}
#[test]
fn shared_handles_mutex_recursion_ownership_timeout_and_abandonment() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R1, 1).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    let DispatchOutcome::ReturnedR0(handle) = create_mutex_w(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap() else {
        panic!()
    };
    let alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut kernel,
        FAKE_CURRENT_PROCESS_HANDLE,
        handle,
        FAKE_CURRENT_PROCESS_HANDLE,
        2,
    );
    kernel.threads.push(GuestThread::new(
        0x10300, 0, 0x9000, 0x1000, 0x10600, 0, 0xdead7c00, [0; 17],
    ));
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, alias).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.mutexes.get(&handle).unwrap().depth, 2);
    ctx.kernel.current_thread = 1;
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0)
    );
    assert_eq!(ctx.kernel.threads[0].worker_regs[0], 258);
    ctx.kernel.current_thread = 1;
    ctx.cpu.write_reg(ArmReg::R0, alias).unwrap();
    assert_eq!(
        release_mutex(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(288)
    );
    ctx.kernel.current_thread = 0;
    assert_eq!(
        release_mutex(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(!mutex_ready(ctx.kernel, handle, 1));
    assert_eq!(
        release_mutex(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    ctx.kernel.current_thread = 1;
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0)
    );
    assert_eq!(ctx.kernel.threads[0].worker_regs[0], 0);
    ctx.kernel.threads[0].finished = true;
    ctx.kernel.threads[0].exit_code = Some(9);
    ctx.kernel.current_thread = 0;
    ctx.cpu.write_reg(ArmReg::R0, alias).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x80)
    );
    assert_eq!(ctx.kernel.mutexes.get(&handle).unwrap().depth, 1);
    assert_eq!(
        release_mutex(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.kernel.mutexes.contains_key(&handle));
    ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
    close_handle(&mut ctx).unwrap();
    assert!(!ctx.kernel.mutexes.contains_key(&handle));
}
#[test]
fn shared_event_survives_two_process_closures_until_last_remote_alias() {
    let mut cpu = scanf_cpu();
    let mut parent = fresh_kernel();
    let (process, _) = parent.object_handles.new_child().unwrap();
    parent
        .object_handles
        .bind(process, HandleObject::ChildProcess(process));
    let event = parent.object_handles.reserve().unwrap();
    parent
        .object_handles
        .bind(event, HandleObject::Event(event));
    parent.events.insert(
        event,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: true,
        },
    );
    let alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        event,
        process,
        2,
    );
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(process).unwrap())
        .unwrap();
    let second = cross_duplicate_test_handle(
        &mut cpu,
        &mut child,
        FAKE_CURRENT_PROCESS_HANDLE,
        alias,
        FAKE_CURRENT_PROCESS_HANDLE,
        2,
    );
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, event).unwrap();
    assert_eq!(
        close_handle(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut parent,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    drop(parent);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut child,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, alias).unwrap();
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.kernel.events.contains_key(&event));
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(ERROR_INVALID_HANDLE)
    );
    ctx.cpu.write_reg(ArmReg::R0, second).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(!ctx.kernel.events.contains_key(&event));
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
}

#[test]
fn shared_file_import_and_remote_close_survive_unchanged_reconciliation_polls() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), b"abcdef").unwrap();
    let mut cpu = scanf_cpu();
    let mut parent = fresh_kernel();
    let (process, _) = parent.object_handles.new_child().unwrap();
    parent
        .object_handles
        .bind(process, HandleObject::ChildProcess(process));
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(process).unwrap())
        .unwrap();
    // The receiver has already observed an unchanged namespace before a
    // new source handle or import exists.
    child.sync_transferred_handles();
    child.sync_transferred_handles();
    parent.vfs.mount("\\Data\\", dir.path());
    let file = parent
        .vfs
        .open("\\Data\\data", Access::Read, false)
        .unwrap();
    let mut bytes = [0; 2];
    assert_eq!(parent.vfs.read(file, &mut bytes), Some(2));
    assert_eq!(&bytes, b"ab");
    let alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        file,
        process,
        2,
    );
    child.sync_transferred_handles();
    assert_eq!(child.vfs.read(alias, &mut bytes), Some(2));
    assert_eq!(&bytes, b"cd");
    child.sync_transferred_handles();
    // Remote closure must wake the same reconciliation path immediately,
    // retaining the independently owned source and shared cursor.
    assert!(parent
        .object_handles
        .close_in(child.object_handles.process_id(), alias)
        .is_some());
    child.sync_transferred_handles();
    assert!(!child.vfs.is_open(alias));
    assert_eq!(parent.vfs.read(file, &mut bytes), Some(2));
    assert_eq!(&bytes, b"ef");
    let next = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        file,
        process,
        2,
    );
    child.sync_transferred_handles();
    assert!(child.vfs.is_open(next));
    assert_eq!(child.vfs.read(next, &mut bytes), Some(0));
}
#[test]
fn shared_handles_cross_process_event_and_file_keep_state_after_parent_drop() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), b"abcdef").unwrap();
    let mut cpu = scanf_cpu();
    let mut parent = fresh_kernel();
    let (process, _) = parent.object_handles.new_child().unwrap();
    parent
        .object_handles
        .bind(process, HandleObject::ChildProcess(process));
    let event = parent.object_handles.reserve().unwrap();
    parent
        .object_handles
        .bind(event, HandleObject::Event(event));
    parent.events.insert(
        event,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: true,
        },
    );
    parent.vfs.mount("\\Data\\", dir.path());
    let file = parent
        .vfs
        .open("\\Data\\data", Access::Read, false)
        .unwrap();
    let mut prefix = [0; 2];
    parent.vfs.read(file, &mut prefix).unwrap();
    let event_alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        event,
        process,
        2,
    );
    let file_alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        file,
        process,
        3,
    );
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(process).unwrap())
        .unwrap();
    child.vfs.mount("\\Data\\", dir.path());
    let local_file = child.vfs.open("\\Data\\data", Access::Read, false).unwrap();
    assert_eq!(local_file, file); // Equal integers in different namespaces.
    assert_eq!(
        handle_object(&child, local_file),
        Some(HandleObject::File(local_file))
    );
    assert_eq!(handle_object(&parent, event_alias), None);
    assert_eq!(handle_object(&child, event), None);
    assert!(parent.object_handles.is_closed(file));
    drop(parent);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut child,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, event_alias).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(258)
    );
    let mut suffix = [0; 2];
    assert_eq!(ctx.kernel.vfs.read(file_alias, &mut suffix), Some(2));
    assert_eq!(&suffix, b"cd");
    close_handle(&mut ctx).unwrap();
    assert!(!ctx.kernel.events.contains_key(&event));
}
#[test]
fn shared_handles_named_mutex_spans_processes_and_releases_on_exit() {
    let mut cpu = scanf_cpu();
    let mut parent = fresh_kernel();
    let thunk = dummy_thunk();
    write_wide_str(&mut cpu, 0x1200, 40, "shared-mutex").unwrap();
    cpu.write_reg(ArmReg::R1, 1).unwrap();
    cpu.write_reg(ArmReg::R2, 0x1200).unwrap();
    let DispatchOutcome::ReturnedR0(original) = create_mutex_w(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut parent,
        thunk: &thunk,
    })
    .unwrap() else {
        panic!()
    };
    let (process, _) = parent.object_handles.new_child().unwrap();
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(process).unwrap())
        .unwrap();
    let DispatchOutcome::ReturnedR0(alias) = create_mutex_w(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut child,
        thunk: &thunk,
    })
    .unwrap() else {
        panic!()
    };
    assert_ne!(original, alias);
    assert_eq!(child.recorded_error(0), Some(183));
    assert!(!mutex_ready(&child, original, 0));
    parent.record_process_exit(7);
    drop(parent);
    cpu.write_reg(ArmReg::R0, alias).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut child,
        thunk: &thunk,
    };
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x80)
    );
    assert_eq!(
        release_mutex(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    close_handle(&mut ctx).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0x1200).unwrap();
    assert_eq!(
        open_mutex_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}
#[test]
fn shared_handles_remote_source_duplicates_back_and_signals_thread_exit() {
    let mut cpu = scanf_cpu();
    let mut parent = fresh_kernel();
    let (process, _) = parent.object_handles.new_child().unwrap();
    parent
        .object_handles
        .bind(process, HandleObject::ChildProcess(process));
    let main_alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        FAKE_CURRENT_THREAD_HANDLE,
        process,
        2,
    );
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(process).unwrap())
        .unwrap();
    let parent_pid = parent.object_handles.process_id();
    let parent_process_handle = child
        .object_handles
        .duplicate(HandleObject::RemoteProcess(parent_pid))
        .unwrap();
    let child_event = child.object_handles.reserve().unwrap();
    child
        .object_handles
        .bind(child_event, HandleObject::Event(child_event));
    child.events.insert(
        child_event,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: true,
        },
    );
    let remote_alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut child,
        FAKE_CURRENT_PROCESS_HANDLE,
        child_event,
        parent_process_handle,
        2,
    );
    let local_alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        process,
        child_event,
        FAKE_CURRENT_PROCESS_HANDLE,
        3,
    );
    assert_eq!(
        handle_object(&parent, local_alias),
        Some(HandleObject::Event(child_event))
    );
    assert_eq!(
        handle_object(&parent, remote_alias),
        Some(HandleObject::Event(child_event))
    );
    assert!(child.object_handles.is_closed(child_event));
    parent.main_thread.exit_code = Some(17);
    parent.sync_transferred_handles();
    assert!(waitable_is_signalled(&child, main_alias));
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, main_alias).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1200).unwrap();
    assert_eq!(
        get_exit_code_thread(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut child,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 17);
}
#[test]
fn shared_handles_mas_alias_uses_original_stream_and_independent_close() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let original = kernel.vfs.open("MAS1:", Access::ReadWrite, false).unwrap();
    let alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut kernel,
        FAKE_CURRENT_PROCESS_HANDLE,
        original,
        FAKE_CURRENT_PROCESS_HANDLE,
        2,
    );
    kernel.vfs.set_mp3_decoder_volume(alias, 123);
    assert_eq!(
        kernel.vfs.mp3_decoder_reply(original, 0x001d1020, 4),
        123u32.to_le_bytes()
    );
    assert_eq!(
        kernel.vfs.mp3_stream_key(alias),
        kernel.vfs.mp3_stream_key(original)
    );
    let stream = kernel.vfs.mp3_stream_key(alias);
    assert_eq!(kernel.vfs.mp3_decoder_handles().len(), 1);
    let format = pocket_kernel::audio::GuestFormat {
        sample_rate: 8000,
        channels: 1,
        bits_per_sample: 16,
    };
    kernel.audio.queue_mas_samples(stream, format, &[1, 2, 3]);
    assert!(close_owned_handle(&mut kernel, original));
    assert_eq!(kernel.audio.mas_written_samples(stream), 3);
    assert!(kernel.vfs.is_mp3_decoder(alias));
    assert!(close_owned_handle(&mut kernel, alias));
    assert_eq!(kernel.audio.mas_written_samples(stream), 0);
}

#[test]
fn shared_handles_cross_process_mas_shares_pcm_pause_and_notification() {
    let mut cpu = scanf_cpu();
    let mut parent = fresh_kernel();
    let (process, _) = parent.object_handles.new_child().unwrap();
    parent
        .object_handles
        .bind(process, HandleObject::ChildProcess(process));
    let device = parent.vfs.open("MAS1:", Access::ReadWrite, false).unwrap();
    let stream = parent.vfs.mp3_stream_key(device);
    let event = parent.object_handles.reserve().unwrap();
    parent
        .object_handles
        .bind(event, HandleObject::Event(event));
    parent.events.insert(
        event,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    parent.vfs.start_mp3_decoder(device, event);
    let format = pocket_kernel::audio::GuestFormat {
        sample_rate: 8000,
        channels: 1,
        bits_per_sample: 16,
    };
    parent.audio.queue_mas_samples(stream, format, &[100; 8]);
    parent.audio.pause_mas_stream(stream, true);
    let alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        device,
        process,
        2,
    );
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(process).unwrap())
        .unwrap();
    assert_eq!(child.vfs.mp3_stream_key(alias), stream);
    assert_eq!(child.audio.mas_written_samples(stream), 8);
    child.audio.queue_mas_samples(stream, format, &[200; 2]);
    assert_eq!(parent.audio.mas_written_samples(stream), 10);
    child.vfs.set_mp3_decoder_volume(alias, 456);
    assert_eq!(
        parent.vfs.mp3_decoder_reply(device, 0x001d1020, 4),
        456u32.to_le_bytes()
    );
    child.vfs.queue_mp3_buffer(alias, 10);
    assert_eq!(child.vfs.service_mp3_decoder(alias, 10), Some((event, 1)));
    child.events.get_mut(&event).unwrap().signalled = true;
    assert!(parent.events.get(&event).unwrap().signalled);
    assert!(close_owned_handle(&mut parent, device));
    drop(parent);
    assert_eq!(child.audio.mas_written_samples(stream), 10);
    assert!(close_owned_handle(&mut child, alias));
    assert_eq!(child.audio.mas_written_samples(stream), 0);
}
#[test]
fn shared_handles_cross_process_semaphore_and_volume_use_same_objects() {
    let dir = tempfile::tempdir().unwrap();
    let mut cpu = scanf_cpu();
    let mut parent = fresh_kernel();
    let (process, _) = parent.object_handles.new_child().unwrap();
    parent
        .object_handles
        .bind(process, HandleObject::ChildProcess(process));
    let semaphore = parent.object_handles.reserve().unwrap();
    parent
        .object_handles
        .bind(semaphore, HandleObject::Semaphore(semaphore));
    parent.semaphores.insert(
        semaphore,
        pocket_kernel::SemaphoreObject {
            count: 0,
            max_count: 2,
        },
    );
    parent.vfs.mount("\\SD Card\\", dir.path());
    let volume = parent
        .vfs
        .open("\\SD Card\\Vol:", Access::Read, false)
        .unwrap();
    let sem_alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        semaphore,
        process,
        2,
    );
    let vol_alias = cross_duplicate_test_handle(
        &mut cpu,
        &mut parent,
        FAKE_CURRENT_PROCESS_HANDLE,
        volume,
        process,
        3,
    );
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(process).unwrap())
        .unwrap();
    assert_eq!(child.vfs.volume(vol_alias).unwrap().prefix, "/sd card/");
    assert!(parent.object_handles.is_closed(volume));
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, sem_alias).unwrap();
    cpu.write_reg(ArmReg::R1, 1).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    assert_eq!(
        release_semaphore(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut child,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(waitable_is_signalled(&parent, semaphore));
    acquire_wait_signal(&mut parent, semaphore);
    assert!(!waitable_is_signalled(&child, sem_alias));
    assert!(close_owned_handle(&mut child, vol_alias));
    assert!(child.vfs.volume(vol_alias).is_none());
}

fn duplicate_test_handle(ctx: &mut CallCtx<'_>, source: u32) -> u32 {
    ctx.cpu
        .write_reg(ArmReg::R0, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R1, source).unwrap();
    ctx.cpu
        .write_reg(ArmReg::R2, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0x1100).unwrap();
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
    ctx.cpu
        .write_mem(sp, &[0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0])
        .unwrap();
    assert_eq!(
        duplicate_handle(ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    u32::from_le_bytes(ctx.cpu.read_mem(0x1100, 4).unwrap().try_into().unwrap())
}

#[test]
fn shared_handles_event_alias_consumes_one_auto_reset_signal() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let original = 0xdeade001;
    kernel.events.insert(
        original,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: true,
        },
    );
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let alias = duplicate_test_handle(&mut ctx, original);
    assert_ne!(alias, original);
    ctx.cpu.write_reg(ArmReg::R0, original).unwrap();
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.kernel.events.contains_key(&original));
    assert_eq!(set_event(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
    ctx.cpu.write_reg(ArmReg::R0, alias).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(258)
    );
    assert_eq!(set_event(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
    assert!(waitable_is_signalled(ctx.kernel, alias));
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(!ctx.kernel.events.contains_key(&original));
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
}

#[test]
fn shared_handles_wait_all_and_semaphore_release_share_state() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.events.insert(
        0xdeade001,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: true,
        },
    );
    kernel.semaphores.insert(
        0xdeade301,
        pocket_kernel::SemaphoreObject {
            count: 0,
            max_count: 2,
        },
    );
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let event = duplicate_test_handle(&mut ctx, 0xdeade001);
    let semaphore = duplicate_test_handle(&mut ctx, 0xdeade301);
    ctx.cpu.write_reg(ArmReg::R0, semaphore).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0x1200).unwrap();
    assert_eq!(
        release_semaphore(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_mem(0x1200, 4).unwrap(), 0u32.to_le_bytes());
    ctx.cpu
        .write_mem(
            0x1200,
            &[event.to_le_bytes(), semaphore.to_le_bytes()].concat(),
        )
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R0, 2).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1200).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0).unwrap();
    assert_eq!(
        wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(!ctx.kernel.events.get(&0xdeade001).unwrap().signalled);
    assert_eq!(ctx.kernel.semaphores.get(&0xdeade301).unwrap().count, 0);
    ctx.cpu.write_reg(ArmReg::R0, semaphore).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 3).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0).unwrap();
    assert_eq!(
        release_semaphore(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.semaphores.get(&0xdeade301).unwrap().count, 0);
}

#[test]
fn shared_handles_process_aliases_survive_original_closure() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let process = 0xd1000002;
    let thread = process + 1;
    kernel.child_processes.insert(
        process,
        pocket_kernel::ChildProcess {
            thread_handle: thread,
            process_handle_closed: false,
            thread_handle_closed: false,
            exit_code: None,
        },
    );
    for handle in [process, thread] {
        kernel.events.insert(
            handle,
            pocket_kernel::EventObject {
                manual_reset: true,
                signalled: false,
            },
        );
    }
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let process_alias = duplicate_test_handle(&mut ctx, process);
    let thread_alias = duplicate_test_handle(&mut ctx, thread);
    assert!(!(0xd1000000..0xd2000000).contains(&process_alias));
    for handle in [process, thread] {
        ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
        assert_eq!(
            close_handle(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
    }
    ctx.kernel
        .child_processes
        .get_mut(&process)
        .unwrap()
        .exit_code = Some(17);
    ctx.cpu.write_reg(ArmReg::R0, process_alias).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1100).unwrap();
    assert_eq!(
        get_exit_code_process(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_mem(0x1100, 4).unwrap(), 17u32.to_le_bytes());
    ctx.cpu.write_reg(ArmReg::R0, thread_alias).unwrap();
    assert_eq!(
        get_exit_code_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(waitable_is_signalled(ctx.kernel, process_alias));
    assert!(waitable_is_signalled(ctx.kernel, thread_alias));
}

#[test]
fn shared_handles_file_duplicate_works_after_crt_closes_original() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("stream.bin"), b"abcdef").unwrap();
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.vfs.mount("\\Data\\", dir.path());
    let original = kernel
        .vfs
        .open("\\Data\\stream.bin", Access::Read, false)
        .unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let alias = duplicate_test_handle(&mut ctx, original);
    let mut prefix = [0; 2];
    assert_eq!(ctx.kernel.vfs.read(original, &mut prefix), Some(2));
    ctx.cpu.write_reg(ArmReg::R0, original).unwrap();
    assert_eq!(
        crt_fclose(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.cpu.write_reg(ArmReg::R0, alias).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1200).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 2).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0x1300).unwrap();
    assert_eq!(read_file(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
    assert_eq!(ctx.cpu.read_mem(0x1200, 2).unwrap(), b"cd");
    assert_eq!(ctx.cpu.read_mem(0x1300, 4).unwrap(), 2u32.to_le_bytes());
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        get_file_size(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
}

#[test]
fn shared_handles_close_source_applies_even_when_output_is_invalid() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let original = 0xdeade001;
    kernel.events.insert(
        original,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: false,
        },
    );
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let alias = duplicate_test_handle(&mut ctx, original);
    ctx.cpu
        .write_reg(ArmReg::R0, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R1, original).unwrap();
    ctx.cpu
        .write_reg(ArmReg::R2, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0xffff0000).unwrap();
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
    ctx.cpu.write_mem(sp + 8, &3u32.to_le_bytes()).unwrap();
    assert_eq!(
        duplicate_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(handle_object(ctx.kernel, original), None);
    assert!(handle_object(ctx.kernel, alias).is_some());
    assert!(ctx.kernel.events.contains_key(&original));
}

#[test]
fn shared_handles_named_event_reopens_the_same_object_only() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_mem(0x1200, &[b'E', 0, 0, 0]).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0x1200).unwrap();
    let DispatchOutcome::ReturnedR0(original) = create_event_w(&mut ctx).unwrap() else {
        panic!()
    };
    ctx.cpu.write_reg(ArmReg::R2, 0x1200).unwrap();
    let DispatchOutcome::ReturnedR0(alias) = open_event_w(&mut ctx).unwrap() else {
        panic!()
    };
    assert_ne!(original, alias);
    assert_eq!(
        handle_object(ctx.kernel, original),
        handle_object(ctx.kernel, alias)
    );
    ctx.cpu.write_reg(ArmReg::R0, original).unwrap();
    close_handle(&mut ctx).unwrap();
    ctx.cpu.write_reg(ArmReg::R0, alias).unwrap();
    assert_eq!(
        reset_event(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    close_handle(&mut ctx).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0x1200).unwrap();
    assert_eq!(
        open_event_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn main_thread_exit_keeps_workers_alive_and_signals_its_handle() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut worker = GuestThread::new(0x10300, 0, 0x9000, 0x1000, 0x10600, 0, 0xdead7c00, [0; 17]);
    worker.started = true;
    worker.worker_saved = true;
    worker.worker_regs[15] = 0x10300;
    kernel.threads.push(worker);
    kernel
        .object_handles
        .bind(0xd2000000, HandleObject::Thread(0));
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 7).unwrap();
    assert_eq!(
        exit_thread(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(pocket_kernel::THREAD_SCHEDULER_IDLE_VA)
    );
    assert_eq!(ctx.kernel.main_thread.exit_code, Some(7));
    assert_eq!(ctx.kernel.process_exit_code, None);
    assert!(!ctx.kernel.threads[0].finished);
    assert!(waitable_is_signalled(ctx.kernel, 0xd2000000));
    assert_eq!(
        schedule_idle(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10300)
    );
    ctx.cpu.write_reg(ArmReg::Lr, 0x10400).unwrap();
    assert_eq!(
        park_worker(&mut ctx, 0).unwrap(),
        Some(DispatchOutcome::JumpTo(
            pocket_kernel::THREAD_SCHEDULER_IDLE_VA
        ))
    );
    assert_eq!(ctx.kernel.threads[0].worker_regs[15], 0x10400);
    // Last-thread termination, rather than array order, chooses the process code.
    ctx.kernel.threads[0].finished = true;
    ctx.kernel.threads[0].exit_code = Some(11);
    ctx.kernel.main_thread.last_exit_code = Some(11);
    assert_eq!(schedule_idle(&mut ctx).unwrap(), DispatchOutcome::Halt);
    assert_eq!(ctx.kernel.process_exit_code, Some(11));
}

#[test]
fn suspended_arm_context_returns_only_requested_groups_and_preserves_flags() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut worker = GuestThread::new(0x10300, 0, 0x9000, 0x1000, 0x10600, 0, 0xdead7c00, [0; 17]);
    worker.worker_saved = true;
    worker.suspend_count = 1;
    worker.worker_regs = std::array::from_fn(|i| 0x1200 + i as u32);
    kernel.threads.push(worker);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 0xdead7c00).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1200).unwrap();
    for flags in [0x41u32, 0x42, 0x43] {
        ctx.cpu.write_mem(0x1200, &[0xaa; 76]).unwrap();
        ctx.cpu.write_mem(0x1200, &flags.to_le_bytes()).unwrap();
        assert_eq!(
            get_thread_context(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.cpu.read_u32_le(0x1200).unwrap(), flags);
        for i in 0..17 {
            let group = if i < 13 { 2 } else { 1 };
            let expected = if flags & group != 0 {
                0x1200 + i
            } else {
                0xaaaaaaaa
            };
            assert_eq!(ctx.cpu.read_u32_le(0x1204 + i * 4).unwrap(), expected);
        }
        assert_eq!(ctx.cpu.read_u32_le(0x1248).unwrap(), 0xaaaaaaaa);
        assert_eq!(ctx.kernel.threads[0].suspend_count, 1);
    }
    for (handle, out, flags) in [
        (0xdead7c00, 0x4fc0, 0x43u32),
        (0xdead7c00, 0x1200, 0x47),
        (0xdead7c00, 0x1200, 0),
        (0x1234, 0x1200, 0x43),
    ] {
        ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, out).unwrap();
        ctx.cpu.write_mem(out, &flags.to_le_bytes()).unwrap();
        let before = ctx.cpu.read_mem(out, 64).unwrap();
        assert_eq!(
            get_thread_context(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(ctx.cpu.read_mem(out, 64).unwrap(), before);
    }
}

#[test]
fn main_thread_suspend_resumes_the_exact_continuation() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut worker = GuestThread::new(0x10300, 0, 0x9000, 0x1000, 0x10600, 0, 0xdead7c00, [0; 17]);
    worker.started = true;
    worker.worker_saved = true;
    worker.worker_regs[15] = 0x10300;
    worker.worker_regs[14] = 0x10400;
    kernel.threads.push(worker);
    kernel
        .object_handles
        .bind(0xd2000000, HandleObject::Thread(0));
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu
        .write_reg(ArmReg::R0, FAKE_CURRENT_THREAD_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R4, 0x12345678).unwrap();
    ctx.cpu.write_reg(ArmReg::Lr, 0x10500).unwrap();
    assert_eq!(
        suspend_thread(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(pocket_kernel::THREAD_SCHEDULER_IDLE_VA)
    );
    assert_eq!(ctx.kernel.main_thread.suspend_count, 1);
    assert_eq!(
        schedule_idle(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10300)
    );
    let tid = ctx.kernel.object_handles.thread_id(0).unwrap();
    ctx.cpu.write_reg(ArmReg::R0, tid).unwrap();
    assert_eq!(
        suspend_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    ctx.cpu.write_reg(ArmReg::R1, 0x1200).unwrap();
    ctx.cpu.write_mem(0x1200, &0x41u32.to_le_bytes()).unwrap();
    assert_eq!(
        get_thread_context(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x1240).unwrap(), 0x10500);
    assert_eq!(ctx.kernel.main_thread.suspend_count, 2);
    assert_eq!(
        resume_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(2)
    );
    assert_eq!(ctx.kernel.main_thread.suspend_count, 1);
    ctx.cpu.write_reg(ArmReg::R0, 0xd2000000).unwrap();
    assert_eq!(
        resume_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        park_worker(&mut ctx, 0).unwrap(),
        Some(DispatchOutcome::JumpTo(
            pocket_kernel::THREAD_SCHEDULER_IDLE_VA
        ))
    );
    assert_eq!(
        schedule_idle(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x10500)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R4).unwrap(), 0x12345678);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0);
    assert_eq!(ctx.kernel.current_thread, 0);
    assert!(ctx.kernel.main_thread.saved_regs.is_none());
}

#[test]
fn main_thread_pseudo_handle_duplicates_to_a_stable_identity() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu
        .write_reg(ArmReg::R0, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu
        .write_reg(ArmReg::R1, FAKE_CURRENT_THREAD_HANDLE)
        .unwrap();
    ctx.cpu
        .write_reg(ArmReg::R2, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0).unwrap();
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
    ctx.cpu
        .write_mem(sp, &[0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0])
        .unwrap();
    assert_eq!(
        duplicate_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(ctx.kernel.object_handles.is_empty());
    ctx.cpu.write_reg(ArmReg::R3, 0x1100).unwrap();
    assert_eq!(
        duplicate_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    let alias = u32::from_le_bytes(ctx.cpu.read_mem(0x1100, 4).unwrap().try_into().unwrap());
    ctx.kernel.current_thread = 1;
    assert_eq!(thread_object_index(ctx.kernel, alias), Some(0));
    assert_eq!(
        thread_object_index(ctx.kernel, FAKE_CURRENT_THREAD_HANDLE),
        Some(1)
    );
    ctx.kernel.current_thread = 0;
}

#[test]
fn main_thread_duplicate_handle_survives_primary_handle_closure() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let worker = GuestThread::new(0x10300, 0, 0x9000, 0x1000, 0x10600, 0, 0xdead7c00, [0; 17]);
    kernel.threads.push(worker);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu
        .write_reg(ArmReg::R0, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0xdead7c00).unwrap();
    ctx.cpu
        .write_reg(ArmReg::R2, FAKE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0x1100).unwrap();
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
    ctx.cpu
        .write_mem(sp, &[0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0])
        .unwrap();
    assert_eq!(
        duplicate_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    let alias = u32::from_le_bytes(ctx.cpu.read_mem(0x1100, 4).unwrap().try_into().unwrap());
    ctx.cpu.write_reg(ArmReg::R0, 0xdead7c00).unwrap();
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(thread_object_index(ctx.kernel, alias), Some(1));
    ctx.kernel.threads[0].finished = true;
    ctx.kernel.threads[0].exit_code = Some(31);
    ctx.cpu.write_reg(ArmReg::R0, alias).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1100).unwrap();
    assert_eq!(
        get_exit_code_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_mem(0x1100, 4).unwrap(), 31u32.to_le_bytes());
    assert!(waitable_is_signalled(ctx.kernel, alias));
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        close_handle(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(thread_handle_is_closed(ctx.kernel, alias));
    assert_eq!(thread_object_index(ctx.kernel, alias), None);
}

#[test]
fn thread_api_terminate_process_uses_second_argument() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, pocket_kernel::CE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    cpu.write_reg(ArmReg::R1, 23).unwrap();
    assert_eq!(
        terminate_process(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::Halt
    );
    assert_eq!(kernel.process_exit_code, Some(23));
}

#[test]
fn process_permissions_are_saved_and_restored_per_thread() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        set_proc_permissions(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(DEFAULT_PROC_PERMISSIONS)
    );
    assert_eq!(
        get_current_permissions(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.kernel.current_thread = 1;
    assert_eq!(
        get_current_permissions(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(DEFAULT_PROC_PERMISSIONS)
    );
    ctx.kernel.current_thread = 0;
    ctx.cpu
        .write_reg(ArmReg::R0, DEFAULT_PROC_PERMISSIONS)
        .unwrap();
    assert_eq!(
        set_proc_permissions(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn thread_api_suspend_count_and_error_isolation() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut worker = GuestThread::new(
        0x1000, 0, 0x4000, 0x1000, 0x8000, 0x9000, 0xdead7c00, [0; 17],
    );
    worker.started = true;
    kernel.threads.push(worker);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 123).unwrap();
    set_last_error(&mut ctx).unwrap();
    ctx.kernel.current_thread = 1;
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.cpu.write_reg(ArmReg::R0, 456).unwrap();
    set_last_error(&mut ctx).unwrap();
    ctx.kernel.current_thread = 0;
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(123)
    );
    ctx.cpu.write_reg(ArmReg::R0, 0xdead7c00).unwrap();
    assert_eq!(
        suspend_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        suspend_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.kernel.threads[0].suspend_count, 2);
    assert!(!ctx.kernel.threads[0].started);
    assert_eq!(
        resume_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(2)
    );
    assert!(!ctx.kernel.threads[0].started);
    assert_eq!(
        resume_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.kernel.threads[0].started);
    assert_eq!(
        resume_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(123)
    );
    ctx.kernel.threads[0].suspend_count = MAXIMUM_SUSPEND_COUNT;
    ctx.kernel.threads[0].started = false;
    assert_eq!(
        suspend_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    assert_eq!(ctx.kernel.threads[0].suspend_count, MAXIMUM_SUSPEND_COUNT);
    close_handle(&mut ctx).unwrap();
    assert!(!ctx.kernel.threads[0].finished); // Closing is not termination.
    assert_eq!(
        resume_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(ERROR_INVALID_HANDLE)
    );
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    ctx.kernel.current_thread = 1;
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(456)
    );
    ctx.cpu
        .write_reg(ArmReg::R0, FAKE_CURRENT_THREAD_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        get_exit_code_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(ERROR_INVALID_PARAMETER)
    );
}

#[test]
fn thread_api_self_suspend_saves_previous_count_and_wait_signals_on_exit() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut saved = [0u32; 17];
    saved[13] = 0x8800;
    saved[15] = 0x9100;
    let mut worker = GuestThread::new(0x1000, 0, 0x4000, 0x1000, 0x8000, 0x9000, 0xdead7c00, saved);
    worker.started = true;
    worker.worker_saved = true;
    kernel.threads.push(worker);
    kernel.current_thread = 1;
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::Lr, 0x9200).unwrap();
    ctx.cpu
        .write_reg(ArmReg::R0, FAKE_CURRENT_THREAD_HANDLE)
        .unwrap();
    assert_eq!(
        suspend_thread(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x9100)
    );
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(ctx.kernel.threads[0].worker_regs[0], 0);
    assert_eq!(ctx.kernel.threads[0].worker_regs[15], 0x9200);
    assert!(!waitable_is_signalled(ctx.kernel, 0xdead7c00));
    ctx.cpu.write_reg(ArmReg::R0, 0xdead7c00).unwrap();
    assert_eq!(
        resume_thread(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    ctx.cpu.write_reg(ArmReg::R1, 23).unwrap();
    terminate_thread(&mut ctx).unwrap();
    assert!(waitable_is_signalled(ctx.kernel, 0xdead7c00));
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn get_exit_code_thread_tracks_lifecycle_and_handles() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut thread = GuestThread::new(
        0x1000, 0, 0x4000, 0x1000, 0x8000, 0x9000, 0xdead7c00, [0; 17],
    );
    thread.started = false;
    kernel.threads.push(thread);
    cpu.write_reg(ArmReg::R0, 0xdead7c00).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1100).unwrap();
    assert_eq!(
        get_exit_code_thread(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 259);
    cpu.write_reg(ArmReg::R1, 42).unwrap();
    assert_eq!(
        terminate_thread(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(kernel.threads[0].finished);
    cpu.write_reg(ArmReg::R1, 0x1100).unwrap();
    get_exit_code_thread(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 42);
    close_handle(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert_eq!(
        get_exit_code_thread(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 42);
    cpu.write_reg(ArmReg::R0, FAKE_CURRENT_THREAD_HANDLE)
        .unwrap();
    assert_eq!(
        get_exit_code_thread(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 259);
    kernel.current_thread = 1;
    // Pseudo-handle remains valid independently of the closed real handle.
    get_exit_code_thread(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 42);
    cpu.write_reg(ArmReg::R0, 17).unwrap();
    kernel.threads[0].finished = false;
    assert_eq!(
        exit_thread(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk
        })
        .unwrap(),
        DispatchOutcome::JumpTo(0x8000)
    );
    assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 17);
}

#[test]
fn memory_division_unconfigured_device_does_not_borrow_gizmondo_ram() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_mem(0x1100, &[0x55; 12]).unwrap();
    for (reg, address) in [
        (ArmReg::R0, 0x1100),
        (ArmReg::R1, 0x1104),
        (ArmReg::R2, 0x1108),
    ] {
        ctx.cpu.write_reg(reg, address).unwrap();
    }
    assert_eq!(
        get_system_memory_division(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_mem(0x1100, 12).unwrap(), vec![0x55; 12]);
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(ERROR_NOT_SUPPORTED)
    );
}

#[test]
fn memory_division_local_alloc_trace_dispatches_real_allocation() {
    let mut cpu = scanf_cpu();
    cpu.map_region(0x50000000, 0x40000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(0x50000000, &[0xaa; 4096]).unwrap();
    let mut kernel = fresh_kernel();
    kernel.heap = Heap::new(0x50000000, 0x40000);
    let ram = pocket_kernel::memory_division::MemoryDivision::new(9 * 4096, 8).unwrap();
    assert!(kernel.configure_memory_division(Some(ram.clone())));
    let mut thunk = dummy_thunk();
    thunk.dll = "COREDLL.dll".into();
    thunk.binding = ImportBinding::Name("LocalAllocTrace".into());
    thunk.friendly_name = Some("LocalAllocTrace".into());
    let mut dispatcher = crate::WinCeDispatcher::new();
    for (reg, value) in [
        (ArmReg::R0, 0x40),
        (ArmReg::R1, 16),
        (ArmReg::R2, 43),
        (ArmReg::R3, 0xf4a64),
    ] {
        cpu.write_reg(reg, value).unwrap();
    }
    let outcome =
        pocket_kernel::Dispatcher::dispatch(&mut dispatcher, &mut cpu, &thunk, &mut kernel)
            .unwrap();
    let DispatchOutcome::ReturnedR0(address) = outcome else {
        panic!("allocation");
    };
    assert_ne!(address, 0);
    assert_eq!(kernel.heap.msize(address), Some(16));
    assert_eq!(cpu.read_mem(address, 16).unwrap(), vec![0; 16]);
    assert_eq!(ram.snapshot().program_used, 1);
    cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
    assert_eq!(
        pocket_kernel::Dispatcher::dispatch(&mut dispatcher, &mut cpu, &thunk, &mut kernel)
            .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ram.snapshot().program_used, 1);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(8)
    );
    ctx.cpu.write_reg(ArmReg::R0, address).unwrap();
    assert_eq!(
        local_free(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ram.snapshot().program_used, 0);
}

fn setup_multimedia_timer(flags: u32) -> (StubCpu, KernelState, pocket_kernel::Thunk, u32) {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70001000);
    cpu.write_reg(ArmReg::R0, 10).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    cpu.write_reg(ArmReg::R2, 0x12341).unwrap(); // Thumb callback
    cpu.write_reg(ArmReg::R3, 0xabcdef).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x2000).unwrap();
    cpu.write_mem(0x9000, &flags.to_le_bytes()).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let DispatchOutcome::ReturnedR0(id) = time_set_event(&mut ctx).unwrap() else {
        panic!()
    };
    assert_ne!(id, 0);
    (cpu, kernel, thunk, id)
}
#[test]
fn multimedia_timer_callback_abi_periodic_and_cancel() {
    let (mut cpu, mut kernel, thunk, id) = setup_multimedia_timer(1);
    let timer = kernel.multimedia_timers[&id].clone();
    assert_eq!(kernel.current_thread, 0); // timer creation does not hijack creator
    kernel.current_thread = timer.worker;
    kernel.multimedia_timers.get_mut(&id).unwrap().deadline = 0;
    cpu.write_reg(ArmReg::Sp, timer.worker_sp).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        time_set_event(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x12340)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), id);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), 0xabcdef);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), 0);
    assert_eq!(ctx.cpu.read_u32_le(timer.worker_sp - 8).unwrap(), 0);
    assert_ne!(ctx.cpu.read_reg(ArmReg::Cpsr).unwrap() & 32, 0);
    // Callback return parks at the next deadline, with SP/T-state restored.
    time_set_event(&mut ctx).unwrap();
    assert!(!ctx.kernel.multimedia_timers[&id].in_callback);
    assert_eq!(ctx.kernel.current_thread, 0);
    ctx.cpu.write_reg(ArmReg::R0, id).unwrap();
    assert_eq!(
        time_kill_event(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.kernel.current_thread = timer.worker;
    ctx.cpu.write_reg(ArmReg::Sp, timer.worker_sp).unwrap();
    assert_eq!(
        time_set_event(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(ctx.kernel.threads[timer.worker - 1].exit_va)
    );
    assert!(!ctx.kernel.multimedia_timers.contains_key(&id));
}
#[test]
fn multimedia_timer_oneshot_is_removed_after_callback() {
    let (mut cpu, mut kernel, thunk, id) = setup_multimedia_timer(0);
    let timer = kernel.multimedia_timers[&id].clone();
    kernel.current_thread = timer.worker;
    kernel.multimedia_timers.get_mut(&id).unwrap().deadline = 0;
    cpu.write_reg(ArmReg::Sp, timer.worker_sp).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    time_set_event(&mut ctx).unwrap();
    assert!(ctx.kernel.multimedia_timers[&id].in_callback);
    time_set_event(&mut ctx).unwrap();
    assert!(!ctx.kernel.multimedia_timers.contains_key(&id));
}
#[test]
fn multimedia_timer_invalid_delay_or_pulse_does_not_create_thread() {
    for (delay, flags) in [(0, 0), (65536, 0), (10, 0x20), (10, 0x8000)] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        cpu.write_reg(ArmReg::R0, delay).unwrap();
        cpu.write_reg(ArmReg::R2, 0x1234).unwrap();
        cpu.write_mem(0x9000, &(flags as u32).to_le_bytes())
            .unwrap();
        assert_eq!(
            time_set_event(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk
            })
            .unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(kernel.threads.is_empty());
    }
}
#[test]
fn multimedia_timer_synchronous_cancel_tracks_inflight_completion() {
    let (mut cpu, mut kernel, thunk, id) = setup_multimedia_timer(0x101);
    kernel.multimedia_timers.get_mut(&id).unwrap().in_callback = true;
    cpu.write_reg(ArmReg::R0, id).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let outcome = time_kill_event(&mut ctx).unwrap();
    assert!(matches!(outcome, DispatchOutcome::JumpTo(_)));
    assert!(ctx.kernel.multimedia_timers[&id].cancelled);
    assert!(!ctx.kernel.multimedia_timer_joins.is_empty());
    ctx.kernel.current_thread = 0;
    ctx.kernel.multimedia_timers.remove(&id); // callback finishes on its worker
    ctx.cpu.write_reg(ArmReg::R0, id).unwrap();
    ctx.cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
    assert_eq!(
        time_kill_event(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(ctx.kernel.multimedia_timer_joins.is_empty());
}

#[test]
fn crt_scans_stop_at_the_answer_before_an_unmapped_page() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_mem(0x4ffe, b"az").unwrap();
    ctx.cpu.write_mem(0x1fff, b"ay").unwrap();
    ctx.cpu.write_reg(ArmReg::R0, 0x4ffe).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, b'z' as u32).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0x40000).unwrap();
    assert_eq!(
        memchr(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x4fff)
    );
    ctx.cpu.write_reg(ArmReg::R1, 0x1fff).unwrap();
    assert_eq!(memcmp(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
    ctx.cpu.write_mem(0x1fff, b"AZ").unwrap();
    assert!(memicmp(&mut ctx).is_err());
    assert!(memcpy(&mut ctx).is_err());
    assert!(ctx.kernel.mem_op_scratch.len() <= 4096);
    assert!(ctx.kernel.mem_op_scratch_b.len() <= 4096);
}

#[test]
fn nfs_startup_apis_follow_wince_contracts() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };

    for (feature, expected) in [(0x8000_0001, 1), (0x8000_0005, 1), (0x8000_0018, 0)] {
        ctx.cpu.write_reg(ArmReg::R0, feature).unwrap();
        assert_eq!(
            is_processor_feature_present(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(expected)
        );
    }

    ctx.cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
    ctx.cpu.write_mem(0x1000, &[0xaa; 14]).unwrap();
    ctx.cpu.write_reg(ArmReg::R0, 6).unwrap();
    assert_eq!(
        get_temp_path_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(7)
    );
    assert_eq!(ctx.cpu.read_mem(0x1000, 14).unwrap(), vec![0xaa; 14]);
    ctx.cpu.write_reg(ArmReg::R0, 7).unwrap();
    assert_eq!(
        get_temp_path_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(6)
    );
    assert_eq!(
        ctx.cpu.read_mem(0x1000, 14).unwrap(),
        wide_to_bytes(&[92, 84, 101, 109, 112, 92, 0])
    );

    ctx.cpu.write_mem(0x1000, b"A\0Z").unwrap();
    ctx.cpu.write_mem(0x1100, b"a\0y").unwrap();
    ctx.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1100).unwrap();
    for (len, expected) in [(2, 0), (3, 1)] {
        ctx.cpu.write_reg(ArmReg::R2, len).unwrap();
        assert_eq!(
            memicmp(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(expected)
        );
    }

    ctx.cpu
        .write_reg(ArmReg::R0, pocket_kernel::CE_CURRENT_PROCESS_HANDLE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0).unwrap();
    assert_eq!(
        flush_instruction_cache(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        flush_instruction_cache(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.recorded_error(0), Some(ERROR_INVALID_HANDLE));
}

#[test]
fn processor_information_and_system_info_agree_on_arm_and_mips() {
    use super::variadic_abi_tests::AbiCpu;
    use pocket_cpu::Arch;
    use pocket_kernel::processor_info::Identity;
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let custom = Identity {
        name: "CPU test".into(),
        core: "ARM Test".into(),
        vendor: "Société".into(),
        revision: 6,
        processor_type: 0x1234,
        silicon_revision: 23,
        catalog: "ABC-42".into(),
    };
    for (arch, processor, name, level) in [
        (Arch::Arm, Identity::default(), "ARM", 5),
        (Arch::Arm, custom.clone(), "CPU test", 6),
        (Arch::Mips, custom, "MIPS", 4),
    ] {
        let mut cpu = AbiCpu(scanf_cpu(), arch);
        kernel.pocketpc_processor = Some(Box::new(processor.clone()));
        for (reg, value) in [
            (ArmReg::R0, 0x01010064),
            (ArmReg::R1, 0),
            (ArmReg::R2, 0),
            (ArmReg::R3, 0x2000),
        ] {
            cpu.write_reg(reg, value).unwrap();
        }
        let stack = 0x9000 + cpu.stack_arg_offset();
        cpu.write_mem(stack, &576u32.to_le_bytes()).unwrap();
        cpu.write_mem(stack + 4, &0x3000u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x2240, &[0xaa; 4]).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            kernel_io_control(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap(), 576);
        let data = ctx.cpu.read_mem(0x2000, 576).unwrap();
        assert_eq!(u16::from_le_bytes([data[0], data[1]]), 1);
        let (core, architecture, processor_type, revision) = match arch {
            Arch::Arm => (processor.core.as_str(), 5, processor.processor_type, level),
            Arch::Mips => ("MIPS", 1, 4000, 0), // OEM revision unspecified
        };
        assert_eq!(u16::from_le_bytes([data[82], data[83]]), revision);
        let field = |bytes: &[u8]| {
            String::from_utf16_lossy(
                &bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|c| *c != 0)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(field(&data[2..82]), core);
        assert_eq!(field(&data[84..164]), name);
        if arch == Arch::Arm {
            assert_eq!(
                u16::from_le_bytes([data[164], data[165]]),
                processor.silicon_revision
            );
            assert_eq!(field(&data[166..366]), processor.catalog);
            assert_eq!(field(&data[366..566]), processor.vendor);
        } else {
            assert!(data[164..568].iter().all(|v| *v == 0));
        }
        assert!(data[568..576].iter().all(|v| *v == 0));
        assert_eq!(ctx.cpu.read_u32_le(0x2240).unwrap(), 0xaaaaaaaa);

        ctx.cpu.write_reg(ArmReg::R0, 0x1800).unwrap();
        get_system_info(&mut ctx).unwrap();
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), architecture);
        assert_eq!(ctx.cpu.read_u32_le(0x1818).unwrap(), processor_type);
        assert_eq!(ctx.cpu.read_u32_le(0x181c).unwrap(), 65536);
        assert_eq!(ctx.cpu.read_u32_le(0x1820).unwrap(), u32::from(level));
    }
}
#[test]
fn processor_information_validates_buffers_and_does_not_enable_gizmondo() {
    use pocket_kernel::processor_info::Identity;
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, 0x01010064).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.kernel.pocketpc_processor = Some(Box::new(Identity::default()));
    ctx.cpu.write_reg(ArmReg::R3, 0x2000).unwrap();
    ctx.cpu.write_mem(0x9000, &575u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x9004, &0x3000u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x2000, &[0xaa; 576]).unwrap();
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap(), 576);
    assert_eq!(ctx.cpu.read_u32_le(0x2000).unwrap(), 0xaaaaaaaa);
    ctx.cpu.write_mem(0x9000, &576u32.to_le_bytes()).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 1).unwrap();
    assert_eq!(
        kernel_io_control(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn pocketpc_memory_status_tracks_allocator_instead_of_fixed_estimate() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.heap = pocket_kernel::Heap::new(0x5000_0000, 64 * 1024 * 1024);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
    assert_eq!(
        global_memory_status(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x1108).unwrap(), 64 * 1024 * 1024);
    assert_eq!(
        ctx.cpu.read_u32_le(0x110c).unwrap(),
        ctx.kernel.heap.free_bytes()
    );
    assert!(ctx.cpu.read_u32_le(0x110c).unwrap() >= 28 * 1024 * 1024);
    let allocation = ctx.kernel.heap.alloc(40 * 1024 * 1024).unwrap();
    global_memory_status(&mut ctx).unwrap();
    assert_eq!(
        ctx.cpu.read_u32_le(0x110c).unwrap(),
        ctx.kernel.heap.free_bytes()
    );
    assert!(ctx.cpu.read_u32_le(0x110c).unwrap() < 28 * 1024 * 1024);
    assert_eq!(ctx.cpu.read_u32_le(0x1110).unwrap(), 0); // no page file
    ctx.kernel.heap.free(allocation);
    global_memory_status(&mut ctx).unwrap();
    assert_eq!(ctx.cpu.read_u32_le(0x110c).unwrap(), 64 * 1024 * 1024);
}

#[test]
fn memory_division_reads_configured_profile() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.memory_division =
        pocket_kernel::memory_division::MemoryDivision::new(16 * 1024 * 1024, 512);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    set_thread_error(&mut ctx, 123);
    for (reg, address) in [
        (ArmReg::R0, 0x1100),
        (ArmReg::R1, 0x1104),
        (ArmReg::R2, 0x1108),
    ] {
        ctx.cpu.write_reg(reg, address).unwrap();
    }
    assert_eq!(
        get_system_memory_division(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    for (address, expected) in [(0x1100, 512), (0x1104, 3584), (0x1108, 4096)] {
        assert_eq!(ctx.cpu.read_u32_le(address).unwrap(), expected);
    }
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(123)
    );
}

#[test]
fn memory_division_invalid_output_does_not_publish_results() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.memory_division = Some(pocket_kernel::memory_division::MemoryDivision::default());
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for invalid in [0, 0x60000000] {
        ctx.cpu.write_mem(0x1100, &[0x55; 8]).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 0x1104).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, invalid).unwrap();
        assert_eq!(
            get_system_memory_division(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(ctx.cpu.read_mem(0x1100, 8).unwrap(), vec![0x55; 8]);
        assert_eq!(
            get_last_error(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(ERROR_INVALID_PARAMETER)
        );
    }
}

#[test]
fn memory_division_resizes_the_device_and_status_together() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let initial = pocket_kernel::memory_division::MemoryDivision::default();
    assert!(kernel.configure_memory_division(Some(initial.clone())));
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let old = initial.store_pages();
    ctx.cpu.write_reg(ArmReg::R0, old + 100).unwrap();
    assert_eq!(
        set_system_memory_division(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(initial.store_pages(), old + 100);
    ctx.cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
    global_memory_status(&mut ctx).unwrap();
    assert_eq!(
        ctx.cpu.read_u32_le(0x1108).unwrap(),
        initial.ram_pages() * 4096
    );
    assert_eq!(ctx.cpu.read_u32_le(0x1110).unwrap(), 0); // no swap
    assert_eq!(ctx.cpu.read_u32_le(0x1114).unwrap(), 0);
    ctx.cpu.write_reg(ArmReg::R0, u32::MAX).unwrap();
    assert_eq!(
        set_system_memory_division(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(3)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(ERROR_INVALID_PARAMETER)
    );
    assert_eq!(initial.store_pages(), old + 100);
}

#[test]
fn memory_division_api_rejects_resize_over_live_program_pages() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(64 * 4096, 32).unwrap();
    assert!(kernel.configure_memory_division(Some(ram.clone())));
    let allocation = kernel.heap.alloc(6000).unwrap();
    assert_eq!(ram.snapshot().program_used, 2);
    let before = ram.snapshot();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 63).unwrap();
    assert_eq!(
        set_system_memory_division(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(3)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(8)
    );
    assert_eq!(ram.snapshot(), before);
    ctx.kernel.heap.free(allocation);
    ctx.cpu.write_reg(ArmReg::R0, 63).unwrap();
    assert_eq!(
        set_system_memory_division(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ram.ram_pages(), 1);
}

#[test]
fn virtual_protect_updates_committed_pages_and_preserves_cache_hint() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    macro_rules! api {
        ($name:literal, $args:expr) => {
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                $name,
                $args,
            )
        };
    }
    let base = 0x58f3_0000;
    let out = 0x1100;
    assert_eq!(
        api!("VirtualAlloc", &[base, 0x2000, 0x3000, 0x20]),
        DispatchOutcome::ReturnedR0(base)
    );
    assert_eq!(
        api!("VirtualProtect", &[base, 0x600, 0x204, out]),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(out).unwrap(), 0x20);
    assert!(cpu.check_guest_access(base, 4096, Prot::WRITE).is_ok());
    cpu.write_mem(base, b"code").unwrap();
    assert!(cpu.check_guest_access(base, 1, Prot::EXEC).is_err());
    assert!(cpu.check_guest_access(base + 4096, 1, Prot::EXEC).is_ok());
    assert_eq!(
        api!("VirtualQuery", &[base, out, 28]),
        DispatchOutcome::ReturnedR0(28)
    );
    assert_eq!(cpu.read_u32_le(out + 12).unwrap(), 4096);
    assert_eq!(cpu.read_u32_le(out + 20).unwrap(), 0x204);

    // Unaligned ranges include both pages. Return the first page's
    // previous protection, and leave reserved pages untouched on error.
    assert_eq!(
        api!("VirtualProtect", &[base + 4095, 2, 0x20, out]),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(out).unwrap(), 0x204);
    assert!(cpu
        .check_guest_access(base, 8192, Prot::READ | Prot::EXEC)
        .is_ok());
    assert_eq!(cpu.read_mem(base, 4).unwrap(), b"code");
    assert!(cpu.check_guest_access(base + 4096, 1, Prot::WRITE).is_err());
    for args in [
        [base, 0x2001, 4, out],
        [base, 1, 4, base],
        [base, 0, 4, out],
        [base, 1, 0x104, out],
        [0xffff_ffff, 2, 4, out],
    ] {
        assert_eq!(
            api!("VirtualProtect", &args),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(cpu
            .check_guest_access(base, 8192, Prot::READ | Prot::EXEC)
            .is_ok());
        assert!(cpu.check_guest_access(base, 1, Prot::WRITE).is_err());
        assert_eq!(cpu.read_u32_le(out).unwrap(), 0x204);
    }
}

#[test]
fn memory_division_api_allocation_status_and_virtual_release() {
    let mut cpu = scanf_cpu();
    cpu.map_region(0x50000000, 0x40000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    kernel.heap = Heap::new(0x50000000, 0x40000);
    let ram = pocket_kernel::memory_division::MemoryDivision::new(64 * 4096, 32).unwrap();
    assert!(kernel.configure_memory_division(Some(ram.clone())));
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (reg, value) in [
        (ArmReg::R0, 0),
        (ArmReg::R1, 0x10000),
        (ArmReg::R2, 0x2000),
        (ArmReg::R3, 4),
    ] {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
    let DispatchOutcome::ReturnedR0(base) = virtual_alloc(&mut ctx).unwrap() else {
        panic!("reservation");
    };
    assert_ne!(base, 0);
    assert_eq!(ram.snapshot().program_used, 0);
    for (reg, value) in [
        (ArmReg::R0, base),
        (ArmReg::R1, 4096),
        (ArmReg::R2, 0x1000),
        (ArmReg::R3, 4),
    ] {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
    assert_eq!(
        virtual_alloc(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(base)
    );
    ctx.cpu.write_mem(base, b"data").unwrap();
    assert_eq!(
        virtual_alloc(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(base)
    );
    assert_eq!(ctx.cpu.read_mem(base, 4).unwrap(), b"data".to_vec());
    assert_eq!(ram.snapshot().program_used, 1);
    ctx.cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
    global_memory_status(&mut ctx).unwrap();
    assert_eq!(ctx.cpu.read_u32_le(0x110c).unwrap(), 31 * 4096);
    for (reg, value) in [(ArmReg::R0, base), (ArmReg::R1, 4096), (ArmReg::R2, 0x4000)] {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
    assert_eq!(
        virtual_free(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ram.snapshot().program_used, 0);
    ctx.cpu.write_reg(ArmReg::R2, 0x1000).unwrap();
    virtual_alloc(&mut ctx).unwrap();
    assert_eq!(ctx.cpu.read_mem(base, 4).unwrap(), vec![0; 4]);
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0x8000).unwrap();
    assert_eq!(
        virtual_free(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ram.snapshot().program_used, 0);
    assert_eq!(ctx.kernel.heap.free_bytes(), 0x40000);
}

#[test]
fn device_ioctl_rejects_invalid_handles_before_stack_arguments() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    // No stack or output buffers are mapped: an invalid handle needs only R0.
    cpu.write_reg(ArmReg::Sp, 0xdead0000).unwrap();
    for handle in [0, u32::MAX, 0xdead1234] {
        cpu.write_reg(ArmReg::R0, handle).unwrap();
        kernel.set_last_error(50);
        assert_eq!(
            device_io_control(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk
            })
            .unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.recorded_error(0), Some(ERROR_INVALID_HANDLE));
    }
}

pub(super) fn scanf_cpu() -> StubCpu {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x4000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x8000, 0x2000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
    cpu
}

#[test]
fn registry_enumeration_reports_device_then_end_and_checks_capacity() {
    use pocket_kernel::Dispatcher;

    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let mut dispatcher = WinCeDispatcher::new();
    kernel.registry = pocket_kernel::registry::Registry::with_device_defaults();
    kernel.set_last_error(87);
    let handle = kernel.registry.open(r"HKLM\Drivers\Active").unwrap();
    cpu.write_reg(ArmReg::R0, handle).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    cpu.write_reg(ArmReg::R2, 0x1800).unwrap();
    cpu.write_reg(ArmReg::R3, 0x1700).unwrap();
    cpu.write_mem(0x9000, &[0; 16]).unwrap();
    cpu.write_mem(0x1700, &1u32.to_le_bytes()).unwrap();
    let mut thunk = dummy_thunk();
    thunk.binding = ImportBinding::Name("RegEnumKeyExW".into());
    assert_eq!(dispatcher.constant_for(&thunk), None);
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(234)
    );
    assert_eq!(cpu.read_u32_le(0x1700).unwrap(), 3);
    // CeGCC images can import the same handler through the ordinal table.
    thunk.binding = ImportBinding::Ordinal(460);
    assert_eq!(dispatcher.constant_for(&thunk), None);
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x1800, 6).unwrap(), [b'0', 0, b'8', 0, 0, 0]);
    assert_eq!(cpu.read_u32_le(0x1700).unwrap(), 2);
    cpu.write_reg(ArmReg::R1, 1).unwrap();
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(259)
    );
    assert_eq!(kernel.recorded_error(0), Some(87));
}

#[test]
fn releasing_native_window_dc_presents_without_hle_controls() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let hwnd = 0xdead1000;
    kernel.window_rects.insert(hwnd, (0, 0, 4, 4));
    kernel.window_visibility.insert(hwnd, true);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let dc = window_dc(&mut ctx, hwnd);
    // Use the same clipped drawing primitive as native GDI handlers;
    // raw writes to the host bitmap bypass the paint transaction.
    surface_for_dc(ctx.kernel, dc)
        .unwrap()
        .fill_rect(0, 0, 4, 4, 0xf800);
    assert!(ctx.kernel.controls.is_empty());
    ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, dc).unwrap();
    release_dc(&mut ctx).unwrap();
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
        &0xf800u16.to_le_bytes()
    );
    // An unrelated direct presentation is not overwritten by an empty
    // ReleaseDC or an idle hook, just as for an empty EndPaint.
    ctx.kernel.framebuffer.cpu_mut().unwrap().pixels[..2].copy_from_slice(&0x07e0u16.to_le_bytes());
    let counter = ctx.kernel.framebuffer.frame_counter;
    release_dc(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.framebuffer.frame_counter, counter);
    ctx.kernel.composite_controls();
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
        &0x07e0u16.to_le_bytes()
    );
}

#[test]
fn end_paint_publishes_new_native_pixels_with_a_gapi_mapping_but_not_stale_pixels() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let hwnd = 0xdead1000;
    kernel.window_rects.insert(hwnd, (0, 0, 4, 4));
    kernel.window_visibility.insert(hwnd, true);
    kernel.fb_mapped = true;
    kernel.controls.direct_surface_hwnd = hwnd;
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let dc = window_dc(&mut ctx, hwnd);
    surface_for_dc(ctx.kernel, dc)
        .unwrap()
        .fill_rect(0, 0, 4, 4, 0xf800);
    ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1800).unwrap();
    let before = ctx.kernel.framebuffer.frame_counter;
    end_paint(&mut ctx).unwrap();
    assert!(ctx.kernel.framebuffer.frame_counter > before);
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
        &0xf800u16.to_le_bytes()
    );
    // A later direct presentation replaces the image. An empty native
    // paint must leave both that image and its presentation count alone.
    ctx.kernel.framebuffer.cpu_mut().unwrap().pixels[..2].copy_from_slice(&0x07e0u16.to_le_bytes());
    let before = ctx.kernel.framebuffer.frame_counter;
    end_paint(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.framebuffer.frame_counter, before);
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
        &0x07e0u16.to_le_bytes()
    );
    // Switching back to GDI again must still work.
    surface_for_dc(ctx.kernel, dc)
        .unwrap()
        .fill_rect(0, 0, 4, 4, 0x001f);
    end_paint(&mut ctx).unwrap();
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
        &0x001fu16.to_le_bytes()
    );
}

#[test]
fn default_overlapped_window_uses_pocket_pc_work_area() {
    let defaults = (i32::MIN, i32::MIN, i32::MIN, i32::MIN);
    assert_eq!(
        initial_window_rect(0x1000_0000, defaults, (240, 320), 26),
        (0, 26, 240, 294)
    );
    assert_eq!(
        initial_window_rect(0x8000_0000, defaults, (240, 320), 26),
        (0, 0, 0, 0)
    );
    assert_eq!(
        initial_window_rect(0x1000_0000, (0, 0, 240, 320), (240, 320), 26),
        (0, 0, 240, 320)
    );
}

#[test]
fn unsupported_spi_never_reports_unwritten_data_as_valid() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, 0xffff).unwrap();
    cpu.write_reg(ArmReg::R1, 8).unwrap();
    cpu.write_reg(ArmReg::R2, 0x1800).unwrap();
    cpu.write_mem(0x1800, &[0xab; 8]).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        system_parameters_info_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_mem(0x1800, 8).unwrap(), [0xab; 8]);
}

#[test]
fn work_area_returns_guest_dimensions_and_rejects_bad_output() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, 0x30).unwrap();
    cpu.write_reg(ArmReg::R2, 0x1800).unwrap();
    let (w, h) = (kernel.framebuffer.width, kernel.framebuffer.height);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        system_parameters_info_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0);
    assert_eq!(ctx.cpu.read_u32_le(0x1808).unwrap(), w);
    assert_eq!(ctx.cpu.read_u32_le(0x180c).unwrap(), h);
    let taskbar = 0x246;
    ctx.kernel.set_classic_windows(true);
    ctx.kernel.shell_registration.taskbar = Some((taskbar, true));
    ctx.kernel
        .window_rects
        .insert(taskbar, (0, h as i32 - 24, w as i32, 24));
    ctx.kernel.window_styles.insert(taskbar, (0x1000_0000, 0));
    ctx.kernel.window_visibility.insert(taskbar, true);
    assert_eq!(
        system_parameters_info_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x180c).unwrap(), h - 24);
    ctx.kernel.window_visibility.insert(taskbar, false);
    assert_eq!(
        system_parameters_info_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x180c).unwrap(), h);
    ctx.cpu.write_reg(ArmReg::R2, 0).unwrap();
    assert_eq!(
        system_parameters_info_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn message_wait_checks_objects_queue_and_legacy_argument_order() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.synthetic_paint_next_ms = u64::MAX;
    let handle: u32 = 0xdead7000;
    kernel.events.insert(
        handle,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    cpu.write_mem(0x1400, &handle.to_le_bytes()).unwrap();
    cpu.write_reg(ArmReg::R0, 1).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1400).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    cpu.write_reg(ArmReg::R3, 0x7f).unwrap();
    cpu.write_mem(0x9000, &0u32.to_le_bytes()).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        msg_wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x102)
    );
    ctx.kernel.events.get_mut(&handle).unwrap().signalled = true;
    assert_eq!(
        msg_wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(!ctx.kernel.events.get(&handle).unwrap().signalled);
    ctx.kernel.posted_messages.push_back((0, 0x401, 0, 0));
    assert_eq!(
        msg_wait_for_multiple_objects(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        ctx.kernel.posted_messages.len() + usize::from(ctx.kernel.pending_message.is_some()),
        1
    );
    ctx.kernel.posted_messages.clear();
    ctx.kernel.pending_message = None;
    // Legacy arg2 is waitAll and arg3 is timeout, unlike Ex.
    ctx.cpu.write_reg(ArmReg::R3, 0).unwrap();
    ctx.cpu.write_mem(0x9000, &0x7fu32.to_le_bytes()).unwrap();
    assert_eq!(
        msg_wait_for_multiple_objects_legacy(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x102)
    );
    ctx.cpu.write_reg(ArmReg::R0, 64).unwrap();
    assert_eq!(
        msg_wait_for_multiple_objects_legacy(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
}

#[test]
fn fwscanf_decodes_ansi_and_keeps_the_byte_position() {
    use pocket_kernel::vfs::SeekKind;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("records.txt"), b"\xe9lan\r\nnext").unwrap();
    let (mut cpu, mut kernel, mut dispatcher) = crate::bluetooth::tests::setup();
    kernel.vfs.mount("\\", dir.path());
    let handle = kernel
        .vfs
        .open("\\records.txt", Access::Read, false)
        .unwrap();
    kernel.vfs.mark_text_mode(handle);
    cpu.write_mem(0x1100, &wide_to_bytes(&[37, 115, 10, 0]))
        .unwrap();
    assert_eq!(
        crate::bluetooth::tests::call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "fwscanf",
            &[handle, 0x1100, 0x1200]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        cpu.read_mem(0x1200, 10).unwrap(),
        wide_to_bytes(&[0xe9, 108, 97, 110, 0])
    );
    assert_eq!(kernel.vfs.seek(handle, 0, SeekKind::Current), Some(6));
}

#[test]
fn string_cch_copy_w_truncates_by_utf16_unit_and_terminates() {
    let (mut cpu, mut kernel, mut dispatcher) = crate::bluetooth::tests::setup();
    cpu.write_mem(0x1100, &wide_to_bytes(&[0xd83d, 0xde00, 0]))
        .unwrap();
    cpu.write_mem(0x1200, &[0x7f; 8]).unwrap();
    assert_eq!(
        crate::bluetooth::tests::call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "StringCchCopyW",
            &[0x1200, 2, 0x1100]
        ),
        DispatchOutcome::ReturnedR0(STRSAFE_E_INSUFFICIENT_BUFFER)
    );
    assert_eq!(
        cpu.read_mem(0x1200, 8).unwrap(),
        [0x3d, 0xd8, 0, 0, 0x7f, 0x7f, 0x7f, 0x7f]
    );
}

#[test]
fn fscanf_preserves_stream_position_across_records_and_text_newlines() {
    use pocket_kernel::vfs::SeekKind;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("records.txt"), b"12,34,\r\nword tail").unwrap();
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount("\\", dir.path());
    let handle = kernel
        .vfs
        .open("\\records.txt", Access::Read, false)
        .unwrap();
    kernel.vfs.mark_text_mode(handle);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (expected, position) in [(12u32, 3i64), (34, 6)] {
        ctx.cpu.write_mem(0x1100, b"%d,\0").unwrap();
        ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 0x1100).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, 0x1200).unwrap();
        assert_eq!(fscanf(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
        assert_eq!(ctx.cpu.read_mem(0x1200, 4).unwrap(), expected.to_le_bytes());
        assert_eq!(
            ctx.kernel.vfs.seek(handle, 0, SeekKind::Current),
            Some(position as u64)
        );
    }
    ctx.cpu.write_mem(0x1100, b"%s%n\0").unwrap();
    ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 0x1300).unwrap();
    assert_eq!(fscanf(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
    assert_eq!(ctx.cpu.read_mem(0x1200, 5).unwrap(), b"word\0");
    assert_eq!(ctx.cpu.read_mem(0x1300, 4).unwrap(), 5u32.to_le_bytes());
    assert_eq!(ctx.kernel.vfs.seek(handle, 0, SeekKind::Current), Some(12));
    // An unmatched literal must remain unread, and must report matching
    // failure (0), whereas an attempted conversion at EOF reports -1.
    ctx.cpu.write_mem(0x1100, b"!\0").unwrap();
    ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
    assert_eq!(fscanf(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
    assert_eq!(ctx.kernel.vfs.seek(handle, 0, SeekKind::Current), Some(12));
    ctx.kernel.vfs.seek(handle, 0, SeekKind::End);
    ctx.cpu.write_mem(0x1100, b"%d\0").unwrap();
    ctx.cpu.write_reg(ArmReg::R0, handle).unwrap();
    assert_eq!(
        fscanf(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
}

#[test]
fn strtod_is_registered_by_name_and_coredll_ordinal() {
    let dispatcher = WinCeDispatcher::capability_registry();
    assert!(dispatcher.supports_import("coredll.dll", &ImportBinding::Name("strtod".into())));
    assert!(dispatcher.supports_import("COREDLL.dll", &ImportBinding::Ordinal(1403)));
}

#[test]
fn strtod_returns_double_words_and_the_first_unconverted_byte() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    const SOURCE: u32 = 0x1100;
    const END: u32 = 0x2004;
    for (text, expected, consumed) in [
        (
            "3.1415926This stopped it",
            "3.1415926".parse::<f64>().unwrap(),
            9u32,
        ),
        ("  -1.25e2px", -125.0, 9),
        ("\t+.5e+2 next", 50.0, 7),
        ("7.25D-2;", 0.0725, 7),
        ("12e+ unfinished", 12.0, 2),
        ("1d-", 1.0, 1),
        ("12. tail", 12.0, 3),
        ("  +. nope", 0.0, 0),
        ("   -x", 0.0, 0),
        ("", 0.0, 0),
        (" \t\n", 0.0, 0),
        ("-0 trailing", -0.0, 2),
        ("1e309 tail", f64::INFINITY, 5),
        ("-1e309 tail", f64::NEG_INFINITY, 6),
        ("1e-9999!", 0.0, 7),
        ("-1e-9999!", -0.0, 8),
        ("1e-310!", 0.0, 6),
        ("-1e-310!", -0.0, 7),
        ("4.9406564584124654e-324!", 0.0, 23),
        ("2.2250738585072014e-308!", f64::MIN_POSITIVE, 23),
        ("\u{b}2.5", 2.5, 4),
        ("\u{a0}2.5", 0.0, 0),
        ("12é", 12.0, 2),
        // Legacy Microsoft CRT accepts decimal syntax, not UCRT hex/NaN/Inf.
        ("0x1p2", 0.0, 1),
        ("nan", 0.0, 0),
        ("inf", 0.0, 0),
    ] {
        let mut input = text.as_bytes().to_vec();
        input.push(0);
        ctx.cpu.write_mem(SOURCE, &input).unwrap();
        ctx.cpu.write_mem(END - 4, &[0xa5; 12]).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, SOURCE).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, END).unwrap();
        // strtod has two arguments; the other register values are irrelevant.
        ctx.cpu.write_reg(ArmReg::R2, 0).unwrap();
        ctx.cpu.write_reg(ArmReg::R3, 15).unwrap();
        let bits = expected.to_bits();
        assert_eq!(
            strtod_handler(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0R1(bits as u32, (bits >> 32) as u32),
            "{text:?}"
        );
        assert_eq!(
            ctx.cpu.read_u32_le(END).unwrap(),
            SOURCE + consumed,
            "{text:?}"
        );
        assert_eq!(ctx.cpu.read_u32_le(END - 4).unwrap(), 0xa5a5a5a5);
        assert_eq!(ctx.cpu.read_u32_le(END + 4).unwrap(), 0xa5a5a5a5);
        assert_eq!(ctx.cpu.read_mem(SOURCE, input.len() as u32).unwrap(), input);
    }
    ctx.cpu.write_mem(SOURCE, b"42.5!\0").unwrap();
    ctx.cpu.write_reg(ArmReg::R0, SOURCE).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(strtod_handler(&mut ctx).unwrap(), ret_f64(42.5));
}

#[test]
fn atof_reads_numeric_prefix_and_returns_both_double_words() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (text, expected) in [
        ("11\r\nframerate 30", 11.0f64),
        ("  -2.75 texture", -2.75),
        ("\t+.5e+2 next", 50.0),
        ("7.25D-2;", 0.0725),
        ("12e+ unfinished", 12.0),
        (". nope", 0.0),
        ("not a number", 0.0),
        ("", 0.0),
        ("-0 trailing", -0.0),
        ("1e309 trailing", f64::INFINITY),
    ] {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        ctx.cpu.write_mem(0x1100, &bytes).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, 0x1100).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 0xdead_beef).unwrap();
        let bits = expected.to_bits();
        assert_eq!(
            atof_handler(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0R1(bits as u32, (bits >> 32) as u32),
            "{text:?}"
        );
        assert_eq!(ctx.cpu.read_mem(0x1100, bytes.len() as u32).unwrap(), bytes);
    }
}

#[test]
fn sscanf_parses_several_integers_and_counts_them() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let (a, b, c) = (0x2000, 0x2004, 0x2008);
    let n = run_scanf(&mut cpu, &mut kernel, "12 -34 56", "%d %d %d", &[a, b, c]);
    assert_eq!(n, 3);
    assert_eq!(cpu.read_u32_le(a).unwrap(), 12);
    assert_eq!(cpu.read_u32_le(b).unwrap() as i32, -34);
    assert_eq!(cpu.read_u32_le(c).unwrap(), 56);
}

#[test]
fn sscanf_stops_at_the_first_mismatch_and_reports_the_partial_count() {
    // The classic caller idiom is `if (sscanf(..) != 3) error;`, so
    // the count has to reflect only what was really assigned.
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let (a, b) = (0x2000, 0x2004);
    cpu.write_mem(b, &0xdead_beefu32.to_le_bytes()).unwrap();
    let n = run_scanf(&mut cpu, &mut kernel, "7 oops", "%d %d", &[a, b]);
    assert_eq!(n, 1);
    assert_eq!(cpu.read_u32_le(a).unwrap(), 7);
    assert_eq!(
        cpu.read_u32_le(b).unwrap(),
        0xdead_beef,
        "second out must be untouched"
    );
}

#[test]
fn sscanf_reads_a_bare_float_as_four_bytes_not_eight() {
    // `%f` writing 8 bytes would clobber whatever field follows.
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let a = 0x2000;
    cpu.write_mem(a + 4, &0xa5a5_a5a5u32.to_le_bytes()).unwrap();
    let n = run_scanf(&mut cpu, &mut kernel, "1.5", "%f", &[a]);
    assert_eq!(n, 1);
    assert_eq!(f32::from_bits(cpu.read_u32_le(a).unwrap()), 1.5);
    assert_eq!(
        cpu.read_u32_le(a + 4).unwrap(),
        0xa5a5_a5a5,
        "%f must not write 8 bytes"
    );
}

#[test]
fn sscanf_reads_a_long_float_as_a_double() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let a = 0x2000;
    let n = run_scanf(&mut cpu, &mut kernel, "-2.25e2", "%lf", &[a]);
    assert_eq!(n, 1);
    let lo = cpu.read_u32_le(a).unwrap() as u64;
    let hi = cpu.read_u32_le(a + 4).unwrap() as u64;
    assert_eq!(f64::from_bits((hi << 32) | lo), -225.0);
}

#[test]
fn sscanf_reads_hex_with_and_without_the_prefix() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let (a, b) = (0x2000, 0x2004);
    let n = run_scanf(&mut cpu, &mut kernel, "0x1f ff", "%x %x", &[a, b]);
    assert_eq!(n, 2);
    assert_eq!(cpu.read_u32_le(a).unwrap(), 0x1f);
    assert_eq!(cpu.read_u32_le(b).unwrap(), 0xff);
}

#[test]
fn sscanf_copies_a_string_with_a_terminator_and_honours_width() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let a = 0x2000;
    let n = run_scanf(&mut cpu, &mut kernel, "texture_wall diffuse", "%4s", &[a]);
    assert_eq!(n, 1);
    let raw = cpu.read_mem(a, 5).unwrap();
    assert_eq!(&raw, b"text\0");
}

#[test]
fn sscanf_suppressed_fields_consume_input_without_consuming_an_argument() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let a = 0x2000;
    // Only one out-pointer is supplied even though there are two
    // conversions — the `%*d` must not eat it.
    let n = run_scanf(&mut cpu, &mut kernel, "10 20", "%*d %d", &[a]);
    assert_eq!(n, 1);
    assert_eq!(cpu.read_u32_le(a).unwrap(), 20);
}

#[test]
fn sscanf_matches_literals_and_a_scanset() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let (a, b) = (0x2000, 0x2100);
    let n = run_scanf(
        &mut cpu,
        &mut kernel,
        "id=42;name=rifle",
        "id=%d;name=%[a-z]",
        &[a, b],
    );
    assert_eq!(n, 2);
    assert_eq!(cpu.read_u32_le(a).unwrap(), 42);
    let raw = cpu.read_mem(b, 6).unwrap();
    assert_eq!(&raw, b"rifle\0");
}

#[test]
fn sscanf_returns_negative_one_when_the_input_ends_before_any_conversion() {
    // Callers distinguish this EOF case from "matched nothing".
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let a = 0x2000;
    let n = run_scanf(&mut cpu, &mut kernel, "   ", "%d", &[a]);
    assert_eq!(n, -1);
}

#[test]
fn sscanf_percent_n_reports_offset_without_counting_as_a_conversion() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let (a, b) = (0x2000, 0x2004);
    let n = run_scanf(&mut cpu, &mut kernel, "123abc", "%d%n", &[a, b]);
    assert_eq!(n, 1, "%n must not be counted");
    assert_eq!(cpu.read_u32_le(a).unwrap(), 123);
    assert_eq!(cpu.read_u32_le(b).unwrap(), 3);
}

#[test]
fn sscanf_short_modifier_writes_only_two_bytes() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let a = 0x2000;
    cpu.write_mem(a, &0u32.to_le_bytes()).unwrap();
    cpu.write_mem(a + 2, &0xbeefu16.to_le_bytes()).unwrap();
    let n = run_scanf(&mut cpu, &mut kernel, "300", "%hd", &[a]);
    assert_eq!(n, 1);
    let lo = u16::from_le_bytes(cpu.read_mem(a, 2).unwrap().try_into().unwrap());
    let hi = u16::from_le_bytes(cpu.read_mem(a + 2, 2).unwrap().try_into().unwrap());
    assert_eq!(lo, 300);
    assert_eq!(hi, 0xbeef, "%hd must not write past two bytes");
}

/// A `CallCtx` over a stub CPU with one mapped scratch page, a
/// distinct thunk per call site, and the argument registers set.
///
/// `resolve_handler` memoizes by `thunk_va` including negative
/// results, so every thunk a test builds needs its own address.
pub(super) fn thunk_at(va: u32) -> Thunk {
    let mut t = dummy_thunk();
    t.thunk_va = va;
    t
}

#[test]
fn wide_case_folding_preserves_non_ascii_and_eof() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    for (value, upper, lower) in [
        (0x61, 0x41, 0x61),
        (0x5a, 0x5a, 0x7a),
        (0, 0, 0),
        (0xe9, 0xe9, 0xe9),
        (0xffff, 0xffff, 0xffff),
        (u32::MAX, u32::MAX, u32::MAX),
    ] {
        ctx.cpu.write_reg(ArmReg::R0, value).unwrap();
        assert_eq!(
            towupper(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(upper)
        );
        ctx.cpu.write_reg(ArmReg::R0, value).unwrap();
        assert_eq!(
            towlower(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(lower)
        );
    }
}

#[test]
fn strlwr_mutates_resource_name_returns_original_pointer_and_stops_at_nul() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let input = b"UI\\Menu_01.TGA\xC9\0TAIL";
    cpu.write_mem(0x1000, input).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    assert_eq!(
        strlwr(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x1000)
    );
    assert_eq!(
        ctx.cpu.read_mem(0x1000, input.len() as u32).unwrap(),
        b"ui\\menu_01.tga\xC9\0TAIL"
    );
    // Empty string at the final mapped byte: never read past its NUL.
    ctx.cpu.write_mem(0x1fff, &[0]).unwrap();
    ctx.cpu.write_reg(ArmReg::R0, 0x1fff).unwrap();
    assert_eq!(
        strlwr(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0x1fff)
    );
}

#[test]
fn process_realloc_rolls_back_after_a_partial_copy() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let base = kernel.heap.base();
    cpu.map_region(base, 0x3000, Prot::ALL).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let p = ctx.kernel.heap.alloc(0x1800).unwrap();
    let original = vec![0x5a; 0x1800];
    ctx.cpu.write_mem(p, &original).unwrap();
    let free = ctx.kernel.heap.free_bytes();
    // The first 4 KiB copy fits, the second crosses the unmapped page.
    assert!(do_realloc(&mut ctx, p, 0x2000).is_err());
    assert_eq!(ctx.kernel.heap.free_bytes(), free);
    assert_eq!(ctx.kernel.heap.msize(p), Some(0x1800));
    assert_eq!(ctx.cpu.read_mem(p, 0x1800).unwrap(), original);
    ctx.cpu
        .map_region(base + 0x3000, 0x1000, Prot::ALL)
        .unwrap();
    ctx.cpu.write_mem(base + 0x3000, &[0xcc; 4096]).unwrap();
    let DispatchOutcome::ReturnedR0(q) = do_realloc(&mut ctx, p, 0x2000).unwrap() else {
        panic!("realloc");
    };
    assert_eq!(ctx.cpu.read_mem(q, 0x1800).unwrap(), original);
    assert_eq!(ctx.cpu.read_mem(q + 0x1800, 0x800).unwrap(), [0; 0x800]);
    assert_eq!(ctx.kernel.heap.msize(p), None);
}

#[test]
fn heap_failures_preserve_original_allocation_and_report_errors() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let p = ctx.kernel.heap.alloc(16).unwrap();
    ctx.cpu.write_mem(p, &[0x5a; 16]).unwrap();
    ctx.cpu.write_reg(ArmReg::R0, p + 1).unwrap();
    assert_eq!(
        local_free(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(p + 1)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(6)
    );
    assert_eq!(
        local_size(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.cpu.write_reg(ArmReg::R2, p + 1).unwrap();
    assert_eq!(heap_free(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
    assert_eq!(
        heap_size(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(87)
    );
    assert_eq!(
        do_realloc(&mut ctx, p + 1, 32).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        do_realloc(&mut ctx, p, 0x100000).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(8)
    );
    assert_eq!(ctx.kernel.heap.msize(p), Some(16));
    assert_eq!(ctx.cpu.read_mem(p, 16).unwrap(), vec![0x5a; 16]);
    let DispatchOutcome::ReturnedR0(new_p) = do_realloc(&mut ctx, p, 32).unwrap() else {
        panic!("realloc");
    };
    assert_ne!(new_p, 0);
    assert_eq!(ctx.kernel.heap.msize(p), None);
    assert_eq!(
        ctx.cpu.read_mem(new_p, 32).unwrap(),
        [vec![0x5a; 16], vec![0; 16]].concat()
    );
    ctx.cpu.write_reg(ArmReg::R0, new_p).unwrap();
    assert_eq!(
        local_free(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        local_free(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(new_p)
    );
}

#[test]
fn explicit_gapi_background_copy_waits_for_end_draw_and_close_resets_mode() {
    use pocket_kernel::Dispatcher;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.framebuffer.resize(2, 2);
    let base = SYNTHETIC_FRAMEBUFFER_BASE;
    cpu.map_region(base, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x10000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    kernel.fb_mapped = true;
    let mut dispatcher = crate::WinCeDispatcher::new();
    let gx = |name: &str| pocket_kernel::Thunk {
        thunk_va: 0x70000000,
        iat_va: 0,
        dll: "gx.dll".into(),
        binding: pocket_pe::ImportBinding::Name(name.into()),
        friendly_name: None,
    };
    let end = gx("?GXEndDraw@@YAHXZ");
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &end, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(kernel.display_sync.explicit_present());
    dispatcher
        .dispatch(&mut cpu, &gx("?GXBeginDraw@@YAPAXXZ"), &mut kernel)
        .unwrap();
    let before = kernel.framebuffer.frame_counter;
    cpu.write_mem(0x10000, &[0x11; 8]).unwrap();
    cpu.write_reg(ArmReg::R0, base).unwrap();
    cpu.write_reg(ArmReg::R1, 0x10000).unwrap();
    cpu.write_reg(ArmReg::R2, 8).unwrap();
    let t = dummy_thunk();
    assert_eq!(
        memcpy(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t
        })
        .unwrap(),
        DispatchOutcome::ReturnedR0(base)
    );
    assert_eq!(kernel.framebuffer.frame_counter, before);
    assert_eq!(cpu.read_mem(base, 8).unwrap(), vec![0x11; 8]);
    cpu.write_mem(base + 6, &[0x22; 2]).unwrap(); // menu overlay after the background
    while dispatcher.dispatch(&mut cpu, &end, &mut kernel).unwrap()
        != DispatchOutcome::ReturnedR0(1)
    {}
    assert_eq!(
        kernel.framebuffer.resident_cpu().unwrap().pixels,
        [vec![0x11; 6], vec![0x22; 2]].concat()
    );
    assert_eq!(kernel.framebuffer.frame_counter, before + 1);
    dispatcher
        .dispatch(&mut cpu, &gx("?GXCloseDisplay@@YAHXZ"), &mut kernel)
        .unwrap();
    assert!(!kernel.display_sync.explicit_present());
    assert!(!kernel.display_sync.drawing());
}

#[test]
fn column_gapi_bulk_copy_and_raw_escape_share_the_same_physical_layout() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.framebuffer.resize(3, 2);
    kernel.display_sync.use_columns(true);
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x1800).unwrap();
    cpu.write_mem(0x1800, &24u32.to_le_bytes()).unwrap();
    cpu.write_mem(0x1804, &0x1100u32.to_le_bytes()).unwrap();
    cpu.write_reg(ArmReg::R1, 0x20001).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        ext_escape(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(24)
    );
    assert_eq!(
        ctx.cpu.read_mem(0x1104, 12).unwrap(),
        [
            (SYNTHETIC_FRAMEBUFFER_BASE + 2).to_le_bytes(),
            4u32.to_le_bytes(),
            (-2i32).to_le_bytes()
        ]
        .concat()
    );
    ctx.kernel.display_sync.begin_draw(0);
    ctx.cpu
        .write_mem(0x1200, &[4, 0, 1, 0, 5, 0, 2, 0, 6, 0, 3, 0])
        .unwrap();
    ctx.cpu
        .write_reg(ArmReg::R0, SYNTHETIC_FRAMEBUFFER_BASE)
        .unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1200).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 12).unwrap();
    memcpy(&mut ctx).unwrap();
    assert_eq!(
        ctx.kernel.framebuffer.cpu().unwrap().pixels,
        [1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]
    );
    let before = ctx.kernel.framebuffer.frame_counter;
    memcpy(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.framebuffer.frame_counter, before);
}

#[test]
fn held_gapi_complete_transfers_obey_frame_cap() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let base = SYNTHETIC_FRAMEBUFFER_BASE;
    let source = 0x10000;
    cpu.map_region(base, 0x30000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(source, 0x30000, Prot::READ | Prot::WRITE)
        .unwrap();
    kernel.fb_mapped = true;
    kernel.display_sync.begin_draw(0);
    kernel.framebuffer.directdraw.frame_rate_limit = Some(20);
    let len = kernel.framebuffer.byte_size() as usize;
    cpu.write_reg(ArmReg::R0, base).unwrap();
    cpu.write_reg(ArmReg::R1, source).unwrap();
    cpu.write_reg(ArmReg::R2, len as u32).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    let start = std::time::Instant::now();
    let before = ctx.kernel.framebuffer.frame_counter;
    for value in 1..=4 {
        ctx.cpu.write_mem(source, &vec![value; len]).unwrap();
        while memcpy(&mut ctx).unwrap() != DispatchOutcome::ReturnedR0(base) {}
        assert_eq!(
            ctx.kernel.framebuffer.cpu().unwrap().pixels,
            vec![value; len]
        );
    }
    assert!(start.elapsed() >= std::time::Duration::from_millis(150));
    assert_eq!(ctx.kernel.framebuffer.frame_counter, before + 4);
    assert_eq!(memcpy(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(base));
    assert!(ctx.kernel.framebuffer.directdraw.pending.is_empty());
}

#[test]
fn held_gapi_full_copy_publishes_but_partial_fills_and_ddraw_stay_locked() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let base = SYNTHETIC_FRAMEBUFFER_BASE;
    let source = 0x10000;
    cpu.map_region(base, 0x30000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(source, 0x30000, Prot::READ | Prot::WRITE)
        .unwrap();
    kernel.fb_mapped = true;
    kernel.display_sync.begin_draw(0);
    kernel.guest_fb_pitch = kernel.framebuffer.stride_bytes();
    let len = kernel.framebuffer.byte_size();
    let frame: Vec<u8> = (0..len).map(|i| (i.wrapping_mul(17) >> 3) as u8).collect();
    cpu.write_mem(source, &frame).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    let before = ctx.kernel.framebuffer.frame_counter;
    for size in [len - 2, len] {
        ctx.cpu.write_reg(ArmReg::R0, base).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, source).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, size).unwrap();
        assert_eq!(memcpy(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(base));
        assert_eq!(
            ctx.kernel.framebuffer.frame_counter,
            before + u64::from(size == len)
        );
    }
    assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, frame);
    assert!(ctx.kernel.display_sync.drawing());
    memcpy(&mut ctx).unwrap(); // identical completed copy is not another frame
    assert_eq!(ctx.kernel.framebuffer.frame_counter, before + 1);
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    memset(&mut ctx).unwrap(); // clearing the held display is not a frame commit
    assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, frame);
    for padded in [false, true] {
        ctx.kernel.guest_fb_pitch =
            ctx.kernel.framebuffer.stride_bytes() + if padded { 2 } else { 0 };
        if !padded {
            ctx.kernel.framebuffer.directdraw.primary_locks.insert(base);
        }
        ctx.cpu.write_reg(ArmReg::R1, source).unwrap();
        ctx.cpu
            .write_mem(source, &vec![0x55; len as usize])
            .unwrap();
        memcpy(&mut ctx).unwrap();
        assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, frame);
        assert_eq!(ctx.kernel.framebuffer.frame_counter, before + 1);
        ctx.kernel.framebuffer.directdraw.primary_locks.clear();
    }
}

#[test]
fn unregister_class_removes_metadata_by_name_or_atom_and_rejects_live_windows() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x100000, 0x100000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    for (name, atom) in [("SampleClass", 1), ("OtherClass", 2)] {
        let name_bytes: Vec<u8> = name
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        ctx.cpu.write_mem(0x100200, &name_bytes).unwrap();
        let mut wc = [0u8; 40];
        wc[4..8].copy_from_slice(&(0x20000u32 + atom).to_le_bytes());
        wc[36..40].copy_from_slice(&0x100200u32.to_le_bytes());
        ctx.cpu.write_mem(0x100100, &wc).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, 0x100100).unwrap();
        assert_eq!(
            register_class_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(atom)
        );
        assert_eq!(
            registered_class_atom_name(ctx.kernel, atom).as_deref(),
            Some(name)
        );
    }
    ctx.kernel
        .window_classes
        .insert(0xdead0001, "SAMPLECLASS".into());
    ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x12345678).unwrap(); // ignored on CE
    assert_eq!(
        unregister_class_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1412)
    );
    assert!(registered_class_atom_name(ctx.kernel, 1).is_some());
    ctx.kernel.window_classes.clear();
    let name_bytes: Vec<u8> = "sampleclass\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    ctx.cpu.write_mem(0x100200, &name_bytes).unwrap();
    ctx.cpu.write_reg(ArmReg::R0, 0x100200).unwrap();
    assert_eq!(
        unregister_class_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(registered_class_atom_name(ctx.kernel, 1).is_none());
    assert!(!ctx
        .kernel
        .gdi
        .class_values
        .keys()
        .any(|(name, _)| name == "sampleclass"));
    ctx.cpu.write_reg(ArmReg::R0, 2).unwrap();
    assert_eq!(
        unregister_class_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.kernel.wnd_proc, 0);
    assert_eq!(
        unregister_class_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        get_last_error(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1411)
    );
}

#[test]
fn packed_gapi_copies_accumulate_before_publication() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.framebuffer.resize(4, 3);
    let thunk = dummy_thunk();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(0x1000, &[0xab; 8]).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    crate::gx::ensure_fb_mapped(&mut ctx).unwrap();
    let before = ctx.kernel.framebuffer.frame_counter;
    for row in 0..3 {
        ctx.cpu
            .write_reg(ArmReg::R0, SYNTHETIC_FRAMEBUFFER_BASE + row * 8)
            .unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, 8).unwrap();
        memcpy(&mut ctx).unwrap();
        assert_eq!(ctx.kernel.framebuffer.frame_counter, before);
        assert_eq!(
            &ctx.kernel.framebuffer.cpu().unwrap().pixels[row as usize * 8..(row as usize + 1) * 8],
            &[0xab; 8]
        );
    }
    assert!(ctx.kernel.display_sync.pending_copy());
    assert_eq!(ctx.kernel.display_sync.direct_frames(), 0);
    assert_eq!(ctx.kernel.framebuffer.presentation_stats.completed(), 0);
    // A game may leave an explicit GX phase and subsequently write through
    // its retained pointer. Preserve that phase's established fallback;
    // the coalesced path is only for writers without explicit presentation.
    ctx.kernel.display_sync.publish_draw();
    ctx.cpu.write_mem(0x1000, &[0xcd; 8]).unwrap();
    ctx.cpu
        .write_reg(ArmReg::R0, SYNTHETIC_FRAMEBUFFER_BASE)
        .unwrap();
    memcpy(&mut ctx).unwrap();
    assert!(ctx.kernel.framebuffer.frame_counter > before);
    assert!(!ctx.kernel.display_sync.pending_copy());
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[..8],
        &[0xcd; 8]
    );
    // Restore starts without polling history. The first row uses the full
    // synchronization fallback, but cannot claim a completed-frame lease.
    ctx.kernel.display_sync.reset_display();
    ctx.kernel.gx_readback_scratch.clear();
    ctx.cpu.write_mem(0x1000, &[0xef; 8]).unwrap();
    memcpy(&mut ctx).unwrap();
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[..8],
        &[0xef; 8]
    );
    assert_eq!(ctx.kernel.gx_readback_scratch.len(), 24);
    assert_eq!(ctx.kernel.display_sync.direct_frames(), 0);
}
#[test]
fn locked_scanlines_do_not_publish_partial_frames() {
    for gapi in [false, true] {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let t = dummy_thunk();
        let base = SYNTHETIC_FRAMEBUFFER_BASE;
        cpu.map_region(base, 0x30000, Prot::READ | Prot::WRITE)
            .unwrap();
        let before = kernel.framebuffer.frame_counter;
        if gapi {
            kernel.display_sync.begin_draw(0);
        } else {
            kernel.framebuffer.directdraw.primary_locks.insert(base);
        }
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        };
        for row in 0..3 {
            let dst = base + row * ctx.kernel.framebuffer.stride_bytes();
            ctx.cpu.write_mem(dst, &[0xff, 0xff]).unwrap();
            sync_direct_framebuffer_write(&mut ctx, dst, 2).unwrap();
            assert_eq!(ctx.kernel.framebuffer.frame_counter, before);
            assert_eq!(ctx.kernel.display_sync.direct_frames(), 0);
        }
        ctx.kernel.display_sync.end_draw();
        ctx.kernel.framebuffer.directdraw.primary_locks.clear();
        sync_direct_framebuffer_write(&mut ctx, base, 2).unwrap();
        assert_eq!(ctx.kernel.framebuffer.frame_counter, before + 1);
        // Publishing a changed pixel after unlocking is not an atomic
        // full-frame transfer and must not enable scanout-poll backoff.
        assert_eq!(ctx.kernel.display_sync.direct_frames(), 0);
    }
}

#[test]
fn empty_classic_get_message_preserves_the_continuation_across_snapshot() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.set_classic_windows(true);
    kernel.pending_startup.clear();
    kernel.pending_create = None;
    cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };

    assert_eq!(
        get_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    let snapshot = ctx.kernel.capture_schedule();
    ctx.kernel.wait_retry_delay = None;
    snapshot.restore(ctx.kernel).unwrap();
    assert_eq!(
        ctx.kernel.wait_retry_delay.take(),
        Some(std::time::Duration::from_millis(8))
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x2000);

    ctx.kernel
        .posted_messages
        .push_back((FAKE_HWND, 0x400, 1, 2));
    assert_eq!(
        get_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.cpu.read_u32_le(0x2004).unwrap(), 0x400);
    assert!(ctx.kernel.wait_retry_delay.is_none());
}

#[test]
fn classic_message_wait_caps_idle_retry_and_honors_gui_deadlines() {
    let mut kernel = fresh_kernel();
    let now = 42_000;
    let millis = |kernel: &KernelState| classic_message_retry_delay(kernel, now).as_millis();

    assert_eq!(millis(&kernel), 8);
    kernel.timers.insert((1, 0x1234, 1), (10, now + 1, 0));
    kernel.timers.insert((0, 0x1234, 1), (10, now + 3, 0));
    assert_eq!(millis(&kernel), 3);

    kernel
        .wait_deadlines
        .insert((1, 0x70000000, 0x20500), now + 2);
    assert_eq!(millis(&kernel), 2);
    kernel.wait_deadlines.clear();
    kernel.timers.insert((0, 0x1234, 1), (10, now, 0));
    assert_eq!(millis(&kernel), 0);
}

#[test]
fn main_display_wait_defers_retry_to_the_run_loop() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, 0xdeaddd01).unwrap();
    cpu.write_reg(ArmReg::R1, 1).unwrap();
    cpu.write_reg(ArmReg::Sp, 0x20500).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);

    assert_eq!(
        wait_display_until(&mut ctx, deadline).unwrap(),
        Some(DispatchOutcome::JumpTo(thunk.thunk_va)),
    );
    assert_eq!(
        ctx.kernel.wait_retry_delay.take(),
        Some(std::time::Duration::from_millis(1)),
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0xdeaddd01);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 1);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x20500);

    assert_eq!(
        wait_display_until(&mut ctx, std::time::Instant::now()).unwrap(),
        None,
    );
    assert!(ctx.kernel.wait_retry_delay.is_none());
}

#[test]
fn display_wait_parks_workers_and_wakes_without_losing_call_arguments() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut thread = GuestThread::new(
        0x10000, 0, 0x20000, 0x1000, 0x30000, 0x40000, 0xdead7c00, [0; 17],
    );
    thread.started = true;
    kernel.threads.push(thread);
    kernel.current_thread = 1;
    cpu.write_reg(ArmReg::R0, 0xdeaddd01).unwrap();
    cpu.write_reg(ArmReg::R1, 1).unwrap();
    cpu.write_reg(ArmReg::Sp, 0x20500).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    assert!(wait_display_until(&mut ctx, deadline).unwrap().is_some());
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(ctx.kernel.threads[0].worker_regs[0], 0xdeaddd01);
    assert_eq!(ctx.kernel.threads[0].worker_regs[1], 1);
    assert!(resume_worker_reenter(&mut ctx).unwrap().is_none());
    ctx.kernel.threads[0].sleep_until_ms = 0;
    ctx.kernel
        .wait_deadlines
        .insert((1, t.thunk_va, 0x20500), 0);
    assert_eq!(
        resume_worker_reenter(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(t.thunk_va))
    );
    assert_eq!(ctx.kernel.current_thread, 1);
    assert_eq!(
        wait_display_until(&mut ctx, std::time::Instant::now()).unwrap(),
        None
    );
    assert!(ctx.kernel.wait_deadlines.is_empty());
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0xdeaddd01);
}

#[test]
fn empty_readiness_peek_returns_before_handoff_but_repeated_peeks_still_schedule_workers() {
    for mode in [0u32, 1, 2] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        kernel.synthetic_message_budget = 0;
        kernel.pending_startup.clear();
        kernel.pending_message = None;
        kernel.pending_create = None;
        kernel.posted_messages.clear();
        kernel.timers.clear();
        kernel.synthetic_paint_next_ms = u64::MAX;
        let mut thread = GuestThread::new(
            0x6100, 0, 0x4000, 0x1000, 0x30000, 0x40000, 0xdead7c00, [0; 17],
        );
        thread.started = true;
        thread.worker_saved = true;
        thread.worker_regs[15] = 0x6100;
        kernel.threads.push(thread);
        let thunk = dummy_thunk();
        let poll = |cpu: &mut StubCpu, kernel: &mut KernelState| {
            for (reg, value) in [
                (ArmReg::R0, 0x2000),
                (ArmReg::R1, 0),
                (ArmReg::R2, 0),
                (ArmReg::R3, 0),
                (ArmReg::Sp, 0x3000),
                (ArmReg::Lr, 0x6300),
            ] {
                cpu.write_reg(reg, value).unwrap();
            }
            cpu.write_mem(0x3000, &mode.to_le_bytes()).unwrap();
            let mut ctx = CallCtx {
                cpu,
                kernel,
                thunk: &thunk,
            };
            peek_message_w(&mut ctx).unwrap()
        };
        let first = poll(&mut cpu, &mut kernel);
        if mode == 1 {
            assert_eq!(first, DispatchOutcome::JumpTo(0x6100));
        } else {
            assert_eq!(first, DispatchOutcome::ReturnedR0(0));
            assert_eq!(kernel.current_thread, 0);
            let second = poll(&mut cpu, &mut kernel);
            if mode == 0 {
                assert_eq!(second, DispatchOutcome::JumpTo(0x6100));
                assert_eq!(kernel.threads[0].saved_regs[0], 0);
                assert_eq!(kernel.threads[0].saved_regs[15], 0x6300);
            } else {
                assert_eq!(second, DispatchOutcome::ReturnedR0(0));
                assert_eq!(kernel.current_thread, 0);
            }
        }
    }
}

#[test]
fn scheduler_honours_worker_sleep_without_blocking_ready_workers() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    for index in 0..2u32 {
        let entry = 0x10000 + index * 0x100;
        let mut thread = GuestThread::new(
            entry,
            0,
            0x20000,
            0x1000,
            0x30000,
            0x40000,
            0xdead7c00 + index,
            [0; 17],
        );
        thread.started = true;
        thread.worker_saved = true;
        thread.worker_regs[15] = entry;
        kernel.threads.push(thread);
    }
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    assert!(resume_worker(&mut ctx, 0).unwrap().is_some());
    assert_eq!(ctx.kernel.current_thread, 1);
    ctx.cpu.write_reg(ArmReg::Lr, 0x10040).unwrap();
    ctx.cpu.write_reg(ArmReg::R0, 60000).unwrap();
    assert_eq!(sleep(&mut ctx).unwrap(), DispatchOutcome::JumpTo(0x10100));
    assert!(ctx.kernel.threads[0].sleep_until_ms > monotonic_ms());
    assert_eq!(ctx.kernel.threads[0].worker_regs[15], 0x10040);
    assert_eq!(ctx.kernel.current_thread, 2);
    ctx.cpu.write_reg(ArmReg::Lr, 0x10140).unwrap();
    assert!(park_worker(&mut ctx, 0).unwrap().is_some());
    ctx.kernel.threads[1].finished = true;
    assert!(resume_worker(&mut ctx, 0).unwrap().is_none());
    assert!(resume_worker_reenter(&mut ctx).unwrap().is_none());
    // Simulate expiry without waiting in the test.
    ctx.kernel.threads[0].sleep_until_ms = 0;
    assert_eq!(
        resume_worker(&mut ctx, 0).unwrap(),
        Some(DispatchOutcome::JumpTo(0x10040))
    );
}

#[test]
fn dialog_callbacks_follow_their_thread_across_audio_preemption() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let outer = GuestCallFrame {
        args: [1, 2, 3, 4],
        lr: 0x11000,
        sp: 0x20000,
    };
    let nested = GuestCallFrame {
        args: [5, 6, 7, 8],
        lr: 0x12000,
        sp: 0x1ff00,
    };
    kernel.dialog_callbacks.frame = Some(nested);
    kernel.dialog_callbacks.hwnd = 42;
    kernel.dialog_callbacks.stack.push((outer, 41));
    kernel
        .dialog_callbacks
        .defaults
        .push((0, thunk.thunk_va, outer));
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    switch_guest_fp(&mut ctx, 1).unwrap();
    ctx.kernel.current_thread = 1;
    assert!(ctx.kernel.dialog_callbacks.frame.is_none());
    assert!(ctx.kernel.dialog_callbacks.stack.is_empty());
    assert!(ctx.kernel.dialog_callbacks.defaults.is_empty());
    ctx.kernel.dialog_callbacks.frame = Some(outer);
    ctx.kernel.dialog_callbacks.hwnd = 99;
    switch_guest_fp(&mut ctx, 0).unwrap();
    ctx.kernel.current_thread = 0;
    assert_eq!(ctx.kernel.dialog_callbacks.frame.unwrap().sp, nested.sp);
    assert_eq!(ctx.kernel.dialog_callbacks.hwnd, 42);
    assert_eq!(ctx.kernel.dialog_callbacks.stack[0].1, 41);
    assert_eq!(ctx.kernel.dialog_callbacks.defaults[0].0, 0);
    // Completing the main callback cannot consume the worker's frame.
    ctx.kernel.dialog_callbacks.frame = None;
    switch_guest_fp(&mut ctx, 1).unwrap();
    ctx.kernel.current_thread = 1;
    assert_eq!(ctx.kernel.dialog_callbacks.frame.unwrap().sp, outer.sp);
    assert_eq!(ctx.kernel.dialog_callbacks.hwnd, 99);
    assert!(ctx.kernel.dialog_callbacks.defaults.is_empty());
}

#[test]
fn injected_mouse_respects_absolute_relative_motion_and_button_edges() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(0x40000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x40000).unwrap();
    cpu.write_mem(0x40000, &0u32.to_le_bytes()).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 0x8003).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 65535).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 65535).unwrap();
    mouse_event(&mut ctx).unwrap();
    let x = (ctx.kernel.framebuffer.width - 1) as u16;
    let y = (ctx.kernel.framebuffer.height - 1) as u16;
    assert_eq!(
        ctx.kernel.pending_input.pop_front(),
        Some(InputEvent::PointerMove { x, y })
    );
    assert_eq!(
        ctx.kernel.pending_input.pop_front(),
        Some(InputEvent::PointerDown { x, y })
    );
    ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, (-10i32) as u32).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, (-20i32) as u32).unwrap();
    mouse_event(&mut ctx).unwrap();
    assert_eq!(
        ctx.kernel.controls.cursor_position,
        (i32::from(x) - 10, i32::from(y) - 20)
    );
    ctx.cpu.write_reg(ArmReg::R0, 4).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 0).unwrap();
    mouse_event(&mut ctx).unwrap();
    assert_eq!(
        ctx.kernel.pending_input.back(),
        Some(&InputEvent::PointerUp {
            x: x - 10,
            y: y - 20
        })
    );
    ctx.cpu.write_reg(ArmReg::R0, 8 | 32 | 0x800).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 120).unwrap();
    mouse_event(&mut ctx).unwrap();
    while let Some(event) = ctx.kernel.pending_input.pop_front() {
        update_key_state(&mut ctx, event);
        if let InputEvent::MouseMessage { message: 0x20a, .. } = event {
            let (_, message, wp, _) = addressed_input(ctx.kernel, event).unwrap();
            assert_eq!(message, 0x20a);
            assert_eq!(wp >> 16, 120);
            assert_eq!(wp & 0x12, 0x12);
        }
    }
    assert!(ctx.kernel.pressed_keys[2] && ctx.kernel.pressed_keys[4]);
}
#[test]
fn wave_id_validates_handle_and_output_without_touching_failures() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(0x40000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(0x40000, &99u32.to_le_bytes()).unwrap();
    kernel.wave_out.devices.insert(
        0xdead4100,
        pocket_kernel::WaveOutDevice {
            callback_kind: pocket_kernel::WaveCallbackKind::None,
            callback_target: 0,
            instance: 0,
            owner_thread: 0,
            format: Default::default(),
            paused: false,
        },
    );
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 0xdead4100).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x40000).unwrap();
    assert_eq!(
        wave_out_get_id(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_mem(0x40000, 4).unwrap(), 0u32.to_le_bytes());
    ctx.cpu.write_mem(0x40000, &99u32.to_le_bytes()).unwrap();
    ctx.kernel.wave_out.devices.clear();
    assert_eq!(
        wave_out_get_id(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(5)
    );
    assert_eq!(ctx.cpu.read_mem(0x40000, 4).unwrap(), 99u32.to_le_bytes());
}

#[test]
fn indexed_dib_cache_is_bit_exact_for_all_rgb565_colours_and_palette_changes() {
    let mut bitmap = pocket_kernel::gdi::Bitmap::new(256, 256);
    bitmap.bpp = 8;
    bitmap.dib_row_stride = 260;
    bitmap.dib_bottom_up = true;
    bitmap.dib_palette = (0..256).map(|i| ((i * 257) ^ 0x3947) as u16).collect();
    bitmap.dib_palette[0] = 0;
    bitmap.dib_palette[2] = 0;
    bitmap.pixels = (0..65536u32)
        .flat_map(|p| (p as u16).to_le_bytes())
        .collect();
    let reference = |bitmap: &pocket_kernel::gdi::Bitmap| {
        let mut output = vec![0xa5; bitmap.dib_row_stride as usize * bitmap.height as usize];
        for y in 0..bitmap.height {
            for x in 0..bitmap.width {
                let off = ((y * bitmap.width + x) * 2) as usize;
                let (r, g, b) = rgb565_to_888(u16::from_le_bytes([
                    bitmap.pixels[off],
                    bitmap.pixels[off + 1],
                ]));
                let index = bitmap
                    .dib_palette
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, p)| {
                        let (pr, pg, pb) = rgb565_to_888(**p);
                        let dr = pr.abs_diff(r) as u32;
                        let dg = pg.abs_diff(g) as u32;
                        let db = pb.abs_diff(b) as u32;
                        dr * dr + dg * dg + db * db
                    })
                    .unwrap()
                    .0 as u8;
                let row = if bitmap.dib_bottom_up {
                    bitmap.height - 1 - y
                } else {
                    y
                };
                output[(row * bitmap.dib_row_stride + x) as usize] = index;
            }
        }
        output
    };
    let expected = reference(&bitmap);
    let mut actual = vec![0xa5; expected.len()];
    encode_pixels_to_dib(&bitmap, &mut actual);
    assert_eq!(actual, expected);
    assert_eq!(
        actual[255 * 260],
        0,
        "duplicate exact colours use the first index"
    );
    bitmap.width = 16;
    bitmap.height = 1;
    bitmap.dib_row_stride = 20;
    bitmap.dib_bottom_up = false;
    bitmap.pixels.truncate(32);
    bitmap.dib_palette.reverse();
    let expected = reference(&bitmap);
    let mut actual = vec![0xa5; expected.len()];
    encode_pixels_to_dib(&bitmap, &mut actual);
    assert_eq!(actual, expected);
}

#[test]
fn control_fp_rounding_masks_and_thread_isolation() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_fpscr(0x11).unwrap(); // preserve accumulated exception flags
    for (crt, arm) in [(0x100u32, 2u32), (0x200, 1), (0x300, 3), (0, 0)] {
        ctx.cpu.write_reg(ArmReg::R0, crt).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, FP_ROUND_MASK).unwrap();
        assert_eq!(
            control_fp(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(FP_EXCEPTION_MASK | crt)
        );
        assert_eq!((ctx.cpu.read_fpscr().unwrap() >> 22) & 3, arm);
        assert_eq!(ctx.cpu.read_fpscr().unwrap() & 0x1f, 0x11);
    }
    ctx.cpu.write_reg(ArmReg::R0, 0x300).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x300).unwrap();
    control_fp(&mut ctx).unwrap();
    switch_guest_fp(&mut ctx, 1).unwrap();
    ctx.kernel.current_thread = 1;
    assert_eq!(ctx.cpu.read_fpscr().unwrap(), 0);
    ctx.cpu.write_reg(ArmReg::R0, 0x200).unwrap();
    control_fp(&mut ctx).unwrap();
    switch_guest_fp(&mut ctx, 0).unwrap();
    ctx.kernel.current_thread = 0;
    assert_eq!(
        crt_fp_word(ctx.cpu.read_fpscr().unwrap()) & FP_ROUND_MASK,
        0x300
    );
    // A query does not mutate state; DENORMAL exception cannot be unmasked
    // by _controlfp, and ARM ignores x87 precision-control requests.
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    assert_eq!(
        control_fp(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(FP_EXCEPTION_MASK | 0x300)
    );
    ctx.cpu.write_reg(ArmReg::R1, 0xb0000).unwrap();
    control_fp(&mut ctx).unwrap();
    assert_eq!(ctx.cpu.read_fpscr().unwrap() & (1 << 15), 0);
}

#[test]
fn timer_period_requests_are_balanced_and_report_capabilities() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for period in [0u32, 65536, u32::MAX] {
        ctx.cpu.write_reg(ArmReg::R0, period).unwrap();
        assert_eq!(
            time_begin_period(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(TIMERR_NOCANDO)
        );
    }
    for period in [1u32, 1, 10] {
        ctx.cpu.write_reg(ArmReg::R0, period).unwrap();
        assert_eq!(
            time_begin_period(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
    }
    assert_eq!(timer_poll_interval(ctx.kernel), 1);
    ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
    time_end_period(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.timer_period_requests[&1], 1);
    time_end_period(&mut ctx).unwrap();
    assert_eq!(timer_poll_interval(ctx.kernel), 2);
    assert_eq!(
        time_end_period(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(TIMERR_NOCANDO)
    );
    ctx.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 8).unwrap();
    assert_eq!(
        time_get_dev_caps(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        ctx.cpu.read_mem(0x1000, 8).unwrap(),
        [1u32.to_le_bytes(), 65535u32.to_le_bytes()].concat()
    );
}

#[test]
fn scheduler_critical_section_blocks_contenders_not_unrelated_workers() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000100);
    let mut worker = GuestThread::new(0x10200, 0, 0x9000, 0x1000, 0x10300, 0, 0xdead7c00, [0; 17]);
    worker.started = true;
    worker.worker_saved = true;
    worker.worker_regs[13] = 0x8800;
    worker.worker_regs[14] = 0x10300;
    worker.worker_regs[15] = worker.entry;
    kernel.threads.push(worker);
    let key = 0x123400;
    let other = 0x123500;
    cpu.write_reg(ArmReg::R0, key).unwrap();
    cpu.write_reg(ArmReg::R1, 0x87654321).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    initialize_critical_section(&mut ctx).unwrap();
    assert_eq!(
        try_enter_critical_section(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        try_enter_critical_section(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    ctx.kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        wake_due_worker(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(0x10200))
    );
    assert_eq!(ctx.kernel.critical_sections[&key], (0, 2));
    ctx.cpu.write_reg(ArmReg::R0, key).unwrap();
    assert_eq!(
        try_enter_critical_section(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.current_thread, 1);
    assert_eq!(ctx.kernel.critical_sections[&key], (0, 2));
    assert!(ctx.kernel.threads[0].parked_wait_handles.is_empty());
    // The independent worker may own a different critical section.
    ctx.cpu.write_reg(ArmReg::R0, other).unwrap();
    assert_eq!(
        enter_critical_section(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.critical_sections[&other], (1, 1));
    leave_critical_section(&mut ctx).unwrap();
    // Attempting the actual main-owned lock must still park and retry.
    ctx.cpu.write_reg(ArmReg::R0, key).unwrap();
    assert!(matches!(
        enter_critical_section(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(_)
    ));
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(ctx.kernel.threads[0].parked_wait_handles, [key]);
    assert_eq!(ctx.kernel.threads[0].worker_regs[0], key);
    assert_eq!(ctx.kernel.threads[0].worker_regs[15], thunk.thunk_va);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), key);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x87654321);
    // One recursive release is insufficient to wake the contender.
    leave_critical_section(&mut ctx).unwrap();
    ctx.kernel.worker_preempt_after_ms = 0;
    assert_eq!(wake_due_worker(&mut ctx).unwrap(), None);
    assert_eq!(ctx.kernel.critical_sections[&key], (0, 1));
    leave_critical_section(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.critical_sections[&key], (1, 0));
    assert_eq!(
        try_enter_critical_section(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.kernel.threads[0].sleep_until_ms = 0;
    ctx.kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        wake_due_worker(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(thunk.thunk_va))
    );
    assert_eq!(
        enter_critical_section(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.critical_sections[&key], (1, 1));
}

#[test]
fn main_sleep_honours_duration_without_extending_deadline_on_retry() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    cpu.write_reg(ArmReg::R0, 50).unwrap();
    cpu.write_reg(ArmReg::R1, 0x12345678).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    let start = std::time::Instant::now();
    assert_eq!(
        sleep(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(t.thunk_va)
    );
    let key = (0, t.thunk_va, ctx.cpu.read_reg(ArmReg::Sp).unwrap());
    let deadline = ctx.kernel.wait_deadlines[&key];
    loop {
        match sleep(&mut ctx).unwrap() {
            DispatchOutcome::JumpTo(pc) => {
                assert_eq!(pc, t.thunk_va);
                assert_eq!(ctx.kernel.wait_deadlines[&key], deadline);
                assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 50);
                assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x12345678);
                assert!(start.elapsed() < std::time::Duration::from_secs(2));
            }
            DispatchOutcome::ReturnedR0(0) => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(start.elapsed() >= std::time::Duration::from_millis(49));
    assert!(ctx.kernel.wait_deadlines.is_empty());
    // A new call at the same thunk/SP starts a new sleep, not an expired one.
    assert_eq!(
        sleep(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(t.thunk_va)
    );
    assert!(ctx.kernel.wait_deadlines[&key] > deadline);
    ctx.kernel.wait_deadlines.insert(key, monotonic_ms());
    assert_eq!(sleep(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
    assert!(ctx.kernel.wait_deadlines.is_empty());
}

#[test]
fn retained_gapi_worker_sleep_preserves_deadline_without_leaking_continuation() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(
        SYNTHETIC_FRAMEBUFFER_BASE,
        0x26000,
        Prot::READ | Prot::WRITE,
    )
    .unwrap();
    kernel.fb_mapped = true;
    kernel.display_sync.begin_draw(1);
    kernel.current_thread = 1;
    kernel.framebuffer.directdraw.frame_rate_limit = Some(60);
    let mut worker = GuestThread::new(
        0x10000, 0, 0x20000, 0x1000, 0x30000, 0x40000, 0xdead7c00, [0; 17],
    );
    worker.started = true;
    kernel.threads.push(worker);
    let deadline = monotonic_ms() + 5000;
    let key = (1, thunk.thunk_va, 0);
    kernel.wait_deadlines.insert(key, deadline);
    cpu.write_reg(ArmReg::R0, 60000).unwrap();
    sleep(&mut CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    })
    .unwrap();
    assert_eq!(kernel.threads[0].sleep_until_ms, deadline);
    assert!(!kernel.wait_deadlines.contains_key(&key));
}

#[test]
fn main_sleep_yields_to_worker_and_reenters_with_original_duration() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut worker = GuestThread::new(
        0x10000, 0, 0x20000, 0x1000, 0x30000, 0x40000, 0xdead7c00, [0; 17],
    );
    worker.started = true;
    worker.worker_saved = true;
    worker.worker_regs[15] = 0x10000;
    kernel.threads.push(worker);
    cpu.write_reg(ArmReg::R0, 60000).unwrap();
    cpu.write_reg(ArmReg::R1, 0xabcdef01).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x40100).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    assert_eq!(sleep(&mut ctx).unwrap(), DispatchOutcome::JumpTo(0x10000));
    assert_eq!(ctx.kernel.current_thread, 1);
    let key = (0, t.thunk_va, 0);
    let deadline = ctx.kernel.wait_deadlines[&key];
    assert_eq!(ctx.kernel.threads[0].saved_regs[0], 60000);
    assert_eq!(ctx.kernel.threads[0].saved_regs[15], t.thunk_va);
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    ctx.cpu.write_reg(ArmReg::Lr, 0x10040).unwrap();
    assert_eq!(
        sleep(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(t.thunk_va)
    );
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 60000);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0xabcdef01);
    assert_eq!(ctx.kernel.wait_deadlines[&key], deadline);
    ctx.kernel.threads[0].finished = true;
    ctx.kernel.wait_deadlines.insert(key, monotonic_ms());
    assert_eq!(sleep(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
    assert!(ctx.kernel.wait_deadlines.is_empty());
}

#[test]
fn main_sleep_zero_yields_without_deadline_and_infinite_stays_pending() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    assert_eq!(sleep(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
    assert!(ctx.kernel.wait_deadlines.is_empty());
    ctx.cpu.write_reg(ArmReg::R0, u32::MAX).unwrap();
    for _ in 0..2 {
        assert_eq!(
            sleep(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(t.thunk_va)
        );
        assert_eq!(ctx.kernel.wait_deadlines[&(0, t.thunk_va, 0)], u64::MAX);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), u32::MAX);
    }
}
#[test]
fn scheduler_sleep_round_is_bounded_and_preserves_main_reentry() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = thunk_at(0x70000100);
    for index in 0..4u32 {
        let entry = 0x10000 + index * 0x100;
        let mut thread = GuestThread::new(
            entry,
            0,
            0x20000,
            0x1000,
            0x30000,
            0x40000,
            0xdead7c00 + index,
            [0; 17],
        );
        thread.started = true;
        thread.worker_saved = true;
        thread.worker_regs[15] = entry;
        kernel.threads.push(thread);
    }
    kernel.threads[2].sleep_until_ms = u64::MAX;
    kernel.threads[3].parked_in_pump = true;
    cpu.write_reg(ArmReg::R0, 0xdead1234).unwrap();
    cpu.write_reg(ArmReg::R4, 0x87654321).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x40100).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert!(resume_worker_reenter(&mut ctx).unwrap().is_some());
    let main = ctx.kernel.threads[0].saved_regs;
    ctx.cpu.write_reg(ArmReg::Lr, 0x10040).unwrap();
    assert!(park_worker(&mut ctx, 0).unwrap().is_some());
    assert_eq!(
        resume_ready_worker_after_sleep(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(0x10100))
    );
    assert_eq!(ctx.kernel.threads[1].saved_regs, main);
    ctx.cpu.write_reg(ArmReg::Lr, 0x10140).unwrap();
    assert!(park_worker(&mut ctx, 0).unwrap().is_some());
    // Both ready workers are now saved again, but neither gets a second
    // turn until main runs. The sleeping and blocked workers remain parked.
    assert_eq!(resume_ready_worker_after_sleep(&mut ctx).unwrap(), None);
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(read_guest_regs(ctx.cpu).unwrap(), main);
    assert_eq!(main[15], thunk.thunk_va);
    assert_eq!(main[0], 0xdead1234);
    assert_eq!(main[4], 0x87654321);
}

#[test]
fn scheduler_rotates_ready_workers_across_both_handoff_paths() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    for index in 0..5u32 {
        let entry = 0x10000 + index * 0x100;
        let mut thread = GuestThread::new(
            entry,
            0,
            0x20000,
            0x1000,
            0x30000,
            0x40000,
            0xdead7c00 + index,
            [0; 17],
        );
        thread.started = true;
        thread.worker_saved = true;
        thread.worker_regs[15] = entry;
        kernel.threads.push(thread);
    }
    kernel.threads[0].parked_in_pump = true;
    kernel.threads[0].parked_wait_handles.push(0xdeadffff); // unsignalled
    kernel.threads[2].started = false;
    kernel.threads[4].finished = true;
    for (step, expected) in [2usize, 4, 2, 4].into_iter().enumerate() {
        cpu.write_reg(ArmReg::Lr, 0x40000).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        };
        let outcome = if step % 2 == 0 {
            resume_worker(&mut ctx, 123)
        } else {
            resume_worker_reenter(&mut ctx)
        }
        .unwrap();
        assert_eq!(ctx.kernel.current_thread, expected);
        let entry = 0x10000 + (expected as u32 - 1) * 0x100;
        let resume_pc = if step < 2 { entry } else { entry + 0x40 };
        assert_eq!(outcome, Some(DispatchOutcome::JumpTo(resume_pc)));
        // StubCpu does not execute guest instructions. Simulate the LR
        // set by the worker's BL Sleep before parking its context.
        ctx.cpu.write_reg(ArmReg::Lr, entry + 0x40).unwrap();
        assert!(park_worker(&mut ctx, 0).unwrap().is_some());
        assert_eq!(ctx.kernel.current_thread, 0);
    }
    // A newly runnable worker is included when the rotation wraps.
    kernel.threads[0].parked_in_pump = false;
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    assert!(resume_worker(&mut ctx, 0).unwrap().is_some());
    assert_eq!(ctx.kernel.current_thread, 1);
}

/// `CreateThread` without `CREATE_SUSPENDED` must still return to
/// the creator rather than entering the new thread's entry point.
///
/// On the device the creator keeps its timeslice and finishes
/// initialising the object the new thread is about to read. Toy
/// Golf's audio thread dereferences the mixer its creator has not
/// stored yet, so entering immediately faulted on a NULL
/// `[r5,#0x38]`. Reverting the park-always path fails this.
#[test]
fn create_thread_returns_to_its_creator_instead_of_entering_the_thread() {
    const ENTRY: u32 = 0x0009_d000;
    const PARAM: u32 = 0xFEED_0001;
    const CALLER: u32 = 0x0006_1234;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    cpu.write_reg(ArmReg::R1, 0x4000).unwrap();
    cpu.write_reg(ArmReg::R2, ENTRY).unwrap();
    cpu.write_reg(ArmReg::R3, PARAM).unwrap();
    cpu.write_reg(ArmReg::Lr, CALLER).unwrap();
    // Argument 4 (the creation flags) is passed on the stack.
    cpu.map_region(0x6000_0000 - 0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let sp = 0x6000_0000u32 - 0x100;
    cpu.write_reg(ArmReg::Sp, sp).unwrap();
    cpu.write_mem(sp, &0u32.to_le_bytes()).unwrap();

    let t = thunk_at(0x7000_0100);
    let outcome = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        create_thread(&mut c).unwrap()
    };

    // The creator gets a handle back and keeps running: no JumpTo
    // into the thread body.
    let handle = match outcome {
        DispatchOutcome::ReturnedR0(h) => h,
        other => panic!("CreateThread must return to its creator, got {other:?}"),
    };
    assert_ne!(handle, 0, "a valid entry point must produce a handle");

    let thread = kernel
        .threads
        .last()
        .expect("the thread object has to exist");
    assert_eq!(thread.handle, handle);
    // Parked at its entry point with the parameter in R0, eligible
    // to run at the creator's next blocking call.
    assert!(thread.worker_saved, "the thread must be parked, not live");
    assert!(thread.started, "a non-suspended thread is runnable");
    assert_eq!(thread.worker_regs[15], ENTRY);
    assert_eq!(thread.worker_regs[0], PARAM);
    assert_eq!(kernel.current_thread, 0, "the creator still owns the CPU");
}

/// `CREATE_SUSPENDED` differs only in whether the parked thread is
/// eligible to run before `ResumeThread`.
#[test]
fn a_suspended_thread_is_parked_but_not_yet_runnable() {
    const ENTRY: u32 = 0x0009_e000;
    const CREATE_SUSPENDED: u32 = 0x4;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.write_reg(ArmReg::R2, ENTRY).unwrap();
    cpu.write_reg(ArmReg::R4, CREATE_SUSPENDED).unwrap();
    // Argument 4 is the creation flags; the stub reads it off the
    // stack, so place it there too.
    cpu.map_region(0x6000_0000 - 0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let sp = 0x6000_0000u32 - 0x100;
    cpu.write_reg(ArmReg::Sp, sp).unwrap();
    cpu.write_mem(sp, &CREATE_SUSPENDED.to_le_bytes()).unwrap();

    let t = thunk_at(0x7000_0120);
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    create_thread(&mut c).unwrap();

    let thread = kernel.threads.last().unwrap();
    assert_eq!(thread.suspend_count, 1);
    assert!(thread.worker_saved);
    assert_eq!(thread.worker_regs[15], ENTRY);
    assert!(
        !thread.started,
        "CREATE_SUSPENDED must wait for ResumeThread"
    );
}

/// `CALLBACK_EVENT` means the driver sets an event every time a
/// buffer drains, and that event is the only back-pressure the
/// guest's mixer thread has.
///
/// Toy Golf's thread waits on it and refills whatever is done.
/// Treating the callback as a no-op made the wait fall through, so
/// the thread refilled as fast as the CPU allowed, never yielded,
/// and the main thread never drew another frame.
#[test]
fn a_drained_buffer_signals_its_callback_event() {
    const HDR: u32 = 0x1000;
    const EVENT: u32 = 0xDEAD_E001;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(HDR + 16, &WHDR_INQUEUE.to_le_bytes())
        .unwrap();
    kernel.events.insert(
        EVENT,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    kernel.wave_out.callback_kind = WaveCallbackKind::Event;
    kernel.wave_out.callback_target = EVENT;
    kernel.wave_out.devices.insert(
        FAKE_HWAVEOUT,
        pocket_kernel::WaveOutDevice {
            callback_kind: WaveCallbackKind::Event,
            callback_target: EVENT,
            instance: 0,
            owner_thread: 0,
            format: pocket_kernel::audio::GuestFormat::default(),
            paused: false,
        },
    );

    let t = thunk_at(0x7000_0140);
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        wave_out_notify(&mut c, FAKE_HWAVEOUT, MM_WOM_OPEN, 0, 0);
        assert!(
            !c.kernel.events.get(&EVENT).unwrap().signalled,
            "OPEN must not advertise a completed buffer"
        );
        wave_out_notify(&mut c, FAKE_HWAVEOUT, MM_WOM_CLOSE, 0, 0);
        assert!(
            !c.kernel.events.get(&EVENT).unwrap().signalled,
            "CLOSE must not advertise a completed buffer"
        );
        retire_wave_buffer(&mut c, FAKE_HWAVEOUT, HDR).unwrap();
    }

    assert!(
        kernel.events.get(&EVENT).unwrap().signalled,
        "retiring a buffer must set the CALLBACK_EVENT event"
    );
    // The header still has to be marked done and dequeued.
    let flags = u32::from_le_bytes(cpu.read_mem(HDR + 16, 4).unwrap().try_into().unwrap());
    assert_eq!(flags & WHDR_DONE, WHDR_DONE);
    assert_eq!(flags & WHDR_INQUEUE, 0);
}

#[test]
fn batched_wave_returns_do_not_lose_auto_reset_event_notifications() {
    const EVENT: u32 = 0xDEAD_E001;
    const HDR: u32 = 0x1000;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(HDR, 4096, Prot::READ | Prot::WRITE).unwrap();
    kernel.events.insert(
        EVENT,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    kernel
        .object_handles
        .bind(EVENT, HandleObject::Event(EVENT));
    kernel.wave_out.devices.insert(
        FAKE_HWAVEOUT,
        pocket_kernel::WaveOutDevice {
            callback_kind: WaveCallbackKind::Event,
            callback_target: EVENT,
            instance: 0,
            owner_thread: 0,
            format: pocket_kernel::audio::GuestFormat::default(),
            paused: false,
        },
    );
    let t = thunk_at(0x7000_0140);
    for i in 0..3 {
        cpu.write_mem(HDR + i * 32 + 16, &WHDR_INQUEUE.to_le_bytes())
            .unwrap();
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        retire_wave_buffer(&mut c, FAKE_HWAVEOUT, HDR + i * 32).unwrap();
    }
    assert_eq!(kernel.wave_out.event_done.len(), 2);
    for _ in 0..3 {
        deliver_wave_event_completions(&mut kernel);
        assert!(kernel.events.get(&EVENT).unwrap().signalled);
        consume_wait_signal(&mut kernel, EVENT);
    }
    deliver_wave_event_completions(&mut kernel);
    assert!(!kernel.events.get(&EVENT).unwrap().signalled);
    assert!(kernel.wave_out.event_done.is_empty());
    for i in 0..3 {
        let flags = u32::from_le_bytes(
            cpu.read_mem(HDR + i * 32 + 16, 4)
                .unwrap()
                .try_into()
                .unwrap(),
        );
        assert_eq!(flags & (WHDR_DONE | WHDR_INQUEUE), WHDR_DONE);
    }
    // A manual-reset callback event keeps its normal coalescing behavior.
    kernel.events.get_mut(&EVENT).unwrap().manual_reset = true;
    for _ in 0..3 {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        wave_out_notify(&mut c, FAKE_HWAVEOUT, MM_WOM_DONE, HDR, 0);
    }
    assert!(kernel.wave_out.event_done.is_empty());
    consume_wait_signal(&mut kernel, EVENT);
    assert!(kernel.events.get(&EVENT).unwrap().signalled);
    kernel.wave_out.devices.remove(&FAKE_HWAVEOUT);
    kernel.wave_out.event_done.push_back(FAKE_HWAVEOUT);
    deliver_wave_event_completions(&mut kernel);
    assert!(kernel.wave_out.event_done.is_empty());
}

/// `WaitForSingleObject(handle, INFINITE)` from a worker is a
/// scheduling point, and the retried call must see its arguments
/// intact.
///
/// This HLE runs one guest thread at a time, so whoever would
/// signal the object needs the CPU first. Answering `WAIT_OBJECT_0`
/// is what kept Toy Golf's mixer thread spinning; answering
/// `WAIT_TIMEOUT` is a lie for `INFINITE`. Rewriting R0 on the way
/// out would make the retried call wait on handle 0.
#[test]
fn an_infinite_wait_from_a_worker_yields_and_keeps_its_handle() {
    const EVENT: u32 = 0xDEAD_E001;
    const MAIN_RESUME: u32 = 0x0006_5000;
    const INFINITE: u32 = 0xFFFF_FFFF;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.events.insert(
        EVENT,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );

    // One worker, currently on the CPU, with the main thread's
    // context saved in it.
    let mut saved = [0u32; 17];
    saved[15] = MAIN_RESUME;
    let mut thread = GuestThread::new(
        0x0009_d000,
        0,
        0x6200_0000,
        0x1000,
        THREAD_EXIT_TRAMPOLINE_BASE,
        MAIN_RESUME,
        0xDEAD_7C00,
        saved,
    );
    thread.started = true;
    kernel.threads.push(thread);
    kernel.current_thread = 1;

    cpu.write_reg(ArmReg::R0, EVENT).unwrap();
    cpu.write_reg(ArmReg::R1, INFINITE).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x0009_d100).unwrap();

    let t = thunk_at(0x7000_0160);
    let outcome = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        wait_for_single_object(&mut c).unwrap()
    };

    // Control goes back to the main thread, not on to the worker's LR.
    assert_eq!(outcome, DispatchOutcome::JumpTo(MAIN_RESUME));
    assert_eq!(kernel.current_thread, 0);
    let worker = &kernel.threads[0];
    assert!(worker.worker_saved, "the worker has to be parked");
    // Re-runs the same thunk, with the handle it was waiting on.
    assert_eq!(worker.worker_regs[15], t.thunk_va);
    assert_eq!(
        worker.worker_regs[0], EVENT,
        "an infinite wait must keep its handle argument"
    );
}

/// `InvalidateRect` asks for a *future* `WM_PAINT`; it changes no
/// pixels, so it must not advance `frame_counter`.
///
/// The hosts treat a counter change as "a new frame is ready".
/// Toy Golf invalidates from its idle loop — ~100 000 calls in a
/// couple of million slices — so the CLI's dump hook spent its
/// whole `--max-frames` budget on identical black frames captured
/// before the game had drawn anything, and stopped the run while
/// the framebuffer went on to receive a full 320x240 image.
#[test]
fn invalidate_rect_does_not_count_as_a_rendered_frame() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let before = kernel.framebuffer.frame_counter;

    let t = thunk_at(0x7000_0180);
    for _ in 0..1000 {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            invalidate_rect(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
    }

    assert_eq!(
        kernel.framebuffer.frame_counter, before,
        "invalidating a region must not fabricate frames"
    );
}

#[test]
fn invalidate_rgn_null_window_and_region_queue_paints_without_drawing() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    for hwnd in [FAKE_HWND, FAKE_HWND + 1, FAKE_HWND + 2] {
        kernel.window_procs.insert(hwnd, 0x10000);
        kernel.window_visibility.insert(hwnd, hwnd != FAKE_HWND + 2);
    }
    let pixels = kernel.framebuffer.resident_cpu().unwrap().pixels.clone();
    let counter = kernel.framebuffer.frame_counter;
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    let t = dummy_thunk();
    for _ in 0..1000 {
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        };
        assert_eq!(
            invalidate_rgn(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
    }
    assert_eq!(kernel.posted_messages.len(), 2);
    assert!(kernel
        .posted_messages
        .iter()
        .all(|m| m.1 == WM_PAINT && m.0 != FAKE_HWND + 2));
    assert!(kernel.gdi.pending_window_erases.is_empty());
    assert!(!kernel.window_background_erase_pending);
    assert_eq!(kernel.framebuffer.resident_cpu().unwrap().pixels, pixels);
    assert_eq!(kernel.framebuffer.frame_counter, counter);
}

#[test]
fn invalidate_rgn_uses_region_handles_and_defers_erasure() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.window_procs.insert(FAKE_HWND, 0x10000);
    kernel.window_visibility.insert(FAKE_HWND, true);
    let empty = kernel.gdi.create_region(vec![]);
    let nonempty = kernel.gdi.create_region(vec![[1, 2, 9, 10]]);
    let before = kernel.framebuffer.frame_counter;
    let t = dummy_thunk();
    for (region, expected, paints) in [(empty, 1, 0), (0xabcdef, 0, 0), (nonempty, 1, 1)] {
        cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
        cpu.write_reg(ArmReg::R1, region).unwrap();
        cpu.write_reg(ArmReg::R2, 1).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        };
        assert_eq!(
            invalidate_rgn(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(expected)
        );
        assert_eq!(ctx.kernel.posted_messages.len(), paints);
        assert_eq!(ctx.kernel.window_background_erase_pending, paints != 0);
    }
    assert!(kernel.gdi.pending_window_erases.contains(&FAKE_HWND));
    assert_eq!(kernel.framebuffer.frame_counter, before);
    assert!(kernel.gdi.regions.contains_key(&nonempty));
    let dispatcher = WinCeDispatcher::new();
    assert!(dispatcher
        .registered_iter()
        .any(|(dll, name)| dll == "coredll.dll" && name == "InvalidateRgn"));
}

#[test]
fn compare_string_w_uses_counted_utf16_and_win_ce_result_codes() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    cpu.write_mem(0x1100, b"A\0b\0X\0\0\0").unwrap();
    cpu.write_mem(0x1200, b"a\0B\0Y\0\0\0").unwrap();
    for (first_len, second_len, expected) in [(2, 2, 2), (u32::MAX, u32::MAX, 1), (3, 2, 3)] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "CompareStringW",
                &[0x400, 1, 0x1100, first_len, 0x1200, second_len],
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
}

/// Write a NUL-terminated ASCII string into guest memory and hand
/// back a handler-callable context.
fn call_r0_with_strings(
    handler: fn(&mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError>,
    strings: &[&str],
) -> (u32, Vec<u32>) {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut addrs = Vec::new();
    let mut at = 0x1000u32;
    for s in strings {
        cpu.write_mem(at, s.as_bytes()).unwrap();
        cpu.write_mem(at + s.len() as u32, &[0]).unwrap();
        addrs.push(at);
        at += s.len() as u32 + 1;
    }
    for (i, v) in addrs.iter().enumerate() {
        let reg = match i {
            0 => ArmReg::R0,
            1 => ArmReg::R1,
            _ => panic!("only two string arguments are modelled"),
        };
        cpu.write_reg(reg, *v).unwrap();
    }
    let t = dummy_thunk();
    let r0 = {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        match handler(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(v) => v,
            other => panic!("unexpected outcome {other:?}"),
        }
    };
    (r0, addrs)
}

#[test]
fn single_precision_libm_reads_one_register_per_argument() {
    use crate::bluetooth::tests::{call, setup};

    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let mut invoke = |name, args: &[u32]| {
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            name,
            args,
        )
    };
    let single = |value: f32| DispatchOutcome::ReturnedR0(value.to_bits());
    assert_eq!(invoke("sqrtf", &[4.0f32.to_bits()]), single(2.0));
    assert_eq!(invoke("#1644", &[4.0f32.to_bits()]), single(2.0));
    assert_eq!(invoke("fabsf", &[(-3.5f32).to_bits()]), single(3.5));
    assert_eq!(invoke("ceilf", &[1.25f32.to_bits()]), single(2.0));
    // Binary operands occupy r0 and r1 in the single-precision ABI.
    assert_eq!(
        invoke("powf", &[2.0f32.to_bits(), 10.0f32.to_bits()]),
        single(1024.0)
    );
    assert_eq!(
        invoke("fmodf", &[7.5f32.to_bits(), 2.0f32.to_bits()]),
        single(1.5)
    );
    for name in ["hypotf", "_hypotf"] {
        assert_eq!(
            invoke(name, &[3.0f32.to_bits(), 4.0f32.to_bits()]),
            single(5.0)
        );
    }
    let DispatchOutcome::ReturnedR0(atan2) =
        invoke("atan2f", &[1.0f32.to_bits(), 1.0f32.to_bits()])
    else {
        panic!("atan2f must return a single register");
    };
    let atan2 = f32::from_bits(atan2);
    assert!(
        (atan2 - std::f32::consts::FRAC_PI_4).abs() < 1e-6,
        "{atan2}"
    );

    // The double family uses the r0:r1 pair on both entry and return.
    let arg = 4.0f64.to_bits();
    let result = 2.0f64.to_bits();
    for name in ["sqrt", "#1060"] {
        assert_eq!(
            invoke(name, &[arg as u32, (arg >> 32) as u32]),
            DispatchOutcome::ReturnedR0R1(result as u32, (result >> 32) as u32)
        );
    }
}

#[test]
fn single_precision_splitters_write_through_r1() {
    use crate::bluetooth::tests::{call, setup};

    let (mut cpu, mut kernel, mut dispatcher) = setup();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "frexpf",
            &[12.0f32.to_bits(), 0x1000]
        ),
        DispatchOutcome::ReturnedR0(0.75f32.to_bits())
    );
    assert_eq!(cpu.read_u32_le(0x1000).unwrap(), 4);
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "modff",
            &[(-2.25f32).to_bits(), 0x1010]
        ),
        DispatchOutcome::ReturnedR0((-0.25f32).to_bits())
    );
    assert_eq!(cpu.read_u32_le(0x1010).unwrap(), (-2.0f32).to_bits());
    // ldexpf reads an integer exponent from r1.
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "ldexpf",
            &[1.5f32.to_bits(), 3]
        ),
        DispatchOutcome::ReturnedR0(12.0f32.to_bits())
    );
}

/// `strcspn` / `strspn` / `strpbrk` scan against a byte set. X-Forge
/// tokenises its config text with `strcspn`, which returned zero
/// from the unimplemented stub — reading as "the delimiter is at
/// offset 0" for every line.
#[test]
fn byte_set_scanners_measure_leading_runs() {
    assert_eq!(call_r0_with_strings(strcspn, &["hello=world", "=:"]).0, 5);
    assert_eq!(call_r0_with_strings(strcspn, &["nodelim", "=:"]).0, 7);
    assert_eq!(call_r0_with_strings(strcspn, &["=lead", "=:"]).0, 0);
    assert_eq!(call_r0_with_strings(strspn, &["  \tx", " \t"]).0, 3);
    assert_eq!(call_r0_with_strings(strspn, &["x  ", " \t"]).0, 0);

    let (r0, addrs) = call_r0_with_strings(strpbrk, &["ab=cd", "=:"]);
    assert_eq!(r0, addrs[0] + 2);
    assert_eq!(call_r0_with_strings(strpbrk, &["abcd", "=:"]).0, 0);
}

/// A `strstr` miss is NULL. Returning the haystack instead made
/// every "is this substring present" test succeed, and an empty
/// needle used to panic inside `windows(0)`.
#[test]
fn strstr_misses_return_null() {
    let (r0, addrs) = call_r0_with_strings(strstr, &["abcdef", "cde"]);
    assert_eq!(r0, addrs[0] + 2);
    assert_eq!(call_r0_with_strings(strstr, &["abcdef", "xyz"]).0, 0);
    assert_eq!(
        call_r0_with_strings(strstr, &["abc", "abcdef"]).0,
        0,
        "a needle longer than the haystack cannot match"
    );
    let (r0, addrs) = call_r0_with_strings(strstr, &["abc", ""]);
    assert_eq!(r0, addrs[0], "an empty needle matches at the start");
}

/// `strtok` carries its scan position between calls and terminates
/// each token in place. Sticky Balls tokenises with the NULL-string
/// form in a loop and dereferences the result unchecked.
#[test]
fn strtok_walks_a_string_across_null_continuation_calls() {
    const S: u32 = 0x1000;
    const DELIM: u32 = 0x1100;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    // Leading and doubled delimiters, and no trailing one, so every
    // edge of the scan is exercised.
    cpu.write_mem(S, b";;de;;en;it\0").unwrap();
    cpu.write_mem(DELIM, b";\0").unwrap();
    let t = dummy_thunk();

    let tok = |first: bool, cpu: &mut StubCpu, kernel: &mut KernelState| -> u32 {
        cpu.write_reg(ArmReg::R0, if first { S } else { 0 })
            .unwrap();
        cpu.write_reg(ArmReg::R1, DELIM).unwrap();
        let mut c = CallCtx {
            cpu,
            thunk: &t,
            kernel,
        };
        match strtok(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(v) => v,
            other => panic!("unexpected outcome {other:?}"),
        }
    };
    let text = |p: u32, cpu: &mut StubCpu| -> String {
        let mut out = Vec::new();
        let mut a = p;
        loop {
            let b = cpu.read_mem(a, 1).unwrap()[0];
            if b == 0 {
                break;
            }
            out.push(b);
            a += 1;
        }
        String::from_utf8(out).unwrap()
    };

    let a = tok(true, &mut cpu, &mut kernel);
    assert_eq!(text(a, &mut cpu), "de", "leading delimiters are skipped");
    let b = tok(false, &mut cpu, &mut kernel);
    assert_eq!(text(b, &mut cpu), "en", "doubled delimiters collapse");
    let c = tok(false, &mut cpu, &mut kernel);
    assert_eq!(text(c, &mut cpu), "it", "the last token needs no delimiter");
    assert_eq!(
        tok(false, &mut cpu, &mut kernel),
        0,
        "a finished scan returns NULL"
    );
    assert_eq!(
        tok(false, &mut cpu, &mut kernel),
        0,
        "and keeps returning NULL rather than restarting"
    );
    assert!(a < b && b < c, "tokens point into the caller's own buffer");

    // A string that is nothing but delimiters has no first token.
    cpu.write_mem(S, b";;;\0").unwrap();
    assert_eq!(tok(true, &mut cpu, &mut kernel), 0);
}

/// A pump that ignores the `WM_QUIT` handed out when the synthetic
/// message budget runs out must not be answered forever.
///
/// X-Forge dispatches the `WM_QUIT` its `PeekMessage` loop receives
/// like any other message and drops it, so it kept polling: Ball
/// Busters froze on the publisher logo and spent the rest of its
/// slice budget in the pump without rendering another frame.
#[test]
fn peek_legacy_paints_allow_idle_without_delaying_input_posts_or_real_timers() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut k, mut d) = setup();
    k.synthetic_message_budget = 0;
    k.pending_startup.clear();
    k.pending_create = None;
    k.pending_message = None;
    k.posted_messages.clear();
    k.timers.clear();
    let poll = |cpu: &mut StubCpu, k: &mut KernelState, d: &mut WinCeDispatcher, mode: u32| {
        // Simulate a paint handler slower than the next legacy deadline.
        k.synthetic_paint_next_ms = 0;
        call(
            cpu,
            k,
            d,
            "coredll.dll",
            "PeekMessageW",
            &[0x2000, 0, 0, 0, mode | 2],
        )
    };
    let message = |cpu: &mut StubCpu| {
        u32::from_le_bytes(cpu.read_mem(0x2004, 4).unwrap().try_into().unwrap())
    };
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 1),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(message(&mut cpu), WM_PAINT);
    k.pending_input.push_back(InputEvent::KeyDown { vk: 0x25 });
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 1),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(message(&mut cpu), WM_KEYDOWN);
    // Keep wall-clock scheduling from introducing unrelated key repeats
    // or a second timer tick while a parallel test worker is preempted.
    k.force_repeat_deadline(u64::MAX);
    k.posted_messages.push_back((FAKE_HWND, 0x8001, 42, 0));
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 1),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(message(&mut cpu), 0x8001);
    k.timers.insert((0, FAKE_HWND, 7), (u32::MAX, 0, 0));
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 1),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(message(&mut cpu), WM_TIMER);
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 1),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 1),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(message(&mut cpu), WM_PAINT);
    // Repeated PM_NOREMOVE previews remain identical until PM_REMOVE.
    k.synthetic_peek_paint_yield.clear();
    k.pending_message = None;
    k.timers.clear();
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 0),
        DispatchOutcome::ReturnedR0(1)
    );
    let preview = cpu.read_mem(0x2000, 16).unwrap();
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 0),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_mem(0x2000, 16).unwrap(), preview);
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 1),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_mem(0x2000, 16).unwrap(), preview);
    assert_eq!(
        poll(&mut cpu, &mut k, &mut d, 1),
        DispatchOutcome::ReturnedR0(0)
    );
    // A blocking GetMessage path still generates its due paint normally.
    k.synthetic_peek_paint_yield.insert(0);
    k.synthetic_paint_next_ms = 0;
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &thunk,
    };
    assert_eq!(next_message_if_due(&mut ctx).unwrap().1, WM_PAINT);
    assert!(ctx.kernel.synthetic_peek_paint_yield.contains(&0));
}

#[test]
fn retained_gapi_draw_allows_only_requested_paints() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    kernel.pending_startup.clear();
    kernel.pending_create = None;
    kernel.window_procs.insert(FAKE_HWND, 0x2300);
    kernel.window_visibility.insert(FAKE_HWND, true);
    cpu.map_region(
        SYNTHETIC_FRAMEBUFFER_BASE,
        0x30000,
        Prot::READ | Prot::WRITE,
    )
    .unwrap();
    kernel.fb_mapped = true;
    kernel.controls.direct_surface_hwnd = FAKE_HWND;
    kernel.display_sync.begin_draw(0);
    for filter in [0, WM_PAINT] {
        kernel.synthetic_paint_next_ms = 0;
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "PeekMessageW",
                &[0x2000, 0, filter, filter, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
    }
    queue_window_paint(&mut kernel, FAKE_HWND);
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "PeekMessageW",
            &[0x2000, 0, 0, 0, 1]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_mem(0x2004, 4).unwrap(), WM_PAINT.to_le_bytes());
}

#[test]
fn direct_display_paint_preview_can_be_consumed_by_get_message() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    kernel.synthetic_message_budget = 0;
    kernel.pending_startup.clear();
    kernel.pending_create = None;
    kernel.pending_message = None;
    kernel.posted_messages.clear();
    kernel.timers.clear();
    kernel.fb_mapped = true;
    kernel.controls.direct_surface_hwnd = FAKE_HWND;
    kernel.synthetic_paint_next_ms = 0;
    let peek =
        |cpu: &mut StubCpu, kernel: &mut KernelState, dispatcher: &mut WinCeDispatcher, mode| {
            call(
                cpu,
                kernel,
                dispatcher,
                "coredll.dll",
                "PeekMessageW",
                &[0x2000, 0, 0, 0, mode],
            )
        };
    assert_eq!(
        peek(&mut cpu, &mut kernel, &mut dispatcher, 1),
        DispatchOutcome::ReturnedR0(0)
    );
    kernel.synthetic_paint_next_ms = 0;
    assert_eq!(
        peek(&mut cpu, &mut kernel, &mut dispatcher, 0),
        DispatchOutcome::ReturnedR0(1)
    );
    let preview = cpu.read_mem(0x2000, 16).unwrap();
    assert_eq!(preview[4..8], WM_PAINT.to_le_bytes());
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "GetMessageW",
            &[0x2000, 0, 0, 0]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_mem(0x2000, 16).unwrap(), preview);
    assert!(kernel.pending_message.is_none());
}

#[test]
fn a_pump_that_ignores_wm_quit_is_halted_instead_of_spun() {
    const MSG: u32 = 0x1000;
    const SP: u32 = 0x1800;
    const BUDGET: u64 = 4;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    kernel.synthetic_message_budget = BUDGET;
    kernel.synthetic_message_count = BUDGET; // already spent
    let t = dummy_thunk();

    let poll = |cpu: &mut StubCpu, kernel: &mut KernelState| -> DispatchOutcome {
        cpu.write_reg(ArmReg::R0, MSG).unwrap();
        cpu.write_reg(ArmReg::R1, 0).unwrap();
        cpu.write_reg(ArmReg::R2, 0).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_reg(ArmReg::Sp, SP).unwrap();
        // `wRemoveMsg` = PM_REMOVE, arg 4, so off the stack.
        let base = SP + cpu.stack_arg_offset();
        cpu.write_mem(base, &1u32.to_le_bytes()).unwrap();
        let mut c = CallCtx {
            cpu,
            thunk: &t,
            kernel,
        };
        peek_message_w(&mut c).unwrap()
    };

    // The quit is offered first — a guest that honours it exits here.
    assert_eq!(
        poll(&mut cpu, &mut kernel),
        DispatchOutcome::ReturnedR0(1),
        "the pump has to be told to quit before it is cut off"
    );
    let msg = u32::from_le_bytes(cpu.read_mem(MSG + 4, 4).unwrap().try_into().unwrap());
    assert_eq!(msg, WM_QUIT, "and told with WM_QUIT, not an empty queue");

    // A guest that ignores it gets bounded grace, then the run ends.
    let mut polls = 1;
    loop {
        match poll(&mut cpu, &mut kernel) {
            DispatchOutcome::Halt => break,
            DispatchOutcome::ReturnedR0(1) => polls += 1,
            other => panic!("unexpected outcome {other:?} after {polls} polls"),
        }
        assert!(
            polls < 1000,
            "an ignored WM_QUIT must not be answered forever"
        );
    }
    assert_eq!(
        polls as u64, QUIT_POLL_GRACE,
        "the quit is offered exactly the grace number of times"
    );
}

/// With the budget disabled — how the desktop and Android frontends
/// run — nothing above is allowed to fire, or a game would be halted
/// mid-session.
#[test]
fn an_unlimited_message_budget_never_hands_out_wm_quit() {
    const MSG: u32 = 0x1000;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    kernel.synthetic_message_budget = 0;
    kernel.synthetic_message_count = 100_000;
    let t = dummy_thunk();
    cpu.write_reg(ArmReg::R0, MSG).unwrap();
    cpu.write_reg(ArmReg::Sp, 0x1800).unwrap();
    cpu.write_mem(0x1800 + cpu.stack_arg_offset(), &1u32.to_le_bytes())
        .unwrap();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_ne!(peek_message_w(&mut c).unwrap(), DispatchOutcome::Halt);
}

#[test]
fn ioctl_output_fills_writable_pages_and_preserves_surrounding_bytes() {
    let exercise = |cpu: &mut dyn Cpu| {
        let base = 0x3000;
        let address = base + 9;
        let len = 2 * 4096 + 17;
        cpu.map_region(base, 3 * 4096, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(base, &[0xa5; 3 * 4096]).unwrap();

        write_ioctl_output(cpu, address, len, b"reply").unwrap();
        assert_eq!(cpu.read_mem(base, 9).unwrap(), [0xa5; 9]);
        assert_eq!(cpu.read_mem(address, 5).unwrap(), b"reply");
        assert!(cpu
            .read_mem(address + 5, len - 5)
            .unwrap()
            .iter()
            .all(|&byte| byte == 0));
        assert_eq!(cpu.read_mem(address + len, 1).unwrap(), [0xa5]);

        cpu.protect_region(base + 4096, 4096, Prot::READ).unwrap();
        assert!(write_ioctl_output(cpu, address, len, b"other").is_err());
        assert_eq!(cpu.read_mem(address, 5).unwrap(), b"reply");
    };

    exercise(&mut StubCpu::new());
    #[cfg(feature = "unicorn-tests")]
    exercise(&mut pocket_cpu::unicorn::UnicornCpu::new().unwrap());
}

#[test]
fn empty_ioctl_replies_keep_the_device_specific_returned_lengths() {
    const OUT: u32 = 0x2000;
    const RETURNED: u32 = 0x1a00;
    const SP: u32 = 0x1800;
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount_read_only("\\SD Card\\", dir.path());
    let volume = kernel
        .vfs
        .open("\\SD Card\\Vol:", Access::Read, false)
        .unwrap();
    let registration = kernel.vfs.open("REG1:", Access::Read, false).unwrap();
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x2000, Prot::READ | Prot::WRITE)
        .unwrap();
    let thunk = dummy_thunk();

    for (handle, len, expected) in [
        (volume, 32u32, 32u32),
        (registration, 32, 0),
        (volume, 0, 0),
    ] {
        cpu.write_mem(OUT, &[0xa5; 33]).unwrap();
        cpu.write_mem(RETURNED, &u32::MAX.to_le_bytes()).unwrap();
        cpu.write_reg(ArmReg::R0, handle).unwrap();
        cpu.write_reg(ArmReg::R1, 0).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_reg(ArmReg::Sp, SP).unwrap();
        let base = SP + cpu.stack_arg_offset();
        for (index, word) in [OUT, len, RETURNED].into_iter().enumerate() {
            cpu.write_mem(base + index as u32 * 4, &word.to_le_bytes())
                .unwrap();
        }
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &thunk,
            kernel: &mut kernel,
        };
        assert_eq!(
            device_io_control(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(RETURNED, 4).unwrap(), expected.to_le_bytes());
        assert_eq!(cpu.read_mem(OUT, len).unwrap(), &[0u8; 32][..len as usize]);
        assert_eq!(cpu.read_mem(OUT + len, 1).unwrap(), [0xa5]);
    }
}

/// `IOCTL_DISK_GET_STORAGEID` answers with a header whose two offsets
/// point at strings that follow it, so the reply does not fit the
/// bare header a caller has to guess with. The first call must fail
/// with the required size in `dwSize` rather than truncate, and the
/// retry must land a decimal serial at `dwSerialNumOffset`.
///
/// Ball Busters parses that serial with `strtoul`. A zeroed reply
/// leaves the offset at 0 and parses serial 0, which the game reads
/// as an empty slot — the "storage card removed" screen.
#[test]
fn storage_id_ioctl_reports_its_size_then_the_card_serial() {
    const OUT: u32 = 0x1000;
    const RETURNED: u32 = 0x1900;
    const SP: u32 = 0x1800;

    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("GZGA200045");
    std::fs::create_dir(&game).unwrap();
    let declared_serial = 0xb5f10053u32;
    let marker = 200_045u32.wrapping_sub(declared_serial).wrapping_sub(1);
    std::fs::write(game.join("GZGA200045"), marker.to_le_bytes()).unwrap();

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    kernel.vfs.mount_read_only("\\SD Card\\", dir.path());
    let handle = kernel
        .vfs
        .open("\\SD Card\\Vol:", Access::Read, false)
        .unwrap();
    let t = dummy_thunk();

    // args 0..3 in registers, 4..7 on the stack.
    let call = |h: u32, out_len: u32, cpu: &mut StubCpu, kernel: &mut KernelState| -> u32 {
        cpu.write_reg(ArmReg::R0, h).unwrap();
        cpu.write_reg(ArmReg::R1, 0x0007_1c24).unwrap(); // IOCTL_DISK_GET_STORAGEID
        cpu.write_reg(ArmReg::R2, 0).unwrap();
        cpu.write_reg(ArmReg::R3, 0).unwrap();
        cpu.write_reg(ArmReg::Sp, SP).unwrap();
        let base = SP + cpu.stack_arg_offset();
        for (i, v) in [OUT, out_len, RETURNED, 0].iter().enumerate() {
            cpu.write_mem(base + i as u32 * 4, &v.to_le_bytes())
                .unwrap();
        }
        let mut c = CallCtx {
            cpu,
            thunk: &t,
            kernel,
        };
        match device_io_control(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(v) => v,
            other => panic!("unexpected outcome {other:?}"),
        }
    };

    // A bare four-DWORD header is too small: fail, but say how big.
    assert_eq!(call(handle, 16, &mut cpu, &mut kernel), 0);
    let needed = u32::from_le_bytes(cpu.read_mem(OUT, 4).unwrap().try_into().unwrap());
    assert!(needed > 16, "dwSize should carry the required size");
    assert_eq!(
        u32::from_le_bytes(cpu.read_mem(RETURNED, 4).unwrap().try_into().unwrap()),
        0,
        "nothing was returned"
    );

    // A handle that is neither a volume nor the MP3 decoder must fail,
    // so a genuinely missing IOCTL still surfaces as one instead of
    // being papered over with success.
    assert_eq!(call(0x1234_5678, needed, &mut cpu, &mut kernel), 0);

    // The retry the game makes with that size must succeed.
    assert_eq!(call(handle, needed, &mut cpu, &mut kernel), 1);
    let reply = cpu.read_mem(OUT, needed).unwrap();
    let size = u32::from_le_bytes(reply[0..4].try_into().unwrap());
    let flags = u32::from_le_bytes(reply[4..8].try_into().unwrap());
    let mfr_off = u32::from_le_bytes(reply[8..12].try_into().unwrap()) as usize;
    let serial_off = u32::from_le_bytes(reply[12..16].try_into().unwrap()) as usize;
    assert_eq!(size, needed);
    // Bit 1 is "serial number invalid"; Ball Busters gives up on the
    // card when it is set.
    assert_eq!(flags & 0b10, 0);
    assert!(mfr_off >= 16 && serial_off > mfr_off);

    let text = |off: usize| {
        let end = reply[off..].iter().position(|b| *b == 0).unwrap() + off;
        String::from_utf8(reply[off..end].to_vec()).unwrap()
    };
    assert!(!text(mfr_off).is_empty());
    assert_eq!(
        text(serial_off).parse::<u32>().unwrap(),
        declared_serial,
        "the serial has to be the decimal string the card declares"
    );
    assert_eq!(
        u32::from_le_bytes(cpu.read_mem(RETURNED, 4).unwrap().try_into().unwrap()),
        needed
    );
    cpu.write_mem(OUT + needed, &[0xa5; 17]).unwrap();
    assert_eq!(call(handle, needed + 16, &mut cpu, &mut kernel), 1);
    assert_eq!(cpu.read_mem(OUT, needed).unwrap(), reply);
    assert_eq!(cpu.read_mem(OUT + needed, 16).unwrap(), [0; 16]);
    assert_eq!(cpu.read_mem(OUT + needed + 16, 1).unwrap(), [0xa5]);
    assert_eq!(cpu.read_mem(RETURNED, 4).unwrap(), needed.to_le_bytes());
    let upper = dir.path().join("save-overlay");
    kernel.vfs.mount_save_dir("\\SD Card\\", &upper);
    let writable = kernel
        .vfs
        .open("\\SD Card\\Vol:", Access::Read, false)
        .unwrap();
    let legacy_serial = kernel.vfs.volume(writable).unwrap().serial();
    assert_ne!(legacy_serial, declared_serial);
    let read_serial = |cpu: &mut StubCpu| {
        let bytes = cpu.read_mem(OUT, 128).unwrap();
        let offset = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let text = bytes[offset..].split(|v| *v == 0).next().unwrap();
        std::str::from_utf8(text).unwrap().parse::<u32>().unwrap()
    };
    // PocketPC retains its existing storage-ID behavior even with an overlay.
    assert_eq!(call(writable, 128, &mut cpu, &mut kernel), 1);
    assert_eq!(read_serial(&mut cpu), legacy_serial);
    kernel.registry.set_volatile_value(
        r"HKLM\System\Platform",
        "PlatformType",
        pocket_kernel::registry::RegistryValue::Sz("Gizmondo Terminal".into()),
    );
    assert_eq!(call(writable, 128, &mut cpu, &mut kernel), 1);
    assert_eq!(read_serial(&mut cpu), declared_serial);
    assert!(!kernel.vfs.volume(writable).unwrap().read_only);
}

/// `EventModify` is the CE-native form of `SetEvent` / `ResetEvent` /
/// `PulseEvent`, and it used to be a constant-1 stub. That made
/// `WaitForSingleObject` wait on an event nothing could ever signal.
#[test]
fn event_modify_moves_real_event_state() {
    const EVENT_PULSE: u32 = 1;
    const EVENT_RESET: u32 = 2;
    const EVENT_SET: u32 = 3;
    const H: u32 = 0xE0E0_0001;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    kernel.events.insert(
        H,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: false,
        },
    );
    let t = dummy_thunk();
    let modify = |action: u32, cpu: &mut StubCpu, kernel: &mut KernelState| -> u32 {
        cpu.write_reg(ArmReg::R0, H).unwrap();
        cpu.write_reg(ArmReg::R1, action).unwrap();
        let mut c = CallCtx {
            cpu,
            thunk: &t,
            kernel,
        };
        match event_modify(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(v) => v,
            other => panic!("unexpected outcome {other:?}"),
        }
    };

    assert_eq!(modify(EVENT_SET, &mut cpu, &mut kernel), 1);
    assert!(kernel.events.get(&H).unwrap().signalled);
    assert_eq!(modify(EVENT_RESET, &mut cpu, &mut kernel), 1);
    assert!(!kernel.events.get(&H).unwrap().signalled);
    assert_eq!(modify(EVENT_PULSE, &mut cpu, &mut kernel), 1);
    assert!(
        kernel.events.get(&H).unwrap().signalled,
        "a pulse has to be observable: only one guest thread runs at a time"
    );
    assert_eq!(modify(99, &mut cpu, &mut kernel), 0, "unknown action");
}

/// `FindFirstChangeNotificationW` has to reject a directory that does
/// not exist. Ball Busters watches `\` for the card being pulled and
/// reads a valid handle as "the path is there".
#[test]
fn change_notification_needs_a_real_directory() {
    const PATH: u32 = 0x1000;
    let dir = tempfile::tempdir().unwrap();
    // `list_dir` reports a directory by its contents, so the card has
    // to hold something for the watch to have anything to resolve.
    std::fs::write(dir.path().join("hogfile_giz.hog"), b"x").unwrap();

    let watch = |guest: &str, mount: bool| -> u32 {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        if mount {
            kernel.vfs.mount("\\SD Card\\", dir.path());
        }
        let mut utf16: Vec<u8> = guest.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        utf16.extend_from_slice(&[0, 0]);
        cpu.write_mem(PATH, &utf16).unwrap();
        cpu.write_reg(ArmReg::R0, PATH).unwrap();
        cpu.write_reg(ArmReg::R1, 1).unwrap();
        cpu.write_reg(ArmReg::R2, 0x0000_0001).unwrap();
        let t = dummy_thunk();
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        match find_first_change_notification_w(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(v) => v,
            other => panic!("unexpected outcome {other:?}"),
        }
    };

    let h = watch("\\SD Card", true);
    assert_ne!(h, 0xFFFF_FFFF, "a mounted card is a real directory");
    assert_eq!(
        watch("\\SD Card", false),
        0xFFFF_FFFF,
        "with nothing mounted there is no such directory"
    );
    assert_eq!(watch("\\Nowhere", true), 0xFFFF_FFFF);
}

/// The watch handle has to survive being re-armed in a loop and then
/// closed — and re-arming a handle that was never handed out has to
/// fail, so a guest that leaks one does not get told it worked.
#[test]
fn change_notification_rearms_then_closes() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    const H: u32 = 0xDEAD_E001;
    kernel.events.insert(
        H,
        pocket_kernel::EventObject {
            manual_reset: true,
            signalled: true,
        },
    );
    let t = dummy_thunk();
    let call = |f: crate::Handler, h: u32, cpu: &mut StubCpu, kernel: &mut KernelState| -> u32 {
        cpu.write_reg(ArmReg::R0, h).unwrap();
        let mut c = CallCtx {
            cpu,
            thunk: &t,
            kernel,
        };
        match f(&mut c).unwrap() {
            DispatchOutcome::ReturnedR0(v) => v,
            other => panic!("unexpected outcome {other:?}"),
        }
    };

    assert_eq!(
        call(find_next_change_notification, H, &mut cpu, &mut kernel),
        1
    );
    assert!(
        !kernel.events.get(&H).unwrap().signalled,
        "re-arming has to clear the event or the guest sees the same change forever"
    );
    assert_eq!(
        call(find_next_change_notification, 0x99, &mut cpu, &mut kernel),
        0
    );
    assert_eq!(
        call(find_close_change_notification, H, &mut cpu, &mut kernel),
        1
    );
    assert!(!kernel.events.contains_key(&H), "the handle is gone");
    assert_eq!(
        call(find_close_change_notification, H, &mut cpu, &mut kernel),
        0,
        "closing twice fails"
    );
}

#[test]
fn audio_cpu_slice_runs_mixer_and_preserves_arm_and_thumb_continuations() {
    use pocket_kernel::{LiveWaveLoop, WaveOutDevice};
    const H: u32 = 0xdead4100;
    const DATA: u32 = 0x1200;
    for cpsr in [0x10, 0x30] {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        let format = pocket_kernel::audio::GuestFormat {
            sample_rate: 48000,
            channels: 1,
            bits_per_sample: 16,
        };
        kernel.audio.open_wave_stream(H, format);
        kernel.audio.queue_wave_loop(H, vec![1000; 4], u32::MAX);
        cpu.write_mem(DATA, &[0xe8, 3, 0xe8, 3, 0xe8, 3, 0xe8, 3])
            .unwrap();
        kernel.wave_out.devices.insert(
            H,
            WaveOutDevice {
                format,
                callback_kind: WaveCallbackKind::None,
                callback_target: 0,
                instance: 0,
                owner_thread: 0,
                paused: false,
            },
        );
        kernel.wave_out.live_loops.insert(
            H,
            LiveWaveLoop {
                hdr: 0x1100,
                data: DATA,
                bytes: 8,
            },
        );
        let mut worker = GuestThread::new(
            0x10000, 0, 0x20000, 0x1000, 0x30000, 0x40000, 0xdead7c00, [0; 17],
        );
        worker.started = true;
        worker.worker_saved = true;
        worker.worker_regs[15] = 0x10000;
        worker.worker_regs[16] = 0x10;
        kernel.threads.push(worker);
        let mut main = std::array::from_fn(|index| 0x5000 + index as u32 * 4);
        main[15] = if cpsr == 0x10 { 0x5014 } else { 0x5012 };
        main[16] = cpsr;
        write_guest_regs(&mut cpu, &main).unwrap();
        cpu.write_fpscr(0x00400011).unwrap();
        let tap = kernel.audio.tap();
        let mut out = [0; 4];
        tap.drain_into(&mut out);
        assert_eq!(out, [1000; 4]);

        assert_eq!(
            schedule_cpu_quantum(&mut cpu, &mut kernel).unwrap(),
            Some(0x10000)
        );
        assert_eq!(kernel.current_thread, 1);
        assert_eq!(kernel.threads[0].saved_regs, main);
        assert_eq!(cpu.read_fpscr().unwrap(), 0);
        // The runnable mixer clears its ring and publishes it on Sleep.
        cpu.write_mem(DATA, &[0; 8]).unwrap();
        cpu.write_reg(ArmReg::R0, 1000).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x10040).unwrap();
        let thunk = dummy_thunk();
        assert_eq!(
            sleep(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk
            })
            .unwrap(),
            DispatchOutcome::JumpTo(if cpsr == 0x30 { 0x5013 } else { 0x5014 })
        );
        assert_eq!(kernel.current_thread, 0);
        assert_eq!(read_guest_regs(&mut cpu).unwrap(), main);
        assert_eq!(cpu.read_fpscr().unwrap(), 0x00400011);
        tap.drain_into(&mut out);
        assert_eq!(out, [0; 4]);
        // Keep the regular quantum and Sleep deadline after yielding.
        assert_eq!(schedule_cpu_quantum(&mut cpu, &mut kernel).unwrap(), None);
        kernel.worker_preempt_after_ms = 0;
        assert_eq!(schedule_cpu_quantum(&mut cpu, &mut kernel).unwrap(), None);
    }
}

#[test]
fn audio_cpu_slice_schedules_buffered_audio_only_when_worker_is_ready() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let mut worker = GuestThread::new(
        0x10000, 0, 0x20000, 0x1000, 0x30000, 0x40000, 0xdead7c00, [0; 17],
    );
    worker.started = true;
    worker.worker_saved = true;
    worker.worker_regs[15] = 0x10000;
    kernel.threads.push(worker);
    cpu.write_reg(ArmReg::Pc, 0x5010).unwrap();
    assert_eq!(schedule_cpu_quantum(&mut cpu, &mut kernel).unwrap(), None);
    kernel.wave_out.devices.insert(
        1,
        pocket_kernel::WaveOutDevice {
            callback_kind: WaveCallbackKind::None,
            callback_target: 0,
            instance: 0,
            owner_thread: 0,
            format: pocket_kernel::audio::GuestFormat {
                sample_rate: 44100,
                channels: 2,
                bits_per_sample: 16,
            },
            paused: false,
        },
    );
    kernel.threads[0].sleep_until_ms = u64::MAX;
    assert_eq!(schedule_cpu_quantum(&mut cpu, &mut kernel).unwrap(), None);
    assert_eq!(kernel.current_thread, 0);
    assert_eq!(cpu.read_reg(ArmReg::Pc).unwrap(), 0x5010);
    kernel.threads[0].sleep_until_ms = 0;
    kernel.worker_preempt_after_ms = u64::MAX;
    assert_eq!(schedule_cpu_quantum(&mut cpu, &mut kernel).unwrap(), None);
    kernel.current_thread = 1;
    assert_eq!(schedule_cpu_quantum(&mut cpu, &mut kernel).unwrap(), None);
    kernel.current_thread = 0;
    kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        schedule_cpu_quantum(&mut cpu, &mut kernel).unwrap(),
        Some(0x10000)
    );
    assert_eq!(kernel.threads[0].saved_regs[15], 0x5010);
}

#[test]
fn worker_handoffs_start_a_fresh_quantum_after_main_work() {
    for path in 0..3 {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let mut main = std::array::from_fn(|i| 0x5000 + i as u32 * 4);
        main[15] = 0x5010;
        main[16] = 0x10;
        let mut worker = GuestThread::new(
            0x10000, 0, 0x20000, 0x1000, 0x30000, main[15], 0xdead7c00, main,
        );
        worker.started = true;
        worker.worker_saved = true;
        worker.worker_regs[15] = 0x10000;
        worker.worker_regs[16] = 0x10;
        kernel.threads.push(worker);
        write_guest_regs(&mut cpu, &main).unwrap();
        // Simulate main work outlasting the preceding scheduling quantum.
        kernel.worker_preempt_after_ms = 0;
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let before = monotonic_ms();
        let result = match path {
            0 => resume_worker(&mut ctx, 77),
            1 => resume_worker_reenter(&mut ctx),
            _ => resume_ready_worker_after_sleep(&mut ctx),
        }
        .unwrap();
        assert_eq!(result, Some(DispatchOutcome::JumpTo(0x10000)));
        assert_eq!(ctx.kernel.current_thread, 1);
        assert!(ctx.kernel.worker_preempt_after_ms >= before + timer_poll_interval(ctx.kernel));
        assert!(!ctx.kernel.threads[0].worker_saved);
    }
}

#[test]
fn silent_worker_yields_to_main_window_messages_and_retries_its_interrupted_api() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut main = [0; 17];
    main[13] = 0x30000;
    main[15] = 0x5010;
    main[16] = 0x10;
    let mut worker = GuestThread::new(
        0x10000, 0, 0x20000, 0x1000, 0x30000, main[15], 0xdead7c00, main,
    );
    worker.started = true;
    kernel.threads.push(worker);
    kernel.current_thread = 1;
    let mut interrupted = main;
    interrupted[0] = 0x12345678;
    interrupted[1] = 0x98765432;
    interrupted[13] = 0x20800;
    interrupted[15] = thunk.thunk_va;
    interrupted[16] = 0x80000010;
    write_guest_regs(&mut cpu, &interrupted).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(wake_due_worker(&mut ctx).unwrap(), None);
    // A different worker's message is not a reason to wake the main thread.
    ctx.kernel.window_threads.insert(0xdead1001, 2);
    ctx.kernel
        .posted_messages
        .push_back((0xdead1001, WM_PAINT, 0, 0));
    assert_eq!(wake_due_worker(&mut ctx).unwrap(), None);
    ctx.kernel.window_threads.insert(0xdead1002, 0);
    ctx.kernel
        .posted_messages
        .push_back((0xdead1002, WM_PAINT, 0, 0));
    ctx.kernel.worker_preempt_after_ms = u64::MAX;
    assert_eq!(wake_due_worker(&mut ctx).unwrap(), None);
    ctx.kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        wake_due_worker(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(main[15]))
    );
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(read_guest_regs(ctx.cpu).unwrap(), main);
    assert_eq!(ctx.kernel.threads[0].worker_regs, interrupted);
    assert!(!ctx.kernel.threads[0].parked_in_pump);
    assert_eq!(ctx.kernel.posted_messages.len(), 2);
}

#[test]
fn classic_worker_keeps_its_turn_for_input_routed_to_its_window() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.set_classic_windows(true);
    kernel.current_thread = 1;
    kernel.activate_preserving_focus(FAKE_HWND);
    kernel.window_threads.insert(FAKE_HWND, 1);
    let worker = GuestThread::new(0x10000, 0, 0x20000, 0x1000, 0x30000, 0, 1, [0; 17]);
    kernel.threads.push(worker);
    kernel
        .pending_input
        .push_back(InputEvent::PointerDown { x: 42, y: 31 });
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(input_window_thread(ctx.kernel), 1);
    assert_eq!(wake_due_worker(&mut ctx).unwrap(), None);
    assert_eq!(ctx.kernel.current_thread, 1);
    assert_eq!(ctx.kernel.pending_input.len(), 1);
}

#[test]
fn audio_worker_preemption_retries_api_without_losing_args_flags_or_fp() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut main = std::array::from_fn(|i| 0x5000 + i as u32 * 4);
    main[15] = 0x5010;
    main[16] = 0x10;
    let mut worker = GuestThread::new(
        0x10000, 0, 0x20000, 0x1000, 0x30000, main[15], 0xdead7c00, main,
    );
    worker.started = true;
    kernel.threads.push(worker);
    kernel.wave_out.live_loops.insert(
        1,
        pocket_kernel::LiveWaveLoop {
            hdr: 0,
            data: 0,
            bytes: 0,
        },
    );
    write_guest_regs(&mut cpu, &main).unwrap();
    cpu.write_fpscr(0x00400011).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    switch_guest_fp(&mut ctx, 1).unwrap();
    ctx.kernel.current_thread = 1;
    let mut interrupted = std::array::from_fn(|i| 0x6000 + i as u32 * 4);
    interrupted[15] = thunk.thunk_va;
    interrupted[16] = 0x80000010;
    write_guest_regs(ctx.cpu, &interrupted).unwrap();
    ctx.cpu.write_fpscr(0x00800012).unwrap();
    assert_eq!(
        wake_due_worker(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(main[15]))
    );
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(read_guest_regs(ctx.cpu).unwrap(), main);
    assert_eq!(ctx.cpu.read_fpscr().unwrap(), 0x00400011);
    assert_eq!(ctx.kernel.threads[0].worker_regs, interrupted);
    assert!(ctx.kernel.threads[0].worker_saved);
    assert!(!ctx.kernel.threads[0].parked_in_pump);
    assert!(wake_due_worker(&mut ctx).unwrap().is_none()); // main's quantum
    ctx.kernel.worker_preempt_after_ms = 0;
    assert_eq!(
        wake_due_worker(&mut ctx).unwrap(),
        Some(DispatchOutcome::JumpTo(thunk.thunk_va))
    );
    assert_eq!(read_guest_regs(ctx.cpu).unwrap(), interrupted);
    assert_eq!(ctx.cpu.read_fpscr().unwrap(), 0x00800012);
}

#[test]
fn live_wave_pcm_cache_detects_eight_bit_changes_and_reuses_readback() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let format = pocket_kernel::audio::GuestFormat {
        sample_rate: 48000,
        channels: 1,
        bits_per_sample: 8,
    };
    kernel.audio.open_wave_stream(1, format);
    kernel.wave_out.devices.insert(
        1,
        pocket_kernel::WaveOutDevice {
            format,
            callback_kind: WaveCallbackKind::None,
            callback_target: 0,
            instance: 0,
            owner_thread: 0,
            paused: false,
        },
    );
    kernel.audio.queue_wave_loop(1, vec![0; 4], u32::MAX);
    kernel.wave_out.live_loops.insert(
        1,
        pocket_kernel::LiveWaveLoop {
            hdr: 0,
            data: 0x1000,
            bytes: 4,
        },
    );
    cpu.write_mem(0x1000, &[128; 4]).unwrap();
    let tap = kernel.audio.tap();
    tap.drain_into(&mut []);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    refresh_wave_loops(&mut ctx).unwrap();
    refresh_wave_loops(&mut ctx).unwrap(); // warm both reusable buffers
    let cache_pointer = ctx.kernel.wave_out.loop_pcm_bytes[&1].as_ptr();
    let scratch_pointer = ctx.kernel.wave_out.loop_pcm_readback.as_ptr();
    refresh_wave_loops(&mut ctx).unwrap();
    assert_eq!(
        ctx.kernel.wave_out.loop_pcm_bytes[&1].as_ptr(),
        cache_pointer
    );
    assert_eq!(
        ctx.kernel.wave_out.loop_pcm_readback.as_ptr(),
        scratch_pointer
    );
    ctx.cpu.write_mem(0x1000, &[129; 4]).unwrap();
    refresh_wave_loops(&mut ctx).unwrap();
    let mut out = [0; 4];
    tap.drain_into(&mut out);
    assert_eq!(out, [256; 4]);
    // An in-place clear must be observed even without waveOutWrite.
    ctx.cpu.write_mem(0x1000, &[128; 4]).unwrap();
    refresh_wave_loops(&mut ctx).unwrap();
    tap.drain_into(&mut out);
    assert_eq!(out, [0; 4]);
    ctx.cpu.write_reg(ArmReg::R0, 1).unwrap();
    wave_out_close(&mut ctx).unwrap();
    assert!(!ctx.kernel.wave_out.loop_pcm_bytes.contains_key(&1));
}

#[test]
fn wave_loop_reads_live_guest_pcm_and_reset_keeps_mas_music() {
    const H: u32 = 0xdead4100;
    const HDR: u32 = 0x1100;
    const DATA: u32 = 0x1200;
    const POSITION: u32 = 0x1300;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let format = pocket_kernel::audio::GuestFormat {
        sample_rate: 48000,
        channels: 1,
        bits_per_sample: 16,
    };
    kernel.audio.open_wave_stream(H, format);
    kernel.wave_out.devices.insert(
        H,
        pocket_kernel::WaveOutDevice {
            format,
            callback_kind: WaveCallbackKind::None,
            callback_target: 0,
            instance: 0,
            owner_thread: 0,
            paused: false,
        },
    );
    let tap = kernel.audio.tap();
    tap.drain_into(&mut []);
    let mut hdr = [0u8; 32];
    hdr[..4].copy_from_slice(&DATA.to_le_bytes());
    hdr[4..8].copy_from_slice(&8u32.to_le_bytes());
    hdr[16..20].copy_from_slice(&0x0eu32.to_le_bytes()); // PREPARED|BEGIN|END
    hdr[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
    cpu.write_mem(HDR, &hdr).unwrap();
    cpu.write_mem(DATA, &[0; 8]).unwrap();
    let t = dummy_thunk();
    let run = |handler: fn(&mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError>,
               args: [u32; 3],
               cpu: &mut StubCpu,
               kernel: &mut KernelState| {
        cpu.write_reg(ArmReg::R0, args[0]).unwrap();
        cpu.write_reg(ArmReg::R1, args[1]).unwrap();
        cpu.write_reg(ArmReg::R2, args[2]).unwrap();
        let mut ctx = CallCtx {
            cpu,
            kernel,
            thunk: &t,
        };
        handler(&mut ctx).unwrap()
    };
    assert_eq!(
        run(wave_out_write, [H, HDR, 32], &mut cpu, &mut kernel),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(kernel.wave_out.loop_pcm_bytes.get(&H).unwrap(), &[0; 8]);
    let cached_pointer = kernel.wave_out.loop_pcm_bytes[&H].as_ptr();
    let written = kernel.audio.wave_written_samples(H);
    for _ in 0..3 {
        refresh_wave_loops(&mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &t,
        })
        .unwrap();
    }
    assert_eq!(kernel.wave_out.loop_pcm_bytes[&H].as_ptr(), cached_pointer);
    assert_eq!(kernel.audio.wave_written_samples(H), written);
    assert_eq!(cpu.read_mem(HDR + 16, 4).unwrap(), 0x1eu32.to_le_bytes());
    let mut initial = [1; 4];
    tap.drain_into(&mut initial);
    assert_eq!(initial, [0; 4]);
    let data: Vec<u8> = [1000i16, 2000, 3000, 4000]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    cpu.write_mem(DATA, &data).unwrap();
    cpu.write_mem(POSITION, &2u32.to_le_bytes()).unwrap();
    run(
        wave_out_get_position,
        [H, POSITION, 12],
        &mut cpu,
        &mut kernel,
    );
    assert_eq!(cpu.read_mem(POSITION + 4, 4).unwrap(), 4u32.to_le_bytes());
    kernel.audio.queue_mas_samples(123, format, &[10; 8]);
    let mut out = [0; 2];
    tap.drain_into(&mut out);
    assert_eq!(out, [1010, 2010]);
    assert_eq!(kernel.wave_out.pending.len(), 1); // loop is not WHDR_DONE
    assert_eq!(
        run(
            wave_out_unprepare_header,
            [H, HDR, 32],
            &mut cpu,
            &mut kernel
        ),
        DispatchOutcome::ReturnedR0(WAVERR_STILLPLAYING)
    );
    run(wave_out_reset, [H, 0, 0], &mut cpu, &mut kernel);
    assert!(kernel.wave_out.live_loops.is_empty());
    assert!(kernel.wave_out.loop_pcm_bytes.is_empty());
    assert!(kernel.wave_out.pending.is_empty());
    let flags = u32::from_le_bytes(cpu.read_mem(HDR + 16, 4).unwrap().try_into().unwrap());
    assert_eq!(flags & WHDR_INQUEUE, 0);
    assert_ne!(flags & WHDR_DONE, 0);
    tap.drain_into(&mut out);
    assert_eq!(out, [10, 10]); // music remains mixed after SFX reset
}

#[test]
fn mas_capability_query_preserves_non_dword_output() {
    const OUT: u32 = 0x1100;
    const RETURNED: u32 = 0x1200;
    const SP: u32 = 0x1800;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let handle = kernel.vfs.open("MAS1:", Access::ReadWrite, false).unwrap();
    let thunk = dummy_thunk();
    for len in [0u32, 1, 2, 3, 4, 8] {
        for initial in [0u8, 1, 0xa5] {
            let original = [initial; 8];
            cpu.write_mem(OUT, &original).unwrap();
            cpu.write_mem(RETURNED, &u32::MAX.to_le_bytes()).unwrap();
            cpu.write_reg(ArmReg::R0, handle).unwrap();
            cpu.write_reg(ArmReg::R1, 0x001d1030).unwrap();
            cpu.write_reg(ArmReg::R2, 0).unwrap();
            cpu.write_reg(ArmReg::R3, 0).unwrap();
            cpu.write_reg(ArmReg::Sp, SP).unwrap();
            let base = SP + cpu.stack_arg_offset();
            for (i, value) in [OUT, len, RETURNED, 0].iter().enumerate() {
                cpu.write_mem(base + i as u32 * 4, &value.to_le_bytes())
                    .unwrap();
            }
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            };
            assert!(matches!(
                device_io_control(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(1)
            ));
            let mut expected = original;
            if len == 4 {
                expected[..4].copy_from_slice(&1u32.to_le_bytes());
            }
            assert_eq!(cpu.read_mem(OUT, 8).unwrap(), expected);
            assert_eq!(cpu.read_mem(RETURNED, 4).unwrap(), 0u32.to_le_bytes());
        }
    }
}

#[test]
fn mas_start_returns_event_and_stream_wakes_refill_after_first_buffer() {
    const DATA: u32 = 0x1000;
    const OUT: u32 = 0x1e000;
    const RETURNED: u32 = 0x1e100;
    const SP: u32 = 0x1f000;
    // Build a valid MPEG-1 Layer III silent stream in memory: 128 kbps,
    // 44.1 kHz stereo, unpadded 417-byte frames, no bit reservoir.
    // The zero side information represents empty/silent granules.
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
    let bytes = frame.repeat(128);
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(DATA, 0x20000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(DATA, &bytes).unwrap();
    let handle = kernel.vfs.open("MAS1:", Access::ReadWrite, false).unwrap();
    let tap = kernel.audio.tap();
    tap.drain_into(&mut []); // deterministic playback, no device/thread
    let t = dummy_thunk();
    for (code, input, len, output, out_len) in [
        (0x001d0ff0u32, DATA, 32768u32, OUT, 4u32),
        (0x001d0ff4, DATA + 32768, bytes.len() as u32 - 32768, 0, 0),
    ] {
        cpu.write_reg(ArmReg::R0, handle).unwrap();
        cpu.write_reg(ArmReg::R1, code).unwrap();
        cpu.write_reg(ArmReg::R2, input).unwrap();
        cpu.write_reg(ArmReg::R3, len).unwrap();
        cpu.write_reg(ArmReg::Sp, SP).unwrap();
        let base = SP + cpu.stack_arg_offset();
        for (i, value) in [output, out_len, RETURNED, 0].iter().enumerate() {
            cpu.write_mem(base + i as u32 * 4, &value.to_le_bytes())
                .unwrap();
        }
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(
            device_io_control(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        if code == 0x001d0ff0 {
            assert_eq!(cpu.read_mem(RETURNED, 4).unwrap(), 4u32.to_le_bytes());
        }
    }
    let event = u32::from_le_bytes(cpu.read_mem(OUT, 4).unwrap().try_into().unwrap());
    assert_ne!(event, 0);
    assert!(!kernel.events.get(&event).unwrap().manual_reset);
    assert!(!kernel.events.get(&event).unwrap().signalled);
    // The first compressed buffer decodes to a known number of PCM samples.
    let mut reference = pocket_kernel::vfs::Vfs::new();
    let h = reference.open("MAS1:", Access::ReadWrite, false).unwrap();
    let _ = reference.feed_mp3_decoder_data(h, &bytes[..32768]);
    let first = reference.take_mp3_decoder_pcm(h).unwrap().2.len();
    let mut output = vec![0; first];
    tap.drain_into(&mut output);
    service_mas_audio(&mut kernel);
    assert!(kernel.events.get(&event).unwrap().signalled);
    assert_eq!(
        kernel.vfs.mp3_decoder_reply(handle, 0x001d1010, 4),
        4u32.to_le_bytes()
    );
    cpu.write_reg(ArmReg::R0, event).unwrap();
    cpu.write_reg(ArmReg::R1, 0).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(!kernel.events.get(&event).unwrap().signalled);
    let remaining = kernel
        .audio
        .mas_written_samples(kernel.vfs.mp3_stream_key(handle))
        - first as u64;
    tap.drain_into(&mut vec![0; remaining as usize]);
    service_mas_audio(&mut kernel);
    assert!(kernel.events.get(&event).unwrap().signalled);
    assert_eq!(
        kernel.vfs.mp3_decoder_reply(handle, 0x001d1010, 4),
        7u32.to_le_bytes()
    );
}

/// `MAS1:` is the Gizmondo's Micronas hardware MP3 decoder. Ball
/// Busters configures it with an IOCTL before streaming, and a
/// failure there makes it abandon its music player — leaving the
/// player object zeroed for its next use to dereference.
#[test]
fn mp3_decoder_ioctl_succeeds_and_reports_the_buffer_filled() {
    const OUT: u32 = 0x1000;
    const RETURNED: u32 = 0x1900;
    const SP: u32 = 0x1800;
    const OUT_LEN: u32 = 8;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    // Stale contents so a handler that answers TRUE without writing
    // is not mistaken for one that filled the buffer.
    cpu.write_mem(OUT, &[0xAA; OUT_LEN as usize]).unwrap();

    let handle = kernel.vfs.open("MAS1:", Access::Write, false).unwrap();
    assert!(kernel.vfs.is_mp3_decoder(handle));

    cpu.write_reg(ArmReg::R0, handle).unwrap();
    cpu.write_reg(ArmReg::R1, 0x0001_0000).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    cpu.write_reg(ArmReg::R3, 0).unwrap();
    cpu.write_reg(ArmReg::Sp, SP).unwrap();
    let base = SP + cpu.stack_arg_offset();
    for (i, v) in [OUT, OUT_LEN, RETURNED, 0].iter().enumerate() {
        cpu.write_mem(base + i as u32 * 4, &v.to_le_bytes())
            .unwrap();
    }
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        device_io_control(&mut c).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_mem(OUT, OUT_LEN).unwrap(), [0u8; OUT_LEN as usize]);
    assert_eq!(
        u32::from_le_bytes(cpu.read_mem(RETURNED, 4).unwrap().try_into().unwrap()),
        0
    );
    // And the writes the game follows up with are counted, not refused.
    assert_eq!(kernel.vfs.feed_mp3_decoder(handle, 417), Some(417));
}

#[test]
fn show_cursor_preserves_signed_counts_and_thread_isolation() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let call = |cpu: &mut StubCpu, kernel: &mut KernelState, show| {
        cpu.write_reg(ArmReg::R0, show).unwrap();
        let mut ctx = CallCtx {
            cpu,
            kernel,
            thunk: &thunk,
        };
        match show_cursor(&mut ctx).unwrap() {
            DispatchOutcome::ReturnedR0(value) => value as i32,
            other => panic!("unexpected cursor result: {other:?}"),
        }
    };
    assert_eq!(call(&mut cpu, &mut kernel, 0), -2);
    assert_eq!(call(&mut cpu, &mut kernel, 0), -3);
    assert_eq!(call(&mut cpu, &mut kernel, 1), -2);
    assert_eq!(call(&mut cpu, &mut kernel, 1), -1);
    assert_eq!(call(&mut cpu, &mut kernel, 1), 0);
    assert_eq!(call(&mut cpu, &mut kernel, 42), 1);
    kernel.current_thread = 1;
    assert_eq!(call(&mut cpu, &mut kernel, 1), 0);
    kernel.current_thread = 0;
    assert_eq!(call(&mut cpu, &mut kernel, 0), 0);
    assert_eq!(call(&mut cpu, &mut kernel, 0), -1);
}

#[test]
fn blocking_wait_delivers_wave_completion_and_restores_the_wait() {
    let (mut cpu, mut kernel, _) = crate::bluetooth::tests::setup();
    let t = dummy_thunk();
    let event = 0xdeade010;
    let proc = 0x3000;
    kernel.events.insert(
        event,
        pocket_kernel::EventObject {
            manual_reset: false,
            signalled: false,
        },
    );
    kernel.wave_out.callback_kind = WaveCallbackKind::Function;
    kernel.wave_out.devices.insert(
        FAKE_HWAVEOUT,
        pocket_kernel::WaveOutDevice {
            callback_kind: WaveCallbackKind::Function,
            callback_target: proc,
            instance: 0,
            owner_thread: 0,
            format: pocket_kernel::audio::GuestFormat::default(),
            paused: false,
        },
    );
    kernel
        .wave_out
        .pending
        .push_back(pocket_kernel::PendingWaveBuffer {
            handle: FAKE_HWAVEOUT,
            hdr: 0x1000,
            end_cursor: 0,
        });
    cpu.write_reg(ArmReg::R0, event).unwrap();
    cpu.write_reg(ArmReg::R1, u32::MAX).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x1200).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(proc)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), MM_WOM_DONE);
    ctx.kernel.events.get_mut(&event).unwrap().signalled = true;
    assert_eq!(
        wait_for_single_object(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::Sp).unwrap(), 0x4000);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x1200);
    assert!(!ctx.kernel.events.get(&event).unwrap().signalled);
}

#[test]
fn sleep_delivers_wave_out_callback_and_survives_a_nested_sleep() {
    wave_callback_sleep_roundtrip(0);
}

#[test]
fn positive_main_sleep_preserves_duration_through_nested_wave_callback() {
    wave_callback_sleep_roundtrip(20);
}

fn wave_callback_sleep_roundtrip(ms: u32) {
    const HDR: u32 = 0x1000;
    const PROC: u32 = 0x4000;
    const INSTANCE: u32 = 0x5001_0000;
    const CALL_SP: u32 = 0x7800;
    const CALL_LR: u32 = 0xDEAD_BEEF;
    /// What the guest's `waveOutProc` pushes before its own
    /// `Sleep(0)`: Zuma's is `push {r4, r5, lr}`.
    const CALLBACK_PUSH: u32 = 12;

    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x7000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    kernel.wave_out.handle = FAKE_HWAVEOUT;
    kernel.wave_out.callback_kind = pocket_kernel::WaveCallbackKind::Function;
    kernel.wave_out.callback_target = PROC;
    kernel.wave_out.instance = INSTANCE;
    kernel.wave_out.devices.insert(
        FAKE_HWAVEOUT,
        pocket_kernel::WaveOutDevice {
            callback_kind: pocket_kernel::WaveCallbackKind::Function,
            callback_target: PROC,
            instance: INSTANCE,
            owner_thread: 0,
            format: pocket_kernel::audio::GuestFormat::default(),
            paused: false,
        },
    );
    // A buffer whose samples have already played: the host cursor
    // starts at zero, so this is due the moment anyone asks.
    kernel
        .wave_out
        .pending
        .push_back(pocket_kernel::PendingWaveBuffer {
            handle: FAKE_HWAVEOUT,
            hdr: HDR,
            end_cursor: 0,
        });

    let t = dummy_thunk();
    let call_sleep = |cpu: &mut StubCpu, kernel: &mut KernelState| {
        let mut c = CallCtx {
            cpu,
            thunk: &t,
            kernel,
        };
        sleep(&mut c).unwrap()
    };

    // The guest sleeps inside its spin loop.
    cpu.write_reg(ArmReg::R0, ms).unwrap();
    cpu.write_reg(ArmReg::Sp, CALL_SP).unwrap();
    cpu.write_reg(ArmReg::Lr, CALL_LR).unwrap();
    let outcome = call_sleep(&mut cpu, &mut kernel);
    assert_eq!(outcome, DispatchOutcome::JumpTo(PROC));
    assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), FAKE_HWAVEOUT);
    assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), MM_WOM_DONE);
    assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), INSTANCE);
    assert_eq!(cpu.read_reg(ArmReg::R3).unwrap(), HDR);
    // The callback must land back in our thunk, on a stack that has
    // room for the fifth argument.
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), t.thunk_va);
    assert_eq!(
        cpu.read_reg(ArmReg::Sp).unwrap(),
        CALL_SP - WAVE_PROC_STACK_BYTES
    );
    let flags = u32::from_le_bytes(cpu.read_mem(HDR + 16, 4).unwrap().try_into().unwrap());
    assert_eq!(flags & WHDR_DONE, WHDR_DONE, "the guest polls this bit");
    assert!(kernel.wave_out.pending.is_empty());

    // Another thread has a higher stack. It must not be mistaken for
    // the callback returning, even when it enters the same Sleep thunk.
    kernel.current_thread = 1;
    cpu.write_reg(ArmReg::Sp, CALL_SP + 0x100).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x6666).unwrap();
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    {
        let mut c = CallCtx {
            cpu: &mut cpu,
            thunk: &t,
            kernel: &mut kernel,
        };
        assert_eq!(wave_out_enter_callback(&mut c, t.thunk_va).unwrap(), None);
    }
    assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), CALL_SP + 0x100);
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x6666);
    assert!(kernel.wave_out.function_frame.is_some());
    kernel.current_thread = 0;

    // `waveOutProc` now calls `Sleep(0)` itself, one frame deeper.
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    cpu.write_reg(ArmReg::Sp, CALL_SP - WAVE_PROC_STACK_BYTES - CALLBACK_PUSH)
        .unwrap();
    cpu.write_reg(ArmReg::Lr, 0x4444).unwrap();
    let outcome = call_sleep(&mut cpu, &mut kernel);
    assert_eq!(outcome, DispatchOutcome::ReturnedR0(0));
    assert!(
        kernel.wave_out.function_frame.is_some(),
        "the interrupted call must still be on record"
    );
    assert_eq!(
        cpu.read_reg(ArmReg::Lr).unwrap(),
        0x4444,
        "restoring here would strand the running callback"
    );

    // `waveOutProc` returns: its `pop` leaves SP where we set it up
    // and PC at our thunk, and R0..R3 hold its result.
    cpu.write_reg(ArmReg::Sp, CALL_SP - WAVE_PROC_STACK_BYTES)
        .unwrap();
    for (i, reg) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .enumerate()
    {
        cpu.write_reg(reg, 0xBADD_0000 + i as u32).unwrap();
    }
    let outcome = call_sleep(&mut cpu, &mut kernel);
    if ms == 0 {
        assert_eq!(outcome, DispatchOutcome::ReturnedR0(0));
    } else {
        assert_eq!(outcome, DispatchOutcome::JumpTo(t.thunk_va));
        let deadline = kernel.wait_deadlines[&(0, t.thunk_va, CALL_SP)];
        assert!(deadline > monotonic_ms());
        kernel
            .wait_deadlines
            .insert((0, t.thunk_va, CALL_SP), monotonic_ms());
        assert_eq!(
            call_sleep(&mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(kernel.wait_deadlines.is_empty());
    }
    assert!(kernel.wave_out.function_frame.is_none());
    // The detour has to be invisible to the interrupted `Sleep`.
    assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), CALL_SP);
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), CALL_LR);
    assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), ms);
}

/// A frontend sends one `KeyDown` per press, so without the repeat
/// pump a game that steers from `WM_KEYDOWN` moves exactly one step
/// however long the user holds the key — the reason JumpyBall was
/// playable in its menu and not in its game.
#[test]
fn a_held_key_repeats_wm_keydown_until_it_is_released() {
    const VK_LEFT_CODE: u32 = 0x25;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };

    c.kernel.pending_input.push_back(InputEvent::KeyDown {
        vk: VK_LEFT_CODE as u16,
    });
    let (_, msg, wp, lp) = next_message_if_due(&mut c).expect("the press itself");
    assert_eq!((msg, wp, lp), (WM_KEYDOWN, VK_LEFT_CODE, 0x014b_0001));
    assert_eq!(c.kernel.held_keys(), &[VK_LEFT_CODE as u16]);
    // A tap that is released inside the initial delay must stay a
    // single `WM_KEYDOWN`, so nothing repeats yet.
    assert_eq!(key_repeat_if_due(&mut c), None);
    // And the delay has to outlast a deliberate tap: a keyboard or
    // touchscreen press lasts 100-250 ms, and JumpyBall steps its
    // menu once per `WM_KEYDOWN`, so a shorter delay overshoots the
    // row the user aimed at.
    let delay = KernelState::KEY_REPEAT_DELAY_MS;
    assert!(delay >= 300, "a tap must finish before the first repeat");

    // Make the repeat due instead of sleeping through the delay.
    c.kernel.force_repeat_deadline(monotonic_ms());
    let (_, msg, wp, lp) = next_message_if_due(&mut c).expect("a repeat");
    assert_eq!((msg, wp), (WM_KEYDOWN, VK_LEFT_CODE));
    assert_eq!(
        lp & 0x4000_0000,
        0x4000_0000,
        "a repeat sets lParam bit 30 so a game can filter it"
    );

    c.kernel.pending_input.push_back(InputEvent::KeyUp {
        vk: VK_LEFT_CODE as u16,
    });
    let (_, msg, ..) = next_message_if_due(&mut c).expect("the release");
    assert_eq!(msg, WM_KEYUP);
    assert!(c.kernel.held_keys().is_empty());
    c.kernel.force_repeat_deadline(monotonic_ms());
    assert_eq!(
        key_repeat_if_due(&mut c),
        None,
        "a released key must never repeat again"
    );
}

#[test]
fn foreground_transfer_cancels_the_launch_keys_repeat() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.kernel
        .pending_input
        .push_back(InputEvent::KeyDown { vk: 13 });
    let (_, msg, vk, _) = next_message_if_due(&mut ctx).unwrap();
    assert_eq!((msg, vk), (WM_KEYDOWN, 13));
    ctx.kernel.force_repeat_deadline(monotonic_ms());
    ctx.kernel.reset_foreground_input();
    assert!(!ctx.kernel.pressed_keys[13]);
    assert_eq!(key_repeat_if_due(&mut ctx), None);
}

#[test]
fn pending_key_releases_override_old_state_and_ignore_other_keys() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    c.kernel.pressed_keys[0x25] = true;
    assert_eq!(key_state_value(&mut c, 0x25), 0x8000);
    c.kernel
        .pending_input
        .push_back(InputEvent::KeyUp { vk: 0x25 });
    assert_eq!(
        key_state_value(&mut c, 0x25),
        0,
        "release wins before message delivery"
    );
    assert_eq!(
        key_state_value(&mut c, 0x27),
        0,
        "release must not press an unrelated key"
    );
    c.kernel
        .pending_input
        .push_back(InputEvent::KeyDown { vk: 0x25 });
    c.kernel
        .pending_input
        .push_back(InputEvent::KeyDown { vk: 0x27 });
    assert_eq!(
        key_state_value(&mut c, 0x25),
        0x8000,
        "another press must not hide this press"
    );
    c.kernel
        .pending_input
        .push_back(InputEvent::KeyUp { vk: 0x27 });
    assert_eq!(key_state_value(&mut c, 0x25), 0x8000);
    assert_eq!(key_state_value(&mut c, 0x27), 0);
    c.kernel
        .pending_input
        .push_back(InputEvent::KeyDown { vk: 0xc1 });
    assert_eq!(key_state_value(&mut c, 0xd1), 0x8000);
    c.kernel
        .pending_input
        .push_back(InputEvent::KeyUp { vk: 0xd1 });
    assert_eq!(key_state_value(&mut c, 0xc1), 0);
    assert_eq!(key_state_value(&mut c, u32::MAX), 0);
}

#[test]
fn modifier_polling_accepts_generic_buttons_and_preserves_side_releases() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    for (generic, left, right) in [(0x10, 0xa0, 0xa1), (0x11, 0xa2, 0xa3), (0x12, 0xa4, 0xa5)] {
        c.kernel.pending_input.clear();
        c.kernel
            .pending_input
            .push_back(InputEvent::KeyDown { vk: generic });
        assert_eq!(key_state_value(&mut c, left), 0x8000);
        assert_eq!(key_state_value(&mut c, right), 0x8000);
        c.kernel
            .pending_input
            .push_back(InputEvent::KeyUp { vk: generic });
        assert_eq!(key_state_value(&mut c, left), 0);
        c.kernel.pending_input.clear();
        c.kernel.pressed_keys[left as usize] = true;
        assert_eq!(key_state_value(&mut c, generic.into()), 0x8000);
        assert_eq!(key_state_value(&mut c, right), 0);
        c.kernel
            .pending_input
            .push_back(InputEvent::KeyDown { vk: right as u16 });
        c.kernel
            .pending_input
            .push_back(InputEvent::KeyUp { vk: left as u16 });
        assert_eq!(key_state_value(&mut c, left), 0);
        assert_eq!(key_state_value(&mut c, generic.into()), 0x8000);
        c.kernel
            .pending_input
            .push_back(InputEvent::KeyUp { vk: right as u16 });
        assert_eq!(key_state_value(&mut c, generic.into()), 0);
        c.kernel.pressed_keys[left as usize] = false;
    }
}

#[test]
fn delayed_keyboard_repeat_does_not_deliver_a_catchup_burst() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &t,
    };
    c.kernel.hold_key(0x25, 0);
    let now = monotonic_ms();
    c.kernel.force_repeat_deadline(now.saturating_sub(80));
    assert!(key_repeat_if_due(&mut c).is_some());
    assert!(
        c.kernel.key_repeat_deadline().unwrap()
            >= now.saturating_add(KernelState::KEY_REPEAT_INTERVAL_MS)
    );
}

#[test]
fn memset_growing_scratch_is_filled_with_the_new_value() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 4096, Prot::ALL).unwrap();
    let mut scratch = vec![0x11; 4];
    cpu.fill_mem(0x1000, 0x22, 8, &mut scratch).unwrap();
    cpu.fill_mem(0x1000, 0x33, 3, &mut scratch).unwrap();
    assert_eq!(
        cpu.read_mem(0x1000, 8).unwrap(),
        [0x33, 0x33, 0x33, 0x22, 0x22, 0x22, 0x22, 0x22]
    );
}

/// Two keys held at once is a diagonal on the D-pad; both have to
/// keep repeating, not just whichever was pressed first.
#[test]
fn two_held_keys_repeat_round_robin() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let t = dummy_thunk();
    let mut c = CallCtx {
        cpu: &mut cpu,
        thunk: &t,
        kernel: &mut kernel,
    };
    c.kernel.hold_key(0x25, 0);
    c.kernel.hold_key(0x26, 0);
    c.kernel.force_repeat_deadline(monotonic_ms());

    let first = key_repeat_if_due(&mut c).expect("first repeat");
    let second = key_repeat_if_due(&mut c).expect("second repeat");
    assert_eq!(first.1, 0x25);
    assert_eq!(second.1, 0x26);
    // The interval is only charged once both have had their turn.
    assert_eq!(c.kernel.repeat_cursor(), 0);
    assert!(c.kernel.key_repeat_deadline().unwrap() >= monotonic_ms());
}
fn tls_test_call(
    cpu: &mut StubCpu,
    kernel: &mut KernelState,
    handler: fn(&mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError>,
    args: &[u32],
) -> u32 {
    for (index, value) in args.iter().enumerate() {
        cpu.write_reg(
            [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3][index],
            *value,
        )
        .unwrap();
    }
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu,
        kernel,
        thunk: &thunk,
    };
    let DispatchOutcome::ReturnedR0(value) = handler(&mut ctx).unwrap() else {
        panic!()
    };
    value
}
fn tls_test_cpu() -> StubCpu {
    let mut cpu = StubCpu::new();
    cpu.map_region(
        pocket_kernel::USER_KDATA_PAGE_BASE,
        4096,
        Prot::READ | Prot::WRITE,
    )
    .unwrap();
    cpu
}

#[test]
fn tls_call_and_named_imports_share_slots() {
    let mut cpu = tls_test_cpu();
    let mut kernel = fresh_kernel();
    let first = tls_test_call(&mut cpu, &mut kernel, tls_call, &[0, 0]);
    let second = tls_test_call(&mut cpu, &mut kernel, tls_call, &[0, 0]);
    assert_ne!(first, second);
    tls_test_call(&mut cpu, &mut kernel, tls_set_value, &[first, 0x1234]);
    assert_eq!(
        tls_test_call(&mut cpu, &mut kernel, tls_get_value, &[second]),
        0
    );
    assert_eq!(
        tls_test_call(&mut cpu, &mut kernel, tls_call, &[1, first]),
        1
    );
    assert_eq!(tls_test_call(&mut cpu, &mut kernel, tls_alloc, &[]), first);
    assert_eq!(
        tls_test_call(&mut cpu, &mut kernel, tls_get_value, &[first]),
        0
    );
}

#[test]
fn copy_and_registry_flush_failures_are_real_guest_return_values() {
    use pocket_kernel::Dispatcher;
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let mut dispatcher = crate::WinCeDispatcher::new();
    let mut thunk = dummy_thunk();
    thunk.dll = "coredll.dll".into();
    thunk.binding = ImportBinding::Name("CopyFileW".into());
    thunk.friendly_name = Some("CopyFileW".into());
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(kernel.recorded_error(0), Some(87));
    thunk.binding = ImportBinding::Name("RegFlushKey".into());
    thunk.friendly_name = Some("RegFlushKey".into());
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(6)
    );
    assert_eq!(kernel.recorded_error(0), Some(87));
    cpu.write_reg(ArmReg::R0, 0x80000001).unwrap();
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn pocketpc_child_registry_write_survives_parent_exit() {
    use pocket_kernel::registry::RegistryValue;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("registry-pocketpc.json");
    let mut parent = fresh_kernel();
    assert!(parent.configure_memory_division(None));
    parent.registry.configure_persistence(&path).unwrap();

    let (process, _) = parent.object_handles.new_child().unwrap();
    let mut child = fresh_kernel();
    child
        .attach_handle_context(parent.child_handle_context(process).unwrap())
        .unwrap();
    assert!(child.configure_memory_division(None));
    child.registry.configure_persistence(&path).unwrap();

    let key = r"HKLM\SOFTWARE\Ionside\Argentum";
    let value = RegistryValue::Sz("example serial".into());
    assert!(child.registry.set_value(key, "serial", value.clone()));
    child.registry.flush().unwrap();
    drop(child);
    parent.registry.flush().unwrap();
    assert_eq!(parent.registry.value(key, "serial"), Some(value.clone()));

    let mut restarted = fresh_kernel();
    restarted.registry.configure_persistence(&path).unwrap();
    assert_eq!(restarted.registry.value(key, "serial"), Some(value));
}

#[test]
fn timers_keep_windows_and_threads_separate_and_coalesce_overdue_ticks() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    // Exercise due/coalescing explicitly below. A long rearm interval avoids
    // wall-clock flakiness when parallel tests or CI deschedule this thread.
    for (hwnd, id) in [(FAKE_HWND, 12), (0, 12), (FAKE_HWND, 13)] {
        assert_eq!(
            tls_test_call(&mut cpu, &mut kernel, set_timer, &[hwnd, id, 60_000, 0]),
            id
        );
    }
    kernel.current_thread = 1;
    tls_test_call(&mut cpu, &mut kernel, set_timer, &[0, 12, 60_000, 0]);
    assert_eq!(kernel.timers.len(), 4);
    kernel.current_thread = 0;
    assert_eq!(
        tls_test_call(&mut cpu, &mut kernel, kill_timer, &[0, 12]),
        1
    );
    assert_eq!(
        tls_test_call(&mut cpu, &mut kernel, kill_timer, &[0, 12]),
        0
    );
    assert!(kernel.timers.contains_key(&(1, 0, 12)));
    for timer in kernel.timers.values_mut() {
        timer.1 = 0;
    }
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert!(timer_message_if_due(&mut ctx, false).is_some());
    assert!(timer_message_if_due(&mut ctx, false).is_some());
    assert!(timer_message_if_due(&mut ctx, true).is_some());
    assert!(timer_message_if_due(&mut ctx, true).is_some());
    assert!(timer_message_if_due(&mut ctx, true).is_none());
    ctx.kernel.current_thread = 1;
    assert_eq!(
        timer_message_if_due(&mut ctx, true),
        Some((0, WM_TIMER, 12, 0))
    );
}

#[test]
fn classic_window_timer_skips_missed_ticks_and_preserves_phase() {
    assert_eq!(coalesced_timer_deadline(10, 4, 10), 14);
    assert_eq!(coalesced_timer_deadline(10, 4, 24), 26);
    assert_eq!(coalesced_timer_deadline(10, 4, 26), 30);
}

#[test]
fn timer_callback_dispatch_receives_timestamp_and_restores_call_frame() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 4096, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    write_synthetic_msg_for_hwnd(&mut cpu, 0x1000, 0, WM_TIMER, 77, 0x4000).unwrap();
    cpu.write_mem(0x1010, &1234u32.to_le_bytes()).unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    cpu.write_reg(ArmReg::Sp, 0x1800).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x9000).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x4000)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_TIMER);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), 77);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), 1234);
    assert_eq!(
        dispatch_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x1000);
    assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x9000);
    assert!(ctx.kernel.message_frames.is_empty());
}

#[test]
fn tls_switch_preserves_inline_writes_and_zero_initializes_new_threads() {
    let mut cpu = tls_test_cpu();
    let mut k = fresh_kernel();
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_alloc, &[]), 0);
    // CRT can bypass TlsSetValue through KData.lpvTls.
    cpu.write_mem(
        pocket_kernel::USER_KDATA_TLS_ARRAY_VA,
        &0xaabbccddu32.to_le_bytes(),
    )
    .unwrap();
    k.current_thread = 1;
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_get_value, &[0]), 0);
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_set_value, &[0, 11]), 1);
    k.current_thread = 2;
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_get_value, &[0]), 0);
    tls_test_call(&mut cpu, &mut k, tls_set_value, &[0, 22]);
    for (thread, expected) in [(0, 0xaabbccdd), (1, 11), (2, 22), (0, 0xaabbccdd)] {
        k.current_thread = thread;
        k.sync_thread_tls(&mut cpu).unwrap();
        assert_eq!(
            u32::from_le_bytes(
                cpu.read_mem(pocket_kernel::USER_KDATA_TLS_ARRAY_VA, 4)
                    .unwrap()
                    .try_into()
                    .unwrap()
            ),
            expected
        );
    }
}

#[test]
fn tls_free_and_reallocation_clear_values_in_every_thread() {
    let mut cpu = tls_test_cpu();
    let mut k = fresh_kernel();
    tls_test_call(&mut cpu, &mut k, tls_alloc, &[]);
    for thread in 0..3 {
        k.current_thread = thread;
        tls_test_call(&mut cpu, &mut k, tls_set_value, &[0, 99]);
    }
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_free, &[0]), 1);
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_free, &[0]), 0);
    assert_eq!(k.recorded_error(2), Some(87));
    // Even a range-valid write into a free slot cannot contaminate a new allocation.
    k.current_thread = 1;
    tls_test_call(&mut cpu, &mut k, tls_set_value, &[0, 88]);
    k.current_thread = 0;
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_alloc, &[]), 0);
    for thread in 0..3 {
        k.current_thread = thread;
        assert_eq!(tls_test_call(&mut cpu, &mut k, tls_get_value, &[0]), 0);
    }
}

#[test]
fn tls_exhaustion_range_errors_and_last_error_follow_ce() {
    let mut cpu = tls_test_cpu();
    let mut k = fresh_kernel();
    k.set_last_error(123);
    for slot in 0..64 {
        assert_eq!(tls_test_call(&mut cpu, &mut k, tls_alloc, &[]), slot);
    }
    assert_eq!(k.recorded_error(0), Some(123));
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_alloc, &[]), u32::MAX);
    assert_eq!(k.recorded_error(0), Some(8));
    for slot in [64, u32::MAX] {
        for handler in [tls_get_value, tls_set_value, tls_free] {
            assert_eq!(tls_test_call(&mut cpu, &mut k, handler, &[slot, 77]), 0);
            assert_eq!(k.recorded_error(0), Some(87));
        }
    }
    for slot in 0..64 {
        assert_eq!(tls_test_call(&mut cpu, &mut k, tls_free, &[slot]), 1);
    }
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_set_value, &[63, 77]), 1);
    assert_eq!(k.recorded_error(0), Some(87)); // Successful Set preserves the error.
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_get_value, &[63]), 77);
    assert_eq!(k.recorded_error(0), Some(0));
    k.current_thread = 1;
    k.set_last_error(91);
    assert_eq!(tls_test_call(&mut cpu, &mut k, tls_get_value, &[63]), 0);
    assert_eq!(k.recorded_error(1), Some(0));
    assert_eq!(k.recorded_error(0), Some(0));
}

#[test]
fn tls_failed_guest_write_does_not_consume_an_index() {
    let mut cpu = StubCpu::new();
    let mut k = fresh_kernel();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &thunk,
    };
    assert!(tls_alloc(&mut ctx).is_err());
    assert_eq!(ctx.kernel.allocated_tls_slots(), 0);
}

#[test]
fn tls_cleanup_drops_dead_snapshots_without_freeing_pointees() {
    let mut cpu = tls_test_cpu();
    let mut k = fresh_kernel();
    tls_test_call(&mut cpu, &mut k, tls_alloc, &[]);
    let pointee = k.heap.alloc(16).unwrap();
    tls_test_call(&mut cpu, &mut k, tls_set_value, &[0, pointee]);
    k.current_thread = 1;
    k.sync_thread_tls(&mut cpu).unwrap();
    assert!(k.has_saved_tls_window(0));
    k.main_thread.exit_code = Some(11);
    k.reclaim_finished_stacks(&mut cpu).unwrap();
    assert!(!k.has_saved_tls_window(0));
    assert_eq!(k.heap.msize(pointee), Some(16));
    // A dead outgoing owner must not be saved again on the next switch.
    k.current_thread = 0;
    k.sync_thread_tls(&mut cpu).unwrap();
    k.current_thread = 1;
    k.sync_thread_tls(&mut cpu).unwrap();
    assert!(!k.has_saved_tls_window(0));
    k.record_process_exit(0);
    assert!(k.saved_tls_windows() == 0);
    assert_eq!(k.allocated_tls_slots(), 0);
}

#[test]
fn wait_parameter_failures_set_error_without_consuming_signals() {
    let mut cpu = StubCpu::new();
    let mut k = fresh_kernel();
    for args in [
        [0, 0x1000, 0, 0],
        [65, 0x1000, 0, 0],
        [1, 0, 0, 0],
        [1, 0x12345000, 0, 0],
    ] {
        assert_eq!(
            tls_test_call(&mut cpu, &mut k, wait_for_multiple_objects, &args),
            u32::MAX
        );
        assert_eq!(k.recorded_error(0), Some(87));
    }
    cpu.map_region(0x1000, 4096, Prot::READ | Prot::WRITE)
        .unwrap();
    for handle in [0u32, u32::MAX] {
        cpu.write_mem(0x1000, &handle.to_le_bytes()).unwrap();
        assert_eq!(
            tls_test_call(
                &mut cpu,
                &mut k,
                wait_for_multiple_objects,
                &[1, 0x1000, 0, 0]
            ),
            u32::MAX
        );
        assert_eq!(k.recorded_error(0), Some(6));
        assert_eq!(
            tls_test_call(&mut cpu, &mut k, wait_for_single_object, &[handle, 0]),
            u32::MAX
        );
        assert_eq!(k.recorded_error(0), Some(6));
    }
    k.current_thread = 1;
    tls_test_call(&mut cpu, &mut k, wait_for_multiple_objects, &[0, 0, 0, 0]);
    assert_eq!(k.recorded_error(1), Some(87));
    assert_eq!(k.recorded_error(0), Some(6));
    struct NoRam;
    impl pocket_cpu::image_pages::ImagePageBudget for NoRam {
        fn acquire(&self) -> bool {
            false
        }
        fn release(&self) {
            panic!("an unacquired page must not be refunded");
        }
    }
    cpu.map_image_region(
        0x2000,
        4096,
        Prot::READ,
        &[0; 4],
        std::sync::Arc::new(NoRam),
    )
    .unwrap();
    cpu.write_reg(ArmReg::R0, 1).unwrap();
    cpu.write_reg(ArmReg::R1, 0x2000).unwrap();
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    cpu.write_reg(ArmReg::R3, 0).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &thunk,
    };
    assert!(matches!(
        wait_for_multiple_objects(&mut ctx),
        Err(KernelError::Cpu(pocket_cpu::CpuError::ImageOutOfMemory {
            va: 0x2000
        }))
    ));
    assert_eq!(ctx.kernel.recorded_error(1), Some(87));
}

#[test]
fn explicit_empty_class_does_not_match_an_unreadable_pointer() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.map_region(0x10000, 0x4000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x13000).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let mut fields = [0; 10];
    fields[1] = 0x1234_5678;
    fields[9] = 0x11000;
    ctx.cpu.write_reg(ArmReg::R1, fields[9]).unwrap();
    assert_eq!(
        create_window_ex_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    let atom = register_window_class(&mut ctx, fields, None).unwrap();
    assert_ne!(atom, 0);
    ctx.cpu.write_reg(ArmReg::R1, 0x15100).unwrap();
    assert_eq!(
        create_window_ex_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    ctx.cpu.write_reg(ArmReg::R1, fields[9]).unwrap();
    assert_eq!(
        create_window_ex_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(fields[1])
    );
}

#[test]
fn clearfp_returns_previous_exceptions_and_preserves_controls() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let controls = 0x01c0_1f80;
    cpu.write_fpscr(controls | 3).unwrap();
    for (name, expected) in [("_statusfp", 0x18), ("_clearfp", 0x18), ("_clearfp", 0)] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                name,
                &[]
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
    assert_eq!(cpu.read_fpscr().unwrap(), controls);
}

#[test]
fn destroy_dsa_accepts_null_and_releases_both_blocks_once() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let DispatchOutcome::ReturnedR0(handle) = call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "DSA_Create",
        &[4, 0],
    ) else {
        panic!()
    };
    assert_ne!(handle, 0);
    assert_eq!(cpu.read_u32_le(handle + 16).unwrap(), 1);
    let DispatchOutcome::ReturnedR0(data) = call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "LocalAlloc",
        &[0, 16],
    ) else {
        panic!()
    };
    assert_ne!(data, 0);
    cpu.write_mem(handle + 4, &data.to_le_bytes()).unwrap();
    cpu.write_mem(handle + 8, &4u32.to_le_bytes()).unwrap();
    for (ptr, expected) in [(0, 1), (handle, 1), (handle, 0)] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "DSA_Destroy",
                &[ptr]
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
    assert_eq!(kernel.heap.msize(handle), None);
    assert_eq!(kernel.heap.msize(data), None);
}

#[test]
fn locale_validation_requires_an_image_and_a_valid_index() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wince.nls");
    let mut table: Vec<_> = [2u32, 1, 3, 0, 0, 0x40c, 36, 0x407, 40, 0, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    std::fs::write(&path, &table).unwrap();
    kernel.vfs.mount_read_only(r"\Windows\", dir.path());
    let mut check = |version, id, flags, expected| {
        kernel.ce_version = version;
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "IsValidLocale",
                &[id, flags]
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    };
    for version in [(3, 0, 0), (4, 20, 0), (6, 0, 0)] {
        for (id, flags, expected) in [(0x40c, 1, 1), (0x407, 2, 1), (0x409, 1, 0), (0x40c, 3, 0)] {
            check(Some(version), id, flags, expected);
        }
    }
    check(None, 0x40c, 1, 0);
    check(Some((2, 11, 0)), 0x40c, 1, 0);
    // A match in the first entry must not hide a corrupt second offset.
    for index in [4, 8, 32] {
        let saved = table[index];
        table[index] = 0;
        std::fs::write(&path, &table).unwrap();
        check(Some((3, 0, 0)), 0x40c, 1, 0);
        check(Some((3, 0, 0)), 0x409, 1, 1);
        table[index] = saved;
    }
}

#[test]
fn busy_worker_yields_only_for_a_due_function_callback_and_keeps_its_call() {
    let mut cpu = StubCpu::new();
    let mut kernel = fresh_kernel();
    let mut worker = GuestThread::new(
        0x10000, 0, 0x20000, 0x1000, 0x30000, 0x40000, 0xdead7c00, [0; 17],
    );
    worker.started = true;
    worker.saved_regs[15] = 0x70001000;
    kernel.threads.push(worker);
    kernel.current_thread = 1;
    cpu.write_reg(ArmReg::Pc, 0x10200).unwrap();
    cpu.write_reg(ArmReg::R0, 77).unwrap();
    let format = pocket_kernel::audio::GuestFormat::default();
    kernel.audio.open_wave_stream(1, format);
    let tap = kernel.audio.tap();
    let mut out = [0i16; 8];
    tap.drain_into(&mut out);
    kernel.audio.push_wave_samples(1, &[1; 8]);
    kernel.wave_out.devices.insert(
        1,
        pocket_kernel::WaveOutDevice {
            callback_kind: WaveCallbackKind::Function,
            callback_target: 0x12000,
            instance: 0,
            owner_thread: 1,
            format,
            paused: false,
        },
    );
    kernel
        .wave_out
        .pending
        .push_back(pocket_kernel::PendingWaveBuffer {
            handle: 1,
            hdr: 0,
            end_cursor: 8,
        });
    let mut schedule = |k: &mut pocket_kernel::KernelState| {
        k.worker_preempt_after_ms = 0;
        schedule_cpu_quantum(&mut cpu, k).unwrap()
    };
    assert_eq!(schedule(&mut kernel), None);
    tap.drain_into(&mut out);
    kernel.wave_out.devices.get_mut(&1).unwrap().paused = true;
    assert_eq!(schedule(&mut kernel), None);
    kernel.wave_out.devices.get_mut(&1).unwrap().paused = false;
    kernel.wave_out.devices.get_mut(&1).unwrap().callback_kind = WaveCallbackKind::Event;
    assert_eq!(schedule(&mut kernel), None);
    kernel.wave_out.devices.get_mut(&1).unwrap().callback_kind = WaveCallbackKind::Function;
    assert_eq!(schedule(&mut kernel), Some(0x70001000));
    assert_eq!(kernel.current_thread, 0);
    assert_eq!(kernel.threads[0].worker_regs[0], 77);
    assert_eq!(kernel.threads[0].worker_regs[15], 0x10200);
    assert_eq!(kernel.wave_out.pending.len(), 1);
    assert!(kernel.wave_out.function_done.is_empty());
}

#[test]
fn process_index_round_trips_local_identity_and_rejects_unknown_ids() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let pid = kernel.object_handles.process_id();
    let thunk = thunk_at(0x70001000);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for id in [pid, pocket_kernel::CE_CURRENT_PROCESS_HANDLE] {
        ctx.cpu.write_reg(ArmReg::R0, id).unwrap();
        assert!(matches!(
            get_process_index_from_id(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        ));
    }
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert!(
        matches!(get_process_id_from_index(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(id) if id==pid)
    );
    ctx.cpu.write_reg(ArmReg::R0, 0x12345678).unwrap();
    assert!(matches!(
        get_process_index_from_id(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(u32::MAX)
    ));
    assert!(matches!(
        get_process_id_from_index(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    ));
}

#[test]
fn window_proc_resolves_only_unmapped_local_arm_code_aliases() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.image_base = 0x10000;
    kernel.image_size = 0x3000;
    cpu.map_region(0x11000, 0x1000, Prot::READ | Prot::EXEC)
        .unwrap();
    cpu.map_region(0x12000, 0x1000, Prot::READ).unwrap();
    cpu.map_region(0x13000, 0x1000, Prot::READ | Prot::EXEC)
        .unwrap();
    let thunk = thunk_at(0x70001000);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 0x02011000).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 23).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 24).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 25).unwrap();
    ctx.cpu.write_mem(0x9000, &26u32.to_le_bytes()).unwrap();
    assert!(matches!(
        call_window_proc_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x11000)
    ));
    for (reg, expected) in [
        (ArmReg::R0, 23),
        (ArmReg::R1, 24),
        (ArmReg::R2, 25),
        (ArmReg::R3, 26),
    ] {
        assert_eq!(ctx.cpu.read_reg(reg).unwrap(), expected);
    }
    assert_eq!(local_callback_address(&ctx, 0x02011003), 0x11003);
    for address in [0, 0x11000, 0x04011000, 0x02011002, 0x02012000, 0x02013000] {
        assert_eq!(local_callback_address(&ctx, address), address);
    }
    ctx.kernel.ce_version = Some((6, 0, 0));
    assert_eq!(local_callback_address(&ctx, 0x02011000), 0x02011000);
    ctx.kernel.ce_version = Some((5, 0, 0));
    ctx.cpu.map_region(0x02011000, 0x1000, Prot::READ).unwrap();
    assert_eq!(local_callback_address(&ctx, 0x02011000), 0x02011000);
}

#[test]
fn virtual_protect_mapped_pages_respects_view_bounds_aliases_and_unmap() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_kernel::file_mapping::FileMapping;
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    macro_rules! api {
        ($name:literal,$args:expr) => {
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                $name,
                $args,
            )
        };
    }
    let object = FileMapping::anonymous(42, 12288, None).unwrap();
    // SAFETY: this test is the sole user of the CPU and both views.
    let (base, alias) = unsafe {
        (
            kernel
                .mapped_views
                .map(&mut cpu, object.clone(), 2, 0, 0)
                .unwrap(),
            kernel
                .mapped_views
                .map(&mut cpu, object.clone(), 4, 0, 0)
                .unwrap(),
        )
    };
    let out = 0x1100;
    let mid = base + 4096;
    assert_eq!(
        api!("VirtualProtect", &[mid + 2, 4, 0x40, out]),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(out).unwrap(), 4);
    assert!(cpu.check_guest_access(mid, 4096, Prot::EXEC).is_ok());
    for page in [base, mid + 4096, alias + 4096] {
        assert!(cpu.check_guest_access(page, 1, Prot::EXEC).is_err());
    }
    for (page, flags) in [(base, 4), (mid, 0x40), (mid + 4096, 4)] {
        assert_eq!(
            api!("VirtualQuery", &[page, out, 28]),
            DispatchOutcome::ReturnedR0(28)
        );
        assert_eq!(cpu.read_u32_le(out + 12).unwrap(), 4096);
        assert_eq!(cpu.read_u32_le(out + 20).unwrap(), flags);
    }
    for args in [
        [alias, 1, 4, out],
        [alias, 1, 0x40, out],
        [mid, 8193, 2, out],
        [mid, 1, 2, 0],
        [mid, 1, 0x80, out],
    ] {
        assert_eq!(
            api!("VirtualProtect", &args),
            DispatchOutcome::ReturnedR0(0)
        );
    }
    assert!(cpu.check_guest_access(mid, 4096, Prot::EXEC).is_ok());
    assert_eq!(
        api!("VirtualProtect", &[mid + 4095, 2, 2, out]),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(out).unwrap(), 0x40);
    assert_eq!(kernel.mapped_views.protection_run(mid), Some((2, 8192)));
    kernel.mapped_views.unmap(&mut cpu, base).unwrap();
    // SAFETY: both aliases are still confined to this test.
    let reused = unsafe { kernel.mapped_views.map(&mut cpu, object, 2, 0, 0) }.unwrap();
    assert_eq!(reused, base);
    assert_eq!(kernel.mapped_views.protection_run(base), Some((4, 12288)));
}

// Start the guest clock past the nonzero Sleep deadline without waiting on the host.
fn with_cpu_sleepers(count: u32, test: impl FnOnce(&mut StubCpu, &mut KernelState)) {
    use pocket_kernel::guest_clock::GuestClockSnapshot;
    use std::time::{Duration, Instant};
    GuestClockSnapshot::capture().run_at(Instant::now() - Duration::from_millis(10), || {
        let mut cpu = StubCpu::new();
        let mut kernel = fresh_kernel();
        for index in 0..count {
            let pc = 0x10000 + index * 0x100;
            let mut worker = GuestThread::new(
                pc,
                0,
                0x20000 + index * 0x1000,
                0x1000,
                0x30000 + index * 0x1000,
                0x40000 + index * 0x1000,
                0xdead7c00 + index,
                [0; 17],
            );
            worker.started = true;
            worker.worker_saved = true;
            worker.worker_regs[0] = index;
            worker.worker_regs[15] = pc;
            worker.worker_regs[16] = 0x10;
            worker.sleep_until_ms = 1;
            kernel.threads.push(worker);
        }
        cpu.write_reg(ArmReg::Pc, 0x5012).unwrap();
        cpu.write_reg(ArmReg::Cpsr, 0x30).unwrap();
        cpu.write_reg(ArmReg::R0, 77).unwrap();
        test(&mut cpu, &mut kernel);
    });
}

#[test]
fn cpu_only_main_resumes_an_expired_sleeper_without_audio() {
    with_cpu_sleepers(1, |cpu, kernel| {
        kernel.threads[0].sleep_until_ms = u64::MAX;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), None);
        kernel.threads[0].sleep_until_ms = 1;
        kernel.threads[0].suspend_count = 1;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), None);
        kernel.threads[0].suspend_count = 0;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), Some(0x10000));
        assert_eq!(kernel.current_thread, 1);
        let saved = &kernel.threads[0].saved_regs;
        assert_eq!((saved[0], saved[15], saved[16]), (77, 0x5012, 0x30));
    });
}

#[test]
fn cpu_only_simultaneous_sleepers_rotate_and_restore_main() {
    with_cpu_sleepers(3, |cpu, kernel| {
        let thunk = dummy_thunk();
        // Make every worker eligible again immediately after it yields.
        // A first-ready scan would keep selecting worker zero.
        for index in [0usize, 1, 2, 0, 1, 2] {
            kernel.worker_preempt_after_ms = 0;
            let pc = 0x10000 + index as u32 * 0x100;
            assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), Some(pc));
            assert_eq!(kernel.current_thread, index + 1);
            assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), index as u32);
            assert_eq!(kernel.threads[index].sleep_until_ms, 0);
            cpu.write_reg(ArmReg::Lr, pc).unwrap();
            let outcome = thread_scheduler::park_worker_at(
                &mut CallCtx {
                    cpu,
                    kernel,
                    thunk: &thunk,
                },
                None,
                None,
            )
            .unwrap();
            assert!(matches!(outcome, Some(DispatchOutcome::JumpTo(_))));
            assert_eq!(kernel.current_thread, 0);
            assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 77);
            assert_eq!(cpu.read_reg(ArmReg::Pc).unwrap(), 0x5012);
            assert_eq!(cpu.read_reg(ArmReg::Cpsr).unwrap(), 0x30);
            kernel.threads[index].sleep_until_ms = 1;
        }
    });
}

#[test]
fn cpu_only_mixed_deadlines_skip_blocked_and_finished_workers() {
    with_cpu_sleepers(5, |cpu, kernel| {
        let future = monotonic_ms() + 60_000;
        kernel.threads[0].sleep_until_ms = future;
        kernel.threads[1].finished = true;
        kernel.threads[2].parked_in_pump = true;
        // SuspendThread clears started until the final ResumeThread.
        kernel.threads[3].started = false;
        kernel.threads[3].suspend_count = 2;
        kernel.threads[4].sleep_until_ms = u64::MAX;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), None);
        kernel.threads[4].sleep_until_ms = 1;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), Some(0x10400));
        assert_eq!(kernel.current_thread, 5);
        assert_eq!(kernel.threads[0].sleep_until_ms, future);
        assert!(kernel.threads[..4].iter().all(|t| t.worker_saved));
    });
}

#[test]
fn cpu_only_expired_sleepers_respect_the_running_quantum() {
    with_cpu_sleepers(2, |cpu, kernel| {
        kernel.worker_preempt_after_ms = u64::MAX;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), None);
        assert_eq!(kernel.current_thread, 0);
        kernel.worker_preempt_after_ms = 0;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), Some(0x10000));
        kernel.worker_preempt_after_ms = u64::MAX;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), None);
        assert_eq!(kernel.current_thread, 1);
        assert_eq!(kernel.threads[1].sleep_until_ms, 1);
        cpu.write_reg(ArmReg::Pc, 0x10028).unwrap();
        cpu.write_reg(ArmReg::R0, 123).unwrap();
        kernel.worker_preempt_after_ms = 0;
        assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), Some(0x5013));
        assert_eq!(kernel.current_thread, 0);
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 77);
        for (next, pc) in [(2, 0x10100), (1, 0x10028)] {
            kernel.worker_preempt_after_ms = 0;
            assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), Some(pc));
            assert_eq!(kernel.current_thread, next);
            kernel.worker_preempt_after_ms = 0;
            assert_eq!(schedule_cpu_quantum(cpu, kernel).unwrap(), Some(0x5013));
        }
        assert_eq!(kernel.threads[0].worker_regs[0], 123);
    });
}

#[test]
fn convert_default_locale_resolves_ce_defaults_and_preserves_explicit_ids() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let name = crate::resolve_ordinal("coredll.dll", 210).unwrap();
    assert_eq!(name, "ConvertDefaultLocale");
    for (id, expected) in [
        (0, 0x0409),
        (0x400, 0x0409),
        (0x800, 0x0409),
        (0xc, 0x40c),
        (0x10007, 0x10407),
        (0x7f, 0x7f),
        (0x809, 0x809),
        (0x10407, 0x10407),
        (u32::MAX, u32::MAX),
    ] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                &name,
                &[id]
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
}

#[test]
fn native_top_level_resize_reports_committed_windowpos_before_size() {
    use crate::guest_callbacks::{resume_wince, WINCE};
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let hwnd = FAKE_HWND;
    kernel.window_rects.insert(hwnd, (0, 26, 320, 214));
    kernel.window_procs.insert(hwnd, 0x2200);
    kernel.window_styles.insert(hwnd, (0x10000000, 0));
    kernel
        .dynamic_exports
        .entry(pocket_kernel::PROCESS_INSTANCE_HANDLE)
        .or_default()
        .insert(WINCE.continue_name.into(), 0x70000020);
    let thunk = dummy_thunk();
    let continuation = thunk_at(0x70000020);
    let free = kernel.heap.free_bytes();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip([hwnd, 0, 0, 320])
    {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
    ctx.cpu.write_mem(0x9000, &240u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(0x9004, &1u32.to_le_bytes()).unwrap();
    assert_eq!(
        move_window(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x2200)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x47);
    assert_eq!(ctx.kernel.window_client_size(hwnd), Some((320, 240)));
    let ptr = ctx.cpu.read_reg(ArmReg::R3).unwrap();
    assert_eq!(
        ctx.cpu.read_mem(ptr, 28).unwrap(),
        [hwnd, 0, 0, 0, 320, 240, 0x14]
            .map(u32::to_le_bytes)
            .concat()
    );
    ctx.thunk = &continuation;
    assert_eq!(
        resume_wince(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(thunk.thunk_va)
    );
    ctx.thunk = &thunk;
    assert_eq!(
        move_window(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0x2200)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_SIZE);
    assert_eq!(ctx.cpu.read_reg(ArmReg::R3).unwrap(), 320 | (240 << 16));
    assert_eq!(
        move_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.kernel.heap.free_bytes(), free);
    assert!(ctx.kernel.notify_message_frames.is_empty());
    assert_eq!(
        move_window(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
}

#[test]
fn activating_position_change_completes_only_pending_pocket_pc_focus() {
    use crate::guest_callbacks::{resume_wince, WINCE};
    use pocket_kernel::gapi::{VK_A, VK_RETURN};
    for (action, flags, ex_style, expected) in [
        (VK_RETURN, 4u32, 0, true),
        (VK_RETURN, 0x14, 0, false),
        (VK_RETURN, 4, 0x0800_0000, false),
        (VK_A, 4, 0, false),
    ] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        let hwnd = FAKE_HWND;
        kernel.gapi_action_key = action;
        kernel.activate_preserving_focus(hwnd);
        kernel.window_classes.insert(hwnd, "Main".into());
        kernel.window_rects.insert(hwnd, (0, 0, 120, 160));
        kernel.window_visibility.insert(hwnd, true);
        kernel.window_procs.insert(hwnd, 0x2200);
        kernel.window_styles.insert(hwnd, (0x10000000, ex_style));
        let pair = [(WM_ACTIVATE, 1, 0), (WM_SETFOCUS, 0, 0)];
        kernel.pending_startup.extend(pair);
        kernel
            .dynamic_exports
            .entry(pocket_kernel::PROCESS_INSTANCE_HANDLE)
            .or_default()
            .insert(WINCE.continue_name.into(), 0x70000020);
        let thunk = dummy_thunk();
        let continuation = thunk_at(0x70000020);
        let free = kernel.heap.free_bytes();
        cpu.write_reg(ArmReg::R0, hwnd).unwrap();
        cpu.write_mem(0x9000, &[240, 320, flags].map(u32::to_le_bytes).concat())
            .unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        for message in std::iter::once(0x47).chain(pair.iter().filter(|_| expected).map(|p| p.0)) {
            assert_eq!(
                set_window_pos(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(0x2200)
            );
            assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), message);
            ctx.thunk = &continuation;
            assert_eq!(
                resume_wince(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(thunk.thunk_va)
            );
            ctx.thunk = &thunk;
        }
        assert_eq!(
            set_window_pos(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x2200)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_SIZE);
        assert_eq!(
            set_window_pos(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(ctx.kernel.heap.free_bytes(), free);
        assert_eq!(
            ctx.kernel.pending_startup,
            if expected { vec![] } else { pair.to_vec() }
        );
    }
}

#[test]
fn overdue_worker_timer_cannot_monopolize_the_pump() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    let mut main = [0; 17];
    main[15] = 0x5010;
    main[16] = 0x10;
    let mut worker = GuestThread::new(
        0x10000, 0, 0x20000, 0x1000, 0x30000, main[15], 0xdead7c00, main,
    );
    worker.started = true;
    kernel.threads.push(worker);
    kernel.current_thread = 1;
    let mut regs = main;
    regs[0] = 0x1000;
    regs[14] = 0x4100;
    regs[15] = thunk.thunk_va;
    write_guest_regs(&mut cpu, &regs).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.kernel.timers.insert((1, FAKE_HWND, 2), (1, 0, 0));
    ctx.kernel.worker_preempt_after_ms = u64::MAX;
    assert_eq!(
        get_message_w(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(ctx.kernel.current_thread, 1);
    ctx.kernel.worker_preempt_after_ms = 0;
    ctx.kernel.timers.insert((1, FAKE_HWND, 2), (1, 0, 0));
    assert_eq!(
        get_message_w(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(main[15])
    );
    assert_eq!(ctx.kernel.current_thread, 0);
    assert_eq!(
        ctx.cpu.read_mem(0x1004, 8).unwrap(),
        [WM_TIMER.to_le_bytes(), 2u32.to_le_bytes()].concat()
    );
    let saved = &ctx.kernel.threads[0];
    assert_eq!(saved.worker_regs[0], 1);
    assert_eq!(saved.worker_regs[15], regs[14]);
    assert!(!saved.parked_in_pump);
}

#[test]
fn rejected_module_publication_preserves_both_registry_and_free_slot() {
    let mut kernel = pocket_kernel::test_support::fresh_kernel();
    let base = kernel.module_slots().candidate().unwrap();
    kernel
        .publish_mapping(base, lifecycle_test_module(base, 0))
        .unwrap();
    let next = kernel.module_slots().candidate().unwrap();
    for (addr, handle) in [(base, next), (next, base)] {
        let mut module = lifecycle_test_module(addr, 0);
        module.handle = handle;
        assert!(kernel.publish_mapping(next, module).is_err());
    }
    assert!(kernel
        .publish_mapping(base, lifecycle_test_module(next, 0))
        .is_err());
    assert_eq!(kernel.module_slots().candidate(), Some(next));
    assert_eq!(kernel.loaded_modules().len(), 1);
}

#[test]
fn egl_only_procedure_is_not_a_dll_export() {
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let module = pocket_kernel::GLES_CM_MODULE_HANDLE;
    let name = "glBindProgramNV";
    kernel
        .dynamic_exports
        .insert(module, [(name.to_string(), 0x70001000)].into());
    let ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        super::module_loader::resolve_dynamic_export(&ctx, module, name),
        0
    );
    ctx.kernel
        .gles_local_ordinals
        .insert("libgles_cm.dll".into(), [(1, name.to_string())].into());
    assert_eq!(
        super::module_loader::resolve_dynamic_export(&ctx, module, name),
        0x70001000
    );
}

#[test]
fn intel_common_lite_resolves_only_the_selected_dll_exports() {
    use super::module_loader::resolve_dynamic_export;
    use crate::gles::{set_driver, GlesDriver};
    let mut kernel = fresh_kernel();
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let module = pocket_kernel::GLES_CL_MODULE_HANDLE;
    kernel.dynamic_exports.insert(
        module,
        [
            ("glTexImage2D".into(), 1),
            ("glViewport".into(), 2),
            ("glBindBuffer".into(), 3),
            ("#103".into(), 4),
        ]
        .into(),
    );
    kernel.dynamic_exports.insert(
        pocket_kernel::OLE32_MODULE_HANDLE,
        [("#104".into(), 5)].into(),
    );
    let ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    set_driver(GlesDriver::Intel2700G);
    for (name, expected) in [
        ("glTexImage2D", 1),
        ("#97", 1),
        ("#102", 2),
        ("#103", 0),
        ("#104", 0),
        ("glBindBuffer", 0),
        ("glviewport", 0),
    ] {
        assert_eq!(
            resolve_dynamic_export(&ctx, module, name),
            expected,
            "{name}"
        );
    }
    ctx.kernel
        .gles_local_ordinals
        .insert("libgles_cl.dll".into(), [(97, "glViewport".into())].into());
    assert_eq!(resolve_dynamic_export(&ctx, module, "#97"), 2);
    assert_eq!(resolve_dynamic_export(&ctx, module, "glTexImage2D"), 0);
    set_driver(GlesDriver::Generic);
    assert_eq!(resolve_dynamic_export(&ctx, module, "glBindBuffer"), 3);
}
