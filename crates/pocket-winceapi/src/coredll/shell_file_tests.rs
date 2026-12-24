//! Exercise the guest ABI, including nested progress and parent notifications.
use super::*;
use crate::{
    bluetooth::tests::call,
    mfc::tests::{drive_with, framework_setup},
};
use pocket_cpu::Cpu;
use pocket_kernel::Thunk;
use pocket_pe::ImportBinding;

fn thunk(name: &str) -> Thunk {
    Thunk {
        thunk_va: 0x70000000,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name(name.into()),
        friendly_name: None,
    }
}

fn wide(cpu: &mut dyn Cpu, p: u32, s: &str) {
    cpu.write_mem(
        p,
        &s.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
}

#[test]
fn copy_progress_obeys_the_abi_and_releases_staging_on_all_outcomes() {
    let bytes = vec![42u8; 70000];
    for action in 0..=4 {
        let (mut cpu, mut k, mut d) = framework_setup();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), &bytes).unwrap();
        std::fs::write(dir.path().join("b"), b"original").unwrap();
        k.vfs.mount_save_dir("/", dir.path());
        wide(&mut cpu, 0x1200, r"\a");
        wide(&mut cpu, 0x1300, r"\b");
        for (i, p) in [0x1200, 0x1300, 0x1800, 0x1337].into_iter().enumerate() {
            cpu.write_arg(i as u8, p).unwrap();
        }
        cpu.write_mem(0x4000, &0x1400u32.to_le_bytes()).unwrap();
        let free = k.heap.free_bytes();
        let mut calls = Vec::new();
        let result = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            thunk("CopyFileExW"),
            32,
            |pc, cpu, k, _| {
                assert_eq!(pc, 0x1800);
                let sp = cpu.read_reg(ArmReg::Sp).unwrap();
                assert_eq!(sp % 8, 0);
                assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 70000);
                let done = cpu.read_reg(ArmReg::R2).unwrap();
                assert_eq!(cpu.read_u32_le(sp + 8).unwrap(), done);
                assert_eq!(cpu.read_u32_le(sp + 16).unwrap(), 1);
                assert_eq!(cpu.read_u32_le(sp + 20).unwrap(), u32::from(done == 0));
                assert_eq!(cpu.read_u32_le(sp + 32).unwrap(), 0x1337);
                assert_eq!(k.vfs.size(cpu.read_u32_le(sp + 24).unwrap()), Some(70000));
                assert_eq!(
                    k.vfs.size(cpu.read_u32_le(sp + 28).unwrap()),
                    Some(done as u64)
                );
                calls.push(done);
                if action == 4 {
                    cpu.write_mem(0x1400, &1u32.to_le_bytes()).unwrap();
                    return 0;
                }
                if done == 0 && action != 3 {
                    0
                } else {
                    action
                }
            },
        );
        let success = matches!(action, 0 | 3);
        assert_eq!(result, u32::from(success));
        if !success {
            assert_eq!(k.recorded_error(0), Some(1235));
        }
        let expected = match action {
            0 | 3 => &bytes[..],
            2 => &bytes[..65536],
            _ => b"original",
        };
        assert_eq!(
            std::fs::read(dir.path().join("b")).unwrap().as_slice(),
            expected
        );
        assert_eq!(
            calls,
            match action {
                0 => vec![0, 65536, 70000],
                1 | 2 => vec![0, 65536],
                _ => vec![0],
            }
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), 0x4000);
        assert_eq!(k.heap.free_bytes(), free);
        assert!(k.vfs.capture_file_snapshot().is_ok());
    }
}

#[test]
fn paste_move_delete_notify_only_after_success_and_keep_unread_names() {
    let (mut cpu, mut k, mut d) = framework_setup();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), b"data").unwrap();
    k.vfs.mount_save_dir("/", dir.path());
    for (p, s) in [
        (0x1100, r"\"),
        (0x1200, r"\a"),
        (0x1300, r"\b"),
        (0x1400, r"\c"),
    ] {
        wide(&mut cpu, p, s);
    }
    macro_rules! api {
        ($name:expr,$args:expr) => {{
            let DispatchOutcome::ReturnedR0(r) =
                call(&mut cpu, &mut k, &mut d, "coredll.dll", $name, &$args)
            else {
                panic!("unexpected callback")
            };
            r
        }};
    }
    let h = api!("FindFirstChangeNotificationW", [0x1100, 0, 0x80000001]);
    assert_ne!(h, u32::MAX);
    assert_eq!(api!("CopyFileExW", [0x1200, 0x1300, 0, 0, 0, 1]), 1);
    assert!(k.events.get(&h).unwrap().signalled);
    assert_eq!(api!("CopyFileExW", [0x1200, 0x1300, 0, 0, 0, 1]), 0);
    assert_eq!(k.recorded_error(0), Some(80));
    assert_eq!(api!("MoveFileW", [0x1300, 0x1400]), 1);
    assert_eq!(api!("DeleteFileW", [0x1400]), 1);
    assert_eq!(
        api!("CeGetFileNotificationInfo", [h, 0, 0, 0, 0, 0x1600]),
        1
    );
    assert_eq!(cpu.read_u32_le(0x1600).unwrap(), 64);
    assert_eq!(
        api!(
            "CeGetFileNotificationInfo",
            [h, 0, 0x1800, 15, 0x1500, 0x1600]
        ),
        0
    );
    assert_eq!(k.recorded_error(0), Some(122));
    for (capacity, records) in [
        (16, &[(1, b'b')][..]),
        (32, &[(4, b'b'), (5, b'c')][..]),
        (16, &[(2, b'c')][..]),
    ] {
        if capacity == 32 {
            assert_eq!(
                api!(
                    "CeGetFileNotificationInfo",
                    [h, 0, 0x1800, 16, 0x1500, 0x1600]
                ),
                0
            );
            assert_eq!(k.recorded_error(0), Some(122));
        }
        assert_eq!(
            api!(
                "CeGetFileNotificationInfo",
                [h, 0, 0x1800, capacity, 0x1500, 0x1600]
            ),
            1
        );
        assert_eq!(cpu.read_u32_le(0x1500).unwrap(), capacity);
        for (index, &(action, name)) in records.iter().enumerate() {
            let p = 0x1800 + 16 * index as u32;
            assert_eq!(
                cpu.read_u32_le(p).unwrap(),
                if action == 4 { 16 } else { 0 }
            );
            assert_eq!(cpu.read_u32_le(p + 4).unwrap(), action);
            assert_eq!(cpu.read_u32_le(p + 8).unwrap(), 2);
            assert_eq!(cpu.read_u16_le(p + 12).unwrap(), name as u16);
        }
        assert_eq!(k.events.get(&h).unwrap().signalled, records[0].0 != 2);
    }
    assert_eq!(api!("FindCloseChangeNotification", [h]), 1);
    assert!(!k.object_handles.services.has_directory_watches());
}

#[test]
fn message_box_owns_input_even_while_another_thread_pumps_messages() {
    let (mut cpu, mut k, _) = framework_setup();
    let t = thunk("MessageBoxW");
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &t,
    };
    start_message_box(&mut ctx, "Denied", "Copy", 0x10);
    let b = &ctx.kernel.modal.as_ref().unwrap().buttons[0];
    let (x, y) = ((b.x + 2) as u16, (b.y + 2) as u16);
    ctx.kernel.pending_input.extend([
        InputEvent::PointerDown { x, y },
        InputEvent::PointerUp { x, y },
    ]);
    ctx.kernel.current_thread = 1;
    assert!(take_pending_input(&mut ctx).is_none());
    ctx.kernel.current_thread = 0;
    assert_eq!(
        poll_message_box(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(ctx.kernel.modal.is_none());
}

#[test]
fn label_edit_obeys_parent_veto_commit_and_escape() {
    for (veto, key, accept) in [
        (true, 13, false),
        (false, 13, true),
        (false, 13, false),
        (false, 27, true),
    ] {
        let (mut cpu, mut k, mut d) = framework_setup();
        k.window_procs.insert(FAKE_HWND, 0x1800);
        let list = k.controls.create(
            FAKE_HWND,
            ControlClass::ListView,
            7,
            String::new(),
            0x50000200,
            0,
            0,
            240,
            180,
        );
        k.controls
            .get_mut(list)
            .unwrap()
            .list_items
            .push(("old".into(), 123));
        let before = k.heap.free_bytes();
        let mut notifications = Vec::new();
        let mut send = |cpu: &mut dyn Cpu, k: &mut KernelState, args: [u32; 4]| {
            for (i, p) in args.into_iter().enumerate() {
                cpu.write_arg(i as u8, p).unwrap();
            }
            drive_with(
                cpu,
                k,
                &mut d,
                thunk("SendMessageW"),
                64,
                |pc, cpu, _, _| {
                    assert_eq!(pc, 0x1800);
                    if cpu.read_reg(ArmReg::R1).unwrap() != 0x4e {
                        return 0;
                    }
                    let p = cpu.read_reg(ArmReg::R3).unwrap();
                    assert_eq!(cpu.read_u32_le(p).unwrap(), list);
                    assert_eq!(cpu.read_u32_le(p + 44).unwrap(), 123);
                    let code = cpu.read_u32_le(p + 8).unwrap() as i32;
                    notifications.push(code);
                    if code == -175 {
                        return u32::from(veto);
                    }
                    let text = cpu.read_u32_le(p + 32).unwrap();
                    if key == 27 {
                        assert_eq!(text, 0);
                    } else {
                        assert_eq!(cpu.read_mem(text, 8).unwrap(), b"n\0e\0w\0\0\0");
                    }
                    u32::from(accept)
                },
            )
        };
        let edit = send(&mut cpu, &mut k, [list, 0x1076, 0, 0]);
        if veto {
            assert_eq!(edit, 0);
        } else {
            assert_ne!(edit, 0);
            assert_eq!(send(&mut cpu, &mut k, [list, 0x1018, 0, 0]), edit);
            wide(&mut cpu, 0x1200, "new");
            send(&mut cpu, &mut k, [edit, 12, 0, 0x1200]);
            send(&mut cpu, &mut k, [edit, 0x100, key, 0]);
            assert!(k.controls.get(edit).is_none());
        }
        assert_eq!(
            notifications,
            if veto { vec![-175] } else { vec![-175, -176] }
        );
        assert_eq!(
            k.controls.get(list).unwrap().list_items[0].0,
            if accept && key == 13 { "new" } else { "old" }
        );
        assert_eq!(k.heap.free_bytes(), before);
    }
}

#[test]
fn send_message_paint_resumes_after_a_parent_returns_zero() {
    let (mut cpu, mut k, mut d) = framework_setup();
    k.window_procs.insert(FAKE_HWND, 0x1800);
    let list = k.controls.create(
        FAKE_HWND,
        ControlClass::ListView,
        7,
        String::new(),
        0x50000000,
        0,
        0,
        240,
        180,
    );
    let c = k.controls.get_mut(list).unwrap();
    c.list_items.push((String::new(), 42));
    c.list_text_callbacks.push(true);
    for (i, p) in [list, WM_PAINT, 0, 0].into_iter().enumerate() {
        cpu.write_arg(i as u8, p).unwrap();
    }
    let free = k.heap.free_bytes();
    let mut queried = false;
    drive_with(
        &mut cpu,
        &mut k,
        &mut d,
        thunk("SendMessageW"),
        32,
        |pc, cpu, _, _| {
            assert_eq!(pc, 0x1800);
            let note = cpu.read_reg(ArmReg::R3).unwrap();
            if cpu.read_u32_le(note + 8).unwrap() as i32 == -177 {
                let p = cpu.read_u32_le(note + 32).unwrap();
                wide(cpu, p, "renamed");
                queried = true;
            }
            0
        },
    );
    assert!(queried);
    assert_eq!(k.controls.get(list).unwrap().list_items[0].0, "renamed");
    assert!(k.gdi.list_paint_frames.is_empty());
    assert_eq!(k.heap.free_bytes(), free);
}

#[test]
fn sort_compares_guest_item_data_and_keeps_row_identity() {
    for count in 0..=12 {
        let (mut cpu, mut k, mut d) = framework_setup();
        let list = k.controls.create(
            FAKE_HWND,
            ControlClass::ListView,
            7,
            String::new(),
            0x50000001,
            0,
            0,
            240,
            100,
        );
        let c = k.controls.get_mut(list).unwrap();
        for i in 0..count {
            let item = (i * 7 + 2) % 13;
            c.list_items.push((item.to_string(), item));
            c.list_images.push(item as i32);
            c.set_list_text(i as usize, 1, format!("cell{item}"));
        }
        if count > 0 {
            c.set_list_item_state(0, 3, 3);
        }
        let free = k.heap.free_bytes();
        for (i, p) in [list, 0x1030, 0xfeed, 0x1800].into_iter().enumerate() {
            cpu.write_arg(i as u8, p).unwrap();
        }
        let result = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            thunk("SendMessageW"),
            256,
            |pc, cpu, _, _| {
                assert_eq!(pc, 0x1800);
                assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 0xfeed);
                cpu.read_reg(ArmReg::R0)
                    .unwrap()
                    .wrapping_sub(cpu.read_reg(ArmReg::R1).unwrap())
            },
        );
        assert_eq!(result, 1);
        assert_eq!(free, k.heap.free_bytes());
        let c = k.controls.get(list).unwrap();
        assert!(c.list_items.windows(2).all(|pair| pair[0].1 < pair[1].1));
        for (i, (text, item)) in c.list_items.iter().enumerate() {
            assert_eq!(*text, item.to_string());
            assert_eq!(c.list_images[i], *item as i32);
            assert_eq!(c.list_text(i, 1), format!("cell{item}"));
            assert_eq!(c.list_item_state(i) & 3, if *item == 2 { 3 } else { 0 });
        }
    }
}

#[test]
fn locale_numeric_fields_include_the_terminator() {
    let (mut cpu, mut k, mut d) = framework_setup();
    k.ce_version = Some((6, 0, 0));
    for (field, expected) in [
        (13, "1"),
        (14, "."),
        (15, ","),
        (16, "3;0"),
        (80, ""),
        (81, "-"),
    ] {
        let size = expected.len() as u32 + 1;
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetLocaleInfoW",
                &[0x400, field, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(size)
        );
        let n = call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetLocaleInfoW",
            &[0x400, field, 0x1200, size],
        );
        assert_eq!(n, DispatchOutcome::ReturnedR0(size));
        assert_eq!(
            cpu.read_mem(0x1200, size * 2).unwrap(),
            expected
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn delete_last_page_clamps_scroll_and_focus_loss_commits_only_active_editor() {
    let (mut cpu, mut k, mut d) = framework_setup();
    let list = k.controls.create(
        FAKE_HWND,
        ControlClass::ListView,
        7,
        String::new(),
        0x50000001,
        0,
        0,
        240,
        100,
    );
    let c = k.controls.get_mut(list).unwrap();
    c.list_items.resize(16, Default::default());
    c.list_scroll_y = 100;
    for i in (1..16).rev() {
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SendMessageW",
                &[list, 0x1008, i, 0]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
    }
    assert_eq!(k.controls.get(list).unwrap().list_scroll_y, 0);
    let child = k.controls.create(
        list,
        ControlClass::Edit,
        0,
        String::new(),
        0x50000000,
        1,
        1,
        60,
        20,
    );
    k.controls.focus = list;
    notify_control_focus_change(&mut k, child);
    assert!(!k.posted_messages.iter().any(|m| m.0 == child));
    k.controls.get_mut(child).unwrap().edit.list_item = Some((0, 0));
    notify_control_focus_change(&mut k, child);
    assert_eq!(k.posted_messages.front(), Some(&(child, 8, list, 0)));
}

#[test]
fn editable_combo_exposes_a_single_edit_and_drop_down_list_has_none() {
    let (mut cpu, mut k, mut d) = framework_setup();
    for style in 0..=3 {
        let combo = k.controls.create(
            FAKE_HWND,
            ControlClass::ComboBox,
            7,
            String::new(),
            0x50000000 | style,
            0,
            0,
            160,
            50,
        );
        let mut lookup = || {
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetDlgItem",
                &[combo, 1001],
            )
        };
        let DispatchOutcome::ReturnedR0(edit) = lookup() else {
            panic!()
        };
        assert_eq!(lookup(), DispatchOutcome::ReturnedR0(edit));
        if style == 3 {
            assert_eq!(edit, 0);
            continue;
        }
        assert_eq!(k.controls.get(edit).unwrap().parent, combo);
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "MoveWindow",
            &[combo, 0, 0, 230, 60, 0],
        );
        assert_eq!(k.controls.hit_test(190, 6), Some(edit));
        for (src, dst, text) in [(combo, edit, "initial"), (edit, combo, "changed")] {
            wide(&mut cpu, 0x1200, text);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "SendMessageW",
                    &[src, 12, 0, 0x1200]
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(k.controls.get(dst).unwrap().text, text);
        }
    }
}

#[test]
fn modal_label_does_not_cover_a_button_or_measure_with_an_unrelated_font() {
    use crate::dlgtemplate::{encode, DialogItem, DialogTemplate, ItemClass};
    let (mut cpu, mut k, _) = framework_setup();
    let item = |id, class: &str| DialogItem {
        style: 0x50000000,
        ex_style: 0,
        x: 5,
        y: 5,
        cx: 50,
        cy: 14,
        id,
        class: ItemClass::Named(class.into()),
        title: class.into(),
        title_resource: None,
        creation_data: vec![],
    };
    let template = DialogTemplate {
        style: 0x10000040,
        ex_style: 0,
        x: 0,
        y: 0,
        cx: 120,
        cy: 60,
        title: String::new(),
        items: vec![item(13, "BUTTON"), item(8, "STATIC")],
        font: Some((9, "Tahoma".into())),
        font_weight: 400,
        font_italic: false,
    };
    cpu.write_mem(0x1100, &encode(&template).unwrap()).unwrap();
    let thunk = thunk("DialogBoxIndirectParamW");
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &thunk,
    };
    build_dialog_from_template_for(&mut ctx, 0x1100, FAKE_DIALOG_HWND, true).unwrap();
    let controls = &ctx.kernel.controls;
    let button = controls.by_id(FAKE_DIALOG_HWND, 13).unwrap();
    let (x, y, _, _) = controls.screen_rect(button.hwnd).unwrap();
    assert_eq!(controls.hit_test(x + 3, y + 3), Some(button.hwnd));
    let label = controls.by_id(FAKE_DIALOG_HWND, 8).unwrap();
    let font = label.font;
    assert_ne!(font, 0);
    let hwnd = label.hwnd;
    let dc = window_dc(&mut ctx, hwnd);
    assert_eq!(ctx.kernel.gdi.dc(dc).unwrap().selected_font, font);
}
