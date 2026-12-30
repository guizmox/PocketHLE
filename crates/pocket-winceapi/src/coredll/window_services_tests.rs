//! Public API, ownership and cold snapshot checks for the shared USER services.
use super::advanced_controls_tests::{control, fixture, value, wide, words};
use super::*;
use pocket_cpu::Cpu;
use pocket_kernel::gdi::Surface;
fn parent(k: &mut KernelState) {
    k.window_rects.insert(0x111, (0, 0, 200, 180));
    k.window_styles.insert(0x111, (0x10cf0000, 0));
    k.window_visibility.insert(0x111, true);
    k.activate_preserving_focus(0x111);
}
pub(super) fn cold(k: &mut KernelState) -> KernelState {
    use pocket_snapshot::fields::{FieldSet, Plan};
    let saved = k.capture_snapshot().unwrap();
    let mut bytes = Vec::new();
    Plan::new(&saved).unwrap().write(&mut bytes).unwrap();
    let mut target = tests::fresh_kernel();
    target
        .vfs
        .set_bluetooth_service(k.vfs.bluetooth.service.clone());
    pocket_kernel::KernelSnapshot::read_archive(&mut bytes.as_slice())
        .unwrap()
        .restore(&mut target)
        .unwrap();
    target
}
#[test]
fn caret_is_copied_balanced_clipped_and_never_burned_into_guest_pixels() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let h = control(&mut k, ControlClass::Edit, 0);
    k.controls.focus = h;
    k.framebuffer.cpu_mut().unwrap().pixels.fill(0);
    let bitmap = k.gdi.create_compatible_bitmap(2, 2);
    k.gdi.bitmap_mut(bitmap).unwrap().pixels.fill(0);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "CreateCaret",
            &[h, bitmap, 99, 99]
        ),
        1
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "DeleteObject", &[bitmap]),
        1
    );
    value(&mut cpu, &mut k, &mut d, "SetCaretBlinkTime", &[u32::MAX]);
    value(&mut cpu, &mut k, &mut d, "SetCaretPos", &[1, 2]);
    value(&mut cpu, &mut k, &mut d, "ShowCaret", &[h]);
    let original = k.framebuffer.resident_cpu().unwrap().pixels.clone();
    let count = k.framebuffer.frame_counter;
    let a = k.presentation_overlay_stamp().unwrap();
    assert_ne!(k.presentation_framebuffer().unwrap().pixels, original);
    assert_eq!(k.framebuffer.resident_cpu().unwrap().pixels, original);
    assert_eq!(k.framebuffer.frame_counter, count);
    value(&mut cpu, &mut k, &mut d, "HideCaret", &[h]);
    value(&mut cpu, &mut k, &mut d, "HideCaret", &[h]);
    value(&mut cpu, &mut k, &mut d, "ShowCaret", &[h]);
    assert_eq!(k.presentation_framebuffer().unwrap().pixels, original);
    value(&mut cpu, &mut k, &mut d, "ShowCaret", &[h]);
    assert_eq!(k.presentation_overlay_stamp().unwrap(), a);
    value(
        &mut cpu,
        &mut k,
        &mut d,
        "SetCaretPos",
        &[i32::MAX as u32, i32::MIN as u32],
    );
    assert_eq!(k.presentation_framebuffer().unwrap().pixels, original);
    value(&mut cpu, &mut k, &mut d, "SetCaretPos", &[4, 5]);
    let mut restored = cold(&mut k);
    assert_eq!(restored.window_aux.carets.threads[&0].position, (4, 5));
    assert_eq!(
        restored.window_aux.carets.threads[&0]
            .mask
            .as_ref()
            .unwrap(),
        &vec![u16::MAX; 4]
    );
    assert_eq!(
        restored.presentation_framebuffer().unwrap().pixels,
        k.presentation_framebuffer().unwrap().pixels
    );
    value(&mut cpu, &mut k, &mut d, "DestroyWindow", &[h]);
    assert!(k.window_aux.carets.threads.is_empty());
}
#[test]
fn classic_geometry_is_opt_in_and_window_dc_has_a_single_owner() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    value(&mut cpu, &mut k, &mut d, "GetClientRect", &[0x111, 0x1100]);
    assert_eq!(cpu.read_u32_le(0x1108).unwrap(), 200);
    k.set_classic_windows(true);
    let m = k.window_metrics(0x111);
    let size = m.client_size(200, 180);
    let i = m.insets();
    value(&mut cpu, &mut k, &mut d, "GetClientRect", &[0x111, 0x1100]);
    assert_eq!(cpu.read_u32_le(0x1108).unwrap(), size.0 as u32);
    assert_eq!(k.window_client_origin(0x111), Some((i[0], i[1])));
    words(&mut cpu, 0x1100, &[0, 0, 100, 80]);
    value(
        &mut cpu,
        &mut k,
        &mut d,
        "AdjustWindowRectEx",
        &[0x1100, 0x10cf0000, 0, 0],
    );
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), (-i[0]) as u32);
    let dc = value(&mut cpu, &mut k, &mut d, "GetWindowDC", &[0x111]);
    let client = value(&mut cpu, &mut k, &mut d, "GetDC", &[0x111]);
    let bitmap = k.gdi.dc(dc).unwrap().selected_bitmap.unwrap();
    let foreign = k.gdi.create_compatible_bitmap(3, 3);
    let scratch = k.gdi.create_memory_dc();
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SelectObject", &[scratch, bitmap]),
        0
    );
    assert_eq!(value(&mut cpu, &mut k, &mut d, "DeleteDC", &[scratch]), 1);

    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SelectObject", &[dc, foreign]),
        0
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "DeleteObject", &[bitmap]),
        0
    );
    assert_eq!(value(&mut cpu, &mut k, &mut d, "DeleteDC", &[dc]), 0);
    let src = k.gdi.bitmap_mut(bitmap).unwrap();
    Surface::Bitmap(src).put_pixel(i[0], i[1], 0xf800);
    value(&mut cpu, &mut k, &mut d, "ReleaseDC", &[0x111, dc]);
    let cb = k.gdi.dc(client).unwrap().selected_bitmap.unwrap();
    assert_eq!(
        &k.gdi.bitmap(cb).unwrap().pixels[..2],
        &0xf800u16.to_le_bytes()
    );
    Surface::Bitmap(k.gdi.bitmap_mut(cb).unwrap()).put_pixel(0, 0, 0x07e0);
    value(&mut cpu, &mut k, &mut d, "ReleaseDC", &[0x111, client]);
    let original = k.framebuffer.resident_cpu().unwrap().pixels.clone();
    let at = (i[1] as usize * k.framebuffer.width as usize + i[0] as usize) * 2;
    let presentation = k.presentation_framebuffer().unwrap();
    assert_eq!(&presentation.pixels[at..at + 2], &0x07e0u16.to_le_bytes());
    drop(presentation);
    assert_eq!(k.framebuffer.resident_cpu().unwrap().pixels, original);
    let restored = cold(&mut k);
    assert_eq!(restored.window_aux.classic.window_dcs[&0x111], dc);
    value(&mut cpu, &mut k, &mut d, "DestroyWindow", &[0x111]);
    assert!(k.gdi.dc(dc).is_none());
    assert!(k.gdi.bitmap(bitmap).is_none());
    assert!(k.gdi.bitmap(foreign).is_some());
}
#[test]
fn decoration_math_accepts_extreme_guest_coordinates_without_panicking() {
    use pocket_kernel::windowing::*;
    let mut fb = pocket_kernel::framebuffer::Framebuffer::new(32, 32);
    for r in [
        (i32::MIN, i32::MAX, i32::MAX, i32::MAX),
        (i32::MAX, i32::MIN, 100, 100),
        (0, 0, 1, 1),
    ] {
        let m = Metrics::new(0x00cf0000, 0x200, true);
        let _ = hit_test(r, 0x00cf0000, m, i32::MAX, i32::MIN);
        let _ = caption_buttons(r, 0x00cf0000, m);
        draw_window_frame(
            &mut Surface::Screen(&mut fb),
            r,
            0x00cf0000,
            m,
            FrameContent {
                title: "test",
                active: true,
                pressed: None,
                face: None,
                icon: None,
            },
        );
    }
}
#[test]
fn native_status_unicode_simple_parts_and_cold_restore_share_the_real_class() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let h = control(&mut k, ControlClass::StatusBar, 0);
    let send = |cpu: &mut dyn Cpu, k: &mut KernelState, d: &mut WinCeDispatcher, m, w, l| {
        value(cpu, k, d, "SendMessageW", &[h, m, w, l])
    };
    words(&mut cpu, 0x1100, &[50, u32::MAX]);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x404, 2, 0x1100), 1);
    wide(&mut cpu, 0x1200, "été");
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x40b, 1, 0x1200), 1);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x40c, 1, 0), 3);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x40d, 1, 0x1300), 3);
    assert_eq!(
        cpu.read_mem(0x1300, 8).unwrap(),
        [233, 0, 116, 0, 233, 0, 0, 0]
    );
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x40b, 0x100, 0x1200), 0);
    send(&mut cpu, &mut k, &mut d, 0x40b, 255, 0x1200);
    send(&mut cpu, &mut k, &mut d, 0x409, 1, 0);
    let restored = cold(&mut k);
    assert!(restored.controls.get(h).unwrap().status_bar.simple);
    assert_eq!(
        restored.controls.get(h).unwrap().status_bar.part_text[255],
        "été"
    );
    words(&mut cpu, 0x1100, &[80, 20]);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x404, 2, 0x1100), 0);
    assert_eq!(
        k.controls.get(h).unwrap().status_bar.part_edges,
        vec![50, -1]
    );
}
#[test]
fn rebar_owns_labels_borrows_children_and_rolls_back_invalid_layout() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let h = control(&mut k, ControlClass::Rebar, 0);
    let toolbar = control(&mut k, ControlClass::Toolbar, 0);
    wide(&mut cpu, 0x1300, "Tools");
    words(
        &mut cpu,
        0x1100,
        &[
            76, 0x174, 0, 0, 0, 0x1300, 6, 0, toolbar, 40, 24, 100, 0, 90, 0, 0, 0, 0, 0,
        ],
    );
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[h, 0x40a, 0, 0x1100]
        ),
        1
    );
    wide(&mut cpu, 0x1300, "xxxxx");
    assert_eq!(
        k.controls.get(h).unwrap().rebar.bands[0].text,
        "Tools".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(k.controls.get(toolbar).unwrap().parent, h);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[h, 0x40a, 1, 0x1100]
        ),
        0
    );
    assert_eq!(k.controls.get(h).unwrap().rebar.bands.len(), 1);
    let restored = cold(&mut k);
    assert_eq!(restored.controls.get(h).unwrap().rebar.bands[0].info[5], 0);
    assert_eq!(
        restored.controls.get(h).unwrap().rebar.bands[0].text,
        "Tools".encode_utf16().collect::<Vec<_>>()
    );
    value(&mut cpu, &mut k, &mut d, "SendMessageW", &[h, 0x402, 0, 0]);
    assert!(k.controls.get(toolbar).is_some());
}
#[test]
fn native_menu_projection_never_becomes_a_guest_window_and_survives_cold_restore() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    k.set_classic_windows(true);
    let menu = value(&mut cpu, &mut k, &mut d, "CreateMenu", &[]);
    wide(&mut cpu, 0x1100, "File");
    value(
        &mut cpu,
        &mut k,
        &mut d,
        "AppendMenuW",
        &[menu, 0, 15, 0x1100],
    );
    value(&mut cpu, &mut k, &mut d, "SetMenu", &[0x111, menu]);
    k.presentation_overlay_stamp().unwrap();
    let bar = k.window_aux.classic.menu_bars[&0x111];
    assert!(!k.window_procs.contains_key(&bar));
    assert!(!k.window_rects.contains_key(&bar));
    let bounds = k.gdi.shell_menus.bars[&bar].bounds.unwrap();
    let input = InputEvent::PointerDown {
        x: (bounds[0] + 5) as u16,
        y: (bounds[1] + 4) as u16,
    };
    assert_eq!(k.shell_bar_for_input(input), Some(bar));
    let restored = cold(&mut k);
    assert_eq!(restored.window_aux.classic.menu_bars[&0x111], bar);
    assert_eq!(restored.gdi.shell_menus.bars[&bar].bounds, Some(bounds));
}
#[test]
fn classic_publications_count_completed_gdi_writes_but_never_overlay_animation() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    k.set_classic_windows(true);
    let dc = value(&mut cpu, &mut k, &mut d, "GetDC", &[0x111]);
    let b = k.gdi.dc(dc).unwrap().selected_bitmap.unwrap();
    let mut surface = Surface::Bitmap(k.gdi.bitmap_mut(b).unwrap());
    surface.put_pixel(0, 0, 123);
    surface.mark_dirty();
    let before = k.framebuffer.frame_counter;
    value(&mut cpu, &mut k, &mut d, "ReleaseDC", &[0x111, dc]);
    assert_eq!(k.framebuffer.frame_counter, before + 1);
    value(&mut cpu, &mut k, &mut d, "ReleaseDC", &[0x111, dc]);
    assert_eq!(k.framebuffer.frame_counter, before + 1);
    let _ = k.presentation_overlay_stamp().unwrap();
    let _ = k.presentation_framebuffer().unwrap();
    assert_eq!(k.framebuffer.frame_counter, before + 1);
}
#[test]
fn right_click_notification_result_controls_context_fallback_and_releases_callback_storage() {
    use crate::mfc::tests::{drive_with, framework_setup};
    use pocket_kernel::Thunk;
    use pocket_pe::ImportBinding;
    for (handled, retire) in [(false, false), (true, false), (false, true)] {
        let (mut cpu, mut k, mut d) = framework_setup();
        parent(&mut k);
        k.window_procs.insert(0x111, 0x6100);
        let child = k.controls.create(
            0x111,
            ControlClass::ListView,
            101,
            String::new(),
            0x50000001,
            5,
            10,
            120,
            90,
        );
        k.controls.get_mut(child).unwrap().list_items = vec![("Item".into(), 0x1234)];
        k.window_classes.insert(child, "SysListView32".into());
        let origin = k.window_client_origin(child).unwrap();
        k.controls
            .list_view_right_down(origin.0 + 5, origin.1 + 5, &k.gdi);
        assert_eq!(k.controls.get(child).unwrap().list_selected, Some(0));
        assert!(matches!(
            k.controls.pointer_up(origin.0 + 5, origin.1 + 5),
            None | Some(ControlAction::Consumed)
        ));
        let entry = Thunk {
            thunk_va: 0x70000000,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: ImportBinding::Name("DefWindowProcW".into()),
            friendly_name: None,
        };
        for (i, v) in [child, 0x205, 0, (5 << 16) | 5].into_iter().enumerate() {
            cpu.write_arg(i as u8, v).unwrap();
        }
        let baseline = k.heap.free_bytes();
        let mut messages = Vec::new();
        let result = drive_with(&mut cpu, &mut k, &mut d, entry, 128, |pc, cpu, k, _| {
            assert_eq!(pc, 0x6100);
            let (message, wp, lp) = (
                cpu.read_arg(1).unwrap(),
                cpu.read_arg(2).unwrap(),
                cpu.read_arg(3).unwrap(),
            );
            messages.push(message);
            if message == 0x4e {
                assert_eq!(wp, 101);
                assert_eq!(cpu.read_u32_le(lp).unwrap(), child);
                assert_eq!(cpu.read_u32_le(lp + 8).unwrap(), (-5i32) as u32);
                assert_eq!(cpu.read_u32_le(lp + 12).unwrap(), 0);
                assert_eq!(cpu.read_u32_le(lp + 32).unwrap(), 5);
                assert_eq!(cpu.read_u32_le(lp + 36).unwrap(), 5);
                assert_eq!(cpu.read_u32_le(lp + 40).unwrap(), 0x1234);
                if retire {
                    k.controls.destroy(child);
                    k.window_classes.remove(&child);
                }
            } else {
                assert_eq!(message, 0x7b);
                assert_eq!(wp, child);
                assert_eq!(
                    lp,
                    (((origin.1 + 5) as u32) << 16) | ((origin.0 + 5) as u32)
                );
            }
            u32::from(handled)
        });
        assert_eq!(result, 0);
        assert_eq!(
            messages,
            if handled || retire {
                vec![0x4e]
            } else {
                vec![0x4e, 0x7b]
            }
        );
        assert_eq!(k.heap.free_bytes(), baseline);
        assert!(!k
            .dynamic_exports
            .values()
            .any(|e| e.keys().any(|k| k.starts_with("__PocketHLE_WinCE_Frame:"))));
    }
}

#[test]
fn native_focus_callbacks_are_synchronous_nested_safe_and_heap_neutral() {
    use crate::mfc::{drive, tests::framework_setup};
    use pocket_kernel::Thunk;
    use pocket_pe::ImportBinding;
    for steal in [false, true] {
        let (mut cpu, mut k, mut d) = framework_setup();
        for (h, p) in [(7, 0x6100), (8, 0x6200), (9, 0x6300)] {
            k.window_classes.insert(h, "Window".into());
            k.window_threads.insert(h, 0);
            k.window_procs.insert(h, p);
        }
        k.controls.focus = 7;
        let baseline = k.heap.free_bytes();
        let entry = Thunk {
            thunk_va: 0x70000000,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: ImportBinding::Name("SetFocus".into()),
            friendly_name: None,
        };
        cpu.write_arg(0, 8).unwrap();
        let mut messages = Vec::new();
        let result = crate::mfc::tests::drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry.clone(),
            64,
            |pc, cpu, k, _| {
                messages.push((
                    pc,
                    cpu.read_arg(0).unwrap(),
                    cpu.read_arg(1).unwrap(),
                    cpu.read_arg(2).unwrap(),
                ));
                if steal && pc == 0x6100 {
                    k.controls.focus = 9;
                }
                0
            },
        );
        assert_eq!(result, 7);
        assert_eq!(k.heap.free_bytes(), baseline);
        assert_eq!(messages[0], (0x6100, 7, 8, 8));
        if steal {
            assert_eq!(messages.len(), 1);
            assert_eq!(k.controls.focus, 9);
        } else {
            assert_eq!(messages, [(0x6100, 7, 8, 8), (0x6200, 8, 7, 7)]);
            assert_eq!(k.controls.focus, 8);
        }
        cpu.write_arg(0, 0).unwrap();
        assert_eq!(
            drive(&mut cpu, &mut k, &mut d, entry, |_, _| 0),
            if steal { 9 } else { 8 }
        );
        assert_eq!(k.controls.focus, 0);
        assert_eq!(k.heap.free_bytes(), baseline);
        assert!(!k
            .dynamic_exports
            .values()
            .any(|e| e.keys().any(|k| k.starts_with("__PocketHLE_WinCE_Frame:"))));
    }
}
#[test]
fn cross_thread_focus_fails_before_mutating_existing_control_focus() {
    let (mut cpu, mut k, mut d) = fixture();
    let a = control(&mut k, ControlClass::Edit, 0);
    let b = control(&mut k, ControlClass::Edit, 0);
    k.controls.focus = a;
    k.window_threads.insert(b, 1);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SetFocus", &[b]), 0);
    assert_eq!(k.controls.focus, a);
}
#[test]
fn native_focus_continuation_can_resume_from_a_kernel_archive_mid_callback() {
    use crate::mfc::tests::{drive_with, framework_setup};
    use pocket_kernel::Thunk;
    use pocket_pe::ImportBinding;
    let (mut cpu, mut k, mut d) = framework_setup();
    for (h, p) in [(7, 0x6100), (8, 0x6200)] {
        k.window_classes.insert(h, "Window".into());
        k.window_threads.insert(h, 0);
        k.window_procs.insert(h, p);
    }
    k.controls.focus = 7;
    let free = k.heap.free_bytes();
    cpu.write_arg(0, 8).unwrap();
    let entry = Thunk {
        thunk_va: 0x70000000,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name("SetFocus".into()),
        friendly_name: None,
    };
    let mut callbacks = Vec::new();
    let result = drive_with(&mut cpu, &mut k, &mut d, entry, 64, |pc, _, k, _| {
        callbacks.push(pc);
        if pc == 0x6100 {
            *k = cold(k);
        }
        0
    });
    assert_eq!(result, 7);
    assert_eq!(callbacks, [0x6100, 0x6200]);
    assert_eq!(k.controls.focus, 8);
    assert_eq!(k.heap.free_bytes(), free);
}
#[test]
fn embedded_dialog_children_follow_the_parent_client_origin_after_restore() {
    let (_, mut k, _) = fixture();
    parent(&mut k);
    k.set_classic_windows(true);
    k.window_rects.insert(0x111, (45, 70, 200, 180));
    let hwnd = 0x112;
    k.window_parents.insert(hwnd, 0x111);
    k.window_styles.insert(hwnd, (0x50000000, 0));
    k.window_classes.insert(hwnd, "#32770".into());
    k.controls.add_panel(pocket_kernel::controls::DialogPanel {
        hwnd,
        x: 7,
        y: 9,
        w: 110,
        h: 60,
        visible: true,
        border: false,
        caption: None,
        ok_pressed: false,
        caption_height: None,
        caption_command: None,
        caption_help: false,
    });
    let button = k.controls.create(
        hwnd,
        ControlClass::Button,
        1,
        "OK".into(),
        0x50000000,
        2,
        3,
        26,
        18,
    );
    k.refresh_control_visibility();
    let (x, y) = k.window_client_origin(0x111).unwrap();
    assert_eq!(
        k.native_window_screen_rect(hwnd),
        Some((x + 7, y + 9, 110, 60))
    );
    assert_eq!(
        k.controls.screen_rect(button),
        Some((x + 9, y + 12, 26, 18))
    );
    assert_eq!(k.controls.hit_test(x + 10, y + 13), Some(button));
    let mut restored = cold(&mut k);
    restored.window_rects.get_mut(&0x111).unwrap().0 += 13;
    restored.refresh_control_visibility();
    assert_eq!(
        restored.controls.screen_rect(button),
        Some((x + 22, y + 12, 26, 18))
    );
}

#[test]
fn bound_close_adornment_captures_the_bar_instead_of_an_arbitrary_sibling() {
    use pocket_kernel::shell_menu::{Action, Bar};
    let (_, mut k, _) = fixture();
    parent(&mut k);
    for (h, x) in [(0x120, 0), (0x121, 100)] {
        k.gdi.shell_menus.bars.insert(
            h,
            Bar {
                owner: 0x111,
                menu: 0,
                sip: false,
                background: 0,
                bounds: Some([x, 0, x + 80, 26]),
                close_button: true,
            },
        );
    }
    let ev = InputEvent::PointerDown { x: 170, y: 12 };
    let bar = k.shell_bar_for_input(ev).unwrap();
    assert_eq!(bar, 0x121);
    assert_eq!(
        k.gdi.shell_menus.input(
            bar,
            ev,
            200,
            180,
            &k.menu_items,
            &k.menus,
            &k.gdi.shell_toolbars
        ),
        Some(Action::Consumed)
    );
    assert_eq!(
        k.shell_bar_for_input(InputEvent::PointerUp { x: 170, y: 12 }),
        Some(bar)
    );
    assert_eq!(
        k.gdi.shell_menus.input(
            bar,
            InputEvent::PointerUp { x: 170, y: 12 },
            200,
            180,
            &k.menu_items,
            &k.menus,
            &k.gdi.shell_toolbars
        ),
        Some(Action::Close(0x111))
    );
}
fn command(
    cpu: &mut dyn Cpu,
    k: &mut KernelState,
    d: &mut WinCeDispatcher,
    name: &str,
    args: &[u32],
) -> u32 {
    use pocket_kernel::Dispatcher;
    for (i, &v) in args.iter().enumerate() {
        if i < 4 {
            cpu.write_arg(i as u8, v).unwrap();
        } else {
            let sp = cpu.read_reg(ArmReg::Sp).unwrap();
            cpu.write_mem(sp + (i as u32 - 4) * 4, &v.to_le_bytes())
                .unwrap();
        }
    }
    let t = pocket_kernel::Thunk {
        thunk_va: 0x70004000,
        iat_va: 0,
        dll: "commctrl.dll".into(),
        binding: pocket_pe::ImportBinding::Name(name.into()),
        friendly_name: None,
    };
    match d.dispatch(cpu, &t, k).unwrap() {
        DispatchOutcome::ReturnedR0(v) => v,
        out => panic!("unexpected {out:?}"),
    }
}
#[test]
fn command_bar_adornment_preserves_buttons_borrowed_bitmaps_and_client_geometry() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let h = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBar_Create",
        &[0, 0x111, 15],
    );
    let bitmap = k.gdi.create_compatible_bitmap(16, 16);
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBar_AddBitmap",
            &[h, 0, bitmap, 1, 0, 0]
        ),
        0
    );
    words(&mut cpu, 0x1100, &[0, 51, 4, 0, u32::MAX]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[h, 0x414, 1, 0x1100]
        ),
        1
    );
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBar_AddAdornments",
            &[h, 0xf00b, 0]
        ),
        1
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SendMessageW", &[h, 0x418, 0, 0]),
        1
    );
    assert_eq!(k.controls.get(h).unwrap().toolbar.bitmaps, [(bitmap, 1)]);
    assert_eq!(k.gdi.shell_menus.bars[&h].bounds, Some([0, 0, 200, 24]));
    let press = InputEvent::PointerDown { x: 168, y: 12 };
    assert_eq!(k.shell_bar_for_input(press), Some(h));
    assert_eq!(
        k.gdi.shell_menus.input(
            h,
            press,
            200,
            180,
            &k.menu_items,
            &k.menus,
            &k.gdi.shell_toolbars
        ),
        Some(pocket_kernel::shell_menu::Action::Consumed)
    );
    let mut restored = cold(&mut k);
    assert_eq!(
        restored.gdi.shell_menus.input(
            h,
            InputEvent::PointerUp { x: 168, y: 12 },
            200,
            180,
            &restored.menu_items,
            &restored.menus,
            &restored.gdi.shell_toolbars,
        ),
        Some(pocket_kernel::shell_menu::Action::Command(0x111, 1))
    );
    assert!(restored.gdi.shell_menus.bars[&h].close_button);
    assert_eq!(
        restored.controls.get(h).unwrap().toolbar.bitmaps,
        [(bitmap, 1)]
    );
    value(&mut cpu, &mut k, &mut d, "DestroyWindow", &[0x111]);
    assert!(k.gdi.bitmap(bitmap).is_some());
    assert!(!k.gdi.shell_menus.bars.contains_key(&h));
}
#[test]
fn mixed_command_bar_preserves_button_presentation_across_restore() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let bar = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBar_Create",
        &[0, 0x111, 15],
    );
    let bitmap = k.gdi.create_compatible_bitmap(16, 16);
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBar_AddBitmap",
            &[bar, 0, bitmap, 1, 0, 0]
        ),
        0
    );
    words(&mut cpu, 0x1100, &[0, 51, 0x804, 0, u32::MAX]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[bar, 0x444, 1, 0x1100]
        ),
        1
    );
    let label = "Date".encode_utf16().collect::<Vec<_>>();
    cpu.write_mem(0x1150, b"D\x00a\x00t\x00e\x00\x00\x00")
        .unwrap();
    words(&mut cpu, 0x1120, &[32, 0x43, 0, 0, 75 << 16, 0, 0x1150, 0]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[bar, 0x440, 51, 0x1120]
        ),
        1
    );

    let menu = 0x123;
    k.menu_items.insert(
        menu,
        vec![pocket_kernel::MenuItem {
            text: "File".encode_utf16().collect(),
            ..Default::default()
        }],
    );
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBar_InsertMenubarEx",
            &[bar, 0, menu, 1]
        ),
        1
    );
    assert_eq!(
        command(&mut cpu, &mut k, &mut d, "CommandBar_GetMenu", &[bar, 1]),
        menu
    );
    let child = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBar_GetItemWindow",
        &[bar, 1],
    );
    let restored = cold(&mut k);
    let toolbar = &restored.controls.get(bar).unwrap().toolbar;
    assert_eq!(toolbar.bitmaps, [(bitmap, 1)]);
    assert_eq!(toolbar.labels[&0], label);
    assert_eq!(toolbar.button_rects().next(), Some((0, [0, 0, 75, 22])));
    assert_eq!(restored.controls.get(child).unwrap().x, 75);
    assert_eq!(restored.gdi.shell_menus.bars[&child].menu, menu);
}

#[test]
fn command_band_queue_failure_retires_temporary_children_before_retry() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let h = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBands_Create",
        &[0, 0x111, 15, 0, 0],
    );
    words(
        &mut cpu,
        0x1100,
        &[
            76, 0x140, 0, 0, 0, 0, 0, 0, 0, 0, 0, 80, 0, 7, 0, 0, 0, 0, 0,
        ],
    );
    let children = k.controls.window_handles().count();
    for _ in 0..256 {
        k.posted_messages.push_back((0x111, 1, 0, 0));
    }
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBands_AddBands",
            &[h, 0, 1, 0x1100]
        ),
        0
    );
    assert_eq!(k.controls.window_handles().count(), children);
    assert!(k.controls.get(h).unwrap().rebar.bands.is_empty());
    k.posted_messages.clear();
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBands_AddBands",
            &[h, 0, 1, 0x1100]
        ),
        1
    );
    let bar = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBands_GetCommandBar",
        &[h, 0],
    );
    assert_eq!(k.controls.get(bar).unwrap().parent, h);
    assert!(cold(&mut k).controls.get(bar).is_some());
}
#[test]
fn snapshot_input_reset_cancels_nonclient_clicks_without_changing_caret_or_geometry() {
    let (_, mut k, _) = fixture();
    parent(&mut k);
    k.set_classic_windows(true);
    k.window_aux.classic.pressed = Some((0x111, 20));
    k.window_aux.classic.drag = Some(pocket_kernel::windowing::Drag {
        hwnd: 0x111,
        hit: 2,
        start: (3, 4),
        bounds: (0, 0, 200, 180),
    });
    k.gdi.shell_menus.close_capture = Some(0x111);
    k.restore_snapshot_input(vec![InputEvent::PointerUp { x: 3, y: 4 }])
        .unwrap();
    assert!(k.window_aux.classic.pressed.is_none());
    assert!(k.window_aux.classic.drag.is_none());
    assert!(k.gdi.shell_menus.close_capture.is_none());
    assert_eq!(k.window_rects[&0x111], (0, 0, 200, 180));
    assert!(k.posted_messages.is_empty());
}
#[test]
fn hidden_bound_bars_never_capture_a_visible_owners_pointer_input() {
    use pocket_kernel::shell_menu::Bar;
    let (_, mut k, _) = fixture();
    parent(&mut k);
    let h = control(&mut k, ControlClass::Toolbar, 0);
    k.gdi.shell_menus.bars.insert(
        h,
        Bar {
            owner: 0x111,
            menu: 0,
            sip: false,
            background: 0,
            bounds: Some([0, 0, 180, 24]),
            close_button: true,
        },
    );
    let ev = InputEvent::PointerDown { x: 170, y: 12 };
    assert_eq!(k.shell_bar_for_input(ev), Some(h));
    k.controls.get_mut(h).unwrap().visible = false;
    assert_eq!(k.shell_bar_for_input(ev), None);
}

#[test]
fn command_bands_borrow_images_and_retain_their_identity_across_snapshots() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let list = k.gdi.create_image_list(16, 16);
    let h = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBands_Create",
        &[0, 0x111, 15, 0, list],
    );
    assert_ne!(h, 0);
    words(
        &mut cpu,
        0x1100,
        &[
            76, 0x149, 0x100, 0, 0, 0, 0, 1, 0, 0, 0, 80, 0, 7, 0, 0, 0, 0, 0,
        ],
    );
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBands_AddBands",
            &[h, 0, 1, 0x1100]
        ),
        1
    );
    assert_eq!(k.controls.get(h).unwrap().rebar.image_list, list);
    assert_eq!(
        k.controls.get(h).unwrap().rebar.bands[0].header_width(16),
        20
    );
    let restored = cold(&mut k);
    assert_eq!(restored.controls.get(h).unwrap().rebar.image_list, list);
    assert!(restored.gdi.image_lists.contains_key(&list));
    value(&mut cpu, &mut k, &mut d, "DestroyWindow", &[h]);
    assert!(
        k.gdi.image_lists.contains_key(&list),
        "The command band borrows its image list"
    );
}

#[test]
fn ce_toolbar_help_uses_image_indices_owns_text_and_cancels_with_capture() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let h = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBar_Create",
        &[0, 0x111, 15],
    );
    words(&mut cpu, 0x1100, &[0, 123, 4, 0, u32::MAX]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[h, 0x414, 1, 0x1100]
        ),
        1
    );
    words(&mut cpu, 0x1200, &[0x1800, 0x00000280]);
    let text: Vec<u16> = "Open document".encode_utf16().collect();
    cpu.write_mem(
        0x1800,
        &text
            .iter()
            .copied()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[h, 0x451, 0x111d0, 0x1200]
        ),
        1
    );
    cpu.write_mem(0x1800, &[0xff; 28]).unwrap();
    assert_eq!(k.controls.get(h).unwrap().toolbar.tooltips[0], text);
    assert_eq!(k.controls.get(h).unwrap().toolbar.tooltips.len(), 1);
    // Failure on a referenced string cannot replace a previously valid set.
    words(&mut cpu, 0x1200, &[0x00000280, 0]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[h, 0x451, 2, 0x1200]
        ),
        0
    );
    assert_eq!(k.controls.get(h).unwrap().toolbar.tooltips[0], text);
    let restored = cold(&mut k);
    assert_eq!(restored.controls.get(h).unwrap().toolbar.tooltips[0], text);
    k.controls.pointer_down(5, 5);
    assert_eq!(k.controls.get(h).unwrap().toolbar.pressed, Some(0));
    k.reset_foreground_input();
    assert_eq!(k.controls.get(h).unwrap().toolbar.pressed, None);
    assert_eq!(k.controls.get(h).unwrap().toolbar.buttons[0][2] & 2, 0);
    value(&mut cpu, &mut k, &mut d, "DestroyWindow", &[h]);
    assert!(k.controls.get(h).is_none());
}

#[test]
fn command_bar_item_window_uses_button_index_and_rejects_stale_data() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let bar = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBar_Create",
        &[0, 0x111, 77],
    );
    let combo = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBar_InsertComboBox",
        &[bar, 0, 80, 2, 400, u32::MAX],
    );
    assert_ne!(combo, 0);
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBar_GetItemWindow",
            &[bar, 0]
        ),
        combo
    );
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBar_GetItemWindow",
            &[bar, 400]
        ),
        0
    );
    value(&mut cpu, &mut k, &mut d, "DestroyWindow", &[combo]);
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBar_GetItemWindow",
            &[bar, 0]
        ),
        0
    );
}
#[test]
fn registered_class_creation_uses_case_insensitive_procedure_and_invalid_longs_do_not_publish() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    k.window_class_procs.insert("MixedCaseClass".into(), 0x1234);
    k.wnd_proc = 0x5678;
    wide(&mut cpu, 0x1100, "MIXEDCASECLASS");
    let out = super::advanced_controls_tests::invoke(
        &mut cpu,
        &mut k,
        &mut d,
        "CreateWindowExW",
        &[0, 0x1100, 0, 0x50000000, 0, 0, 20, 20, 0x111, 3, 0, 0],
    );
    assert!(matches!(out, DispatchOutcome::JumpTo(0x1234)));
    assert!(k.window_procs.values().any(|&p| p == 0x1234));
    for h in [0, 0x76543210] {
        assert_eq!(
            value(
                &mut cpu,
                &mut k,
                &mut d,
                "SetWindowLongW",
                &[h, u32::MAX - 3, 0xdeadbeef]
            ),
            0
        );
        assert_eq!(
            value(
                &mut cpu,
                &mut k,
                &mut d,
                "GetWindowLongW",
                &[h, u32::MAX - 3]
            ),
            0
        );
        assert!(!k.window_procs.contains_key(&h));
        assert!(!k.window_extra.keys().any(|&(owner, _)| owner == h));
    }
}

#[test]
fn command_bands_forward_child_commands_and_menu_bands_keep_their_labels_visible() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    k.window_procs.insert(0x111, 0x1234);
    let bands = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBands_Create",
        &[0, 0x111, 1, 0, 0],
    );
    assert!(matches!(
        super::advanced_controls_tests::invoke(
            &mut cpu,
            &mut k,
            &mut d,
            "DefWindowProcW",
            &[bands, 0x111, 45, 99]
        ),
        DispatchOutcome::JumpTo(0x1234)
    ));
    assert_eq!(cpu.read_arg(0).unwrap(), 0x111);
    assert_eq!(cpu.read_arg(2).unwrap(), 45);
    let bar = command(
        &mut cpu,
        &mut k,
        &mut d,
        "CommandBar_Create",
        &[0, bands, 2],
    );
    let menu = 0x123;
    k.menu_items.insert(
        menu,
        vec![
            pocket_kernel::MenuItem {
                text: "File".encode_utf16().collect(),
                ..Default::default()
            },
            pocket_kernel::MenuItem {
                text: "Edit".encode_utf16().collect(),
                ..Default::default()
            },
        ],
    );
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBar_InsertMenubarEx",
            &[bar, 0, menu]
        ),
        1
    );
    words(
        &mut cpu,
        0x1100,
        &[
            76, 0x50, 0, 0, 0, 0, 0, 0, bar, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
    );
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBands_AddBands",
            &[bands, 0, 1, 0x1100]
        ),
        1
    );
    assert!(k.controls.get(bar).unwrap().w >= 68);
}

#[test]
fn background_attributes_return_previous_values_and_reject_invalid_modes_without_mutation() {
    let (mut cpu, mut k, mut d) = fixture();
    let dc = k.gdi.create_memory_dc();
    let old = k.gdi.dc(dc).unwrap().bk_transparent;
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SetBkMode", &[dc, 1]),
        if old { 1 } else { 2 }
    );
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SetBkMode", &[dc, 2]), 1);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SetBkMode", &[dc, 7]), 0);
    assert!(!k.gdi.dc(dc).unwrap().bk_transparent);
    let old = k.gdi.dc(dc).unwrap().bk_color;
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SetBkColor", &[dc, 0x123456]),
        old
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SetBkColor", &[dc, 0x654321]),
        0x123456
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SetBkColor", &[0, 0]),
        u32::MAX
    );
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SetBkMode", &[0, 1]), 0);
    let restored = cold(&mut k);
    assert_eq!(restored.gdi.dc(dc).unwrap().bk_color, 0x654321);
    assert!(!restored.gdi.dc(dc).unwrap().bk_transparent);
}

#[test]
fn classic_queues_repaint_only_real_invalidations_and_keep_legacy_game_ticks_separate() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    k.window_procs.insert(0x111, 0x6200);
    k.set_classic_windows(true);
    k.pending_startup.clear();
    k.synthetic_paint_next_ms = 0;
    for (window, low, high) in [(0, 0, 0), (0x111, WM_PAINT, WM_PAINT)] {
        assert_eq!(
            value(
                &mut cpu,
                &mut k,
                &mut d,
                "PeekMessageW",
                &[0x1000, window, low, high, 1]
            ),
            0
        );
    }
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "InvalidateRect", &[0x111, 0, 0]),
        1
    );
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "PeekMessageW",
            &[0x1000, 0x111, WM_PAINT, WM_PAINT, 1]
        ),
        1
    );
    assert_eq!(cpu.read_u32_le(0x1000).unwrap(), 0x111);
    assert_eq!(cpu.read_u32_le(0x1004).unwrap(), WM_PAINT);
    validate_window_paint(&mut k, 0x111);
    k.set_classic_windows(false);
    k.synthetic_paint_next_ms = 0;
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "PeekMessageW",
            &[0x1000, 0, 0, 0, 1]
        ),
        1
    );
    assert_eq!(cpu.read_u32_le(0x1004).unwrap(), WM_PAINT);
}

#[test]
fn a_gui_thread_does_not_query_or_notify_another_queues_focus() {
    use crate::mfc::tests::framework_setup;
    let (mut cpu, mut k, mut d) = framework_setup();
    for (hwnd, proc, owner) in [(7, 0x6100, 0), (8, 0x6200, 1)] {
        k.window_classes.insert(hwnd, "Window".into());
        k.window_procs.insert(hwnd, proc);
        k.window_threads.insert(hwnd, owner);
    }
    k.controls.focus = 7;
    k.current_thread = 1;
    assert_eq!(value(&mut cpu, &mut k, &mut d, "GetFocus", &[]), 0);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SetFocus", &[0]), 0);
    assert_eq!(k.controls.focus, 7);
    let baseline = k.heap.free_bytes();
    let entry = pocket_kernel::Thunk {
        thunk_va: 0x70000000,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: pocket_pe::ImportBinding::Name("SetFocus".into()),
        friendly_name: None,
    };
    cpu.write_arg(0, 8).unwrap();
    let mut messages = Vec::new();
    let result =
        crate::mfc::tests::drive_with(&mut cpu, &mut k, &mut d, entry, 64, |pc, cpu, _, _| {
            messages.push((
                pc,
                cpu.read_arg(0).unwrap(),
                cpu.read_arg(1).unwrap(),
                cpu.read_arg(2).unwrap(),
            ));
            0
        });
    assert_eq!(result, 0);
    assert_eq!(messages, [(0x6200, 8, 7, 0)]);
    assert_eq!(k.controls.focus, 8);
    assert!(k.timed_send.pending.is_empty());
    assert_eq!(k.heap.free_bytes(), baseline);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "GetFocus", &[]), 8);
    k.current_thread = 0;
    assert_eq!(value(&mut cpu, &mut k, &mut d, "GetFocus", &[]), 0);
}

#[test]
fn implicit_combo_geometry_and_resizable_rebar_rows_exclude_the_popup() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let combo = k.controls.create(
        0x111,
        ControlClass::ComboBox,
        7,
        String::new(),
        0x50010040,
        0,
        0,
        20,
        110,
    );
    let rebar = control(&mut k, ControlClass::Rebar, 0);
    k.controls.get_mut(rebar).unwrap().w = 300;
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "GetWindowRect", &[combo, 0x1400]),
        1
    );
    let height = cpu.read_u32_le(0x140c).unwrap() - cpu.read_u32_le(0x1404).unwrap();
    assert_eq!(height, 20);
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "GetClientRect", &[combo, 0x1400]),
        1
    );
    assert_eq!(cpu.read_u32_le(0x140c).unwrap(), height);
    let fixed = k.controls.create(
        0x111,
        ControlClass::Static,
        8,
        String::new(),
        0x50000000,
        0,
        0,
        30,
        20,
    );
    for (index, child, style, width) in [(0, combo, 1, 80), (1, fixed, 2, 40)] {
        words(
            &mut cpu,
            0x1100,
            &[
                76, 0x71, style, 0, 0, 0, 0, 0, child, 0, height, width, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        assert_eq!(
            value(
                &mut cpu,
                &mut k,
                &mut d,
                "SendMessageW",
                &[rebar, 0x40a, index, 0x1100]
            ),
            1
        );
    }
    let bands = &k.controls.get(rebar).unwrap().rebar.bands;
    assert_eq!(bands[0].rect, [0, 0, 260, 20]);
    assert_eq!(bands[1].rect, [260, 0, 300, 20]);
    assert_eq!(k.controls.get(rebar).unwrap().h, 20);
    assert_eq!(k.controls.get(combo).unwrap().w, 254);
    let mut frame = pocket_kernel::Framebuffer::new(300, 40);
    k.controls.render(&mut Surface::Screen(&mut frame));
    let offset = (10 * 300 + 100) * 2;
    assert_eq!(
        &frame.pixels[offset..offset + 2],
        &0xffffu16.to_le_bytes(),
        "adopted combo must paint above its rebar"
    );
    let restored = cold(&mut k);
    assert_eq!(
        restored.controls.get(rebar).unwrap().rebar.bands[1].rect,
        [260, 0, 300, 20]
    );
    assert_eq!(
        command(
            &mut cpu,
            &mut k,
            &mut d,
            "CommandBands_AddAdornments",
            &[rebar, 0, 0]
        ),
        1
    );
    let bands = &k.controls.get(rebar).unwrap().rebar.bands;
    let close = bands.last().unwrap();
    assert_ne!(close.info[2] & 2, 0);
    assert_eq!(close.rect[2] - close.rect[0], 24);
    assert_eq!(close.rect[2], 300);
    assert!(k.controls.get(combo).unwrap().w > 200);
    let simple = k.controls.create(
        0x111,
        ControlClass::ComboBox,
        9,
        String::new(),
        0x50000001,
        0,
        0,
        20,
        110,
    );
    assert_eq!(k.window_client_size(simple), Some((20, 110)));
}

#[test]
fn list_selection_queries_index_changes_and_cold_restore_share_item_state() {
    let (mut cpu, mut k, mut d) = fixture();
    parent(&mut k);
    let h = control(&mut k, ControlClass::ListView, 0);
    k.controls.get_mut(h).unwrap().list_items = (0..5).map(|i| (format!("Item {i}"), i)).collect();
    let send = |cpu: &mut _, k: &mut _, d: &mut _, m, wp, lp| {
        value(cpu, k, d, "SendMessageW", &[h, m, wp, lp])
    };
    words(&mut cpu, 0x1100, &[0, 0, 0, 2, 2]);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x102b, 1, 0x1100), 1);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x102b, 3, 0x1100), 1);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x1032, 0, 0), 2);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x100c, u32::MAX, 2), 1);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x100c, 1, 2), 3);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x100c, 3, 2), u32::MAX);
    let mut restored = cold(&mut k);
    assert_eq!(send(&mut cpu, &mut restored, &mut d, 0x1032, 0, 0), 2);
    assert_eq!(send(&mut cpu, &mut restored, &mut d, 0x102c, 3, 3), 2);
    assert_eq!(send(&mut cpu, &mut restored, &mut d, 0x1008, 0, 0), 1);
    assert_eq!(
        send(&mut cpu, &mut restored, &mut d, 0x100c, u32::MAX, 2),
        0
    );
    assert_eq!(send(&mut cpu, &mut restored, &mut d, 0x100c, 0, 2), 2);
    words(&mut cpu, 0x1100, &[0, 0, 0, 0, 2]);
    send(&mut cpu, &mut restored, &mut d, 0x102b, u32::MAX, 0x1100);
    assert_eq!(send(&mut cpu, &mut restored, &mut d, 0x1032, 0, 0), 0);
    words(&mut cpu, 0x1100, &[0, 0, 0, 2, 2]);
    send(&mut cpu, &mut restored, &mut d, 0x102b, u32::MAX, 0x1100);
    assert_eq!(send(&mut cpu, &mut restored, &mut d, 0x1032, 0, 0), 4);
    restored
        .controls
        .get_mut(h)
        .unwrap()
        .list_selection
        .as_mut()
        .unwrap()
        .selected
        .insert(999);
    assert!(restored.capture_snapshot().is_err());
}

#[test]
fn list_selection_notification_owns_payload_until_parent_returns_and_releases_storage() {
    use crate::mfc::tests::{drive_with, framework_setup};
    use pocket_kernel::Thunk;
    use pocket_pe::ImportBinding;
    for retire in [false, true] {
        let (mut cpu, mut k, mut d) = framework_setup();
        parent(&mut k);
        k.window_procs.insert(0x111, 0x6100);
        let h = control(&mut k, ControlClass::ListView, 0);
        k.controls.get_mut(h).unwrap().list_items = vec![("One".into(), 0x1234)];
        k.controls.get_mut(h).unwrap().set_list_item_state(0, 3, 3);
        queue_list_selection_changes(&mut k);
        let (_, _, index, packed) = k
            .posted_messages
            .iter()
            .copied()
            .find(|m| m.1 == LIST_SELECTION_NOTIFY)
            .unwrap();
        if retire {
            k.controls.destroy(h);
        }
        for (i, v) in [h, LIST_SELECTION_NOTIFY, index, packed]
            .into_iter()
            .enumerate()
        {
            cpu.write_arg(i as u8, v).unwrap();
        }
        let entry = Thunk {
            thunk_va: 0x70000000,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: ImportBinding::Name("DefWindowProcW".into()),
            friendly_name: None,
        };
        let baseline = k.heap.free_bytes();
        let mut calls = 0;
        let result = drive_with(&mut cpu, &mut k, &mut d, entry, 128, |pc, cpu, k, _| {
            calls += 1;
            assert_eq!(pc, 0x6100);
            assert_eq!(cpu.read_arg(1).unwrap(), 0x4e);
            let p = cpu.read_arg(3).unwrap();
            assert_eq!(cpu.read_u32_le(p).unwrap(), h);
            assert_eq!(cpu.read_u32_le(p + 8).unwrap(), (-101i32) as u32);
            assert_eq!(cpu.read_u32_le(p + 12).unwrap(), 0);
            assert_eq!(cpu.read_u32_le(p + 20).unwrap(), 3);
            assert_eq!(cpu.read_u32_le(p + 24).unwrap(), 0);
            assert_eq!(cpu.read_u32_le(p + 28).unwrap(), 8);
            assert_eq!(cpu.read_u32_le(p + 40).unwrap(), 0x1234);
            k.controls.destroy(h);
            assert_eq!(cpu.read_u32_le(p + 20).unwrap(), 3);
            0
        });
        assert_eq!(result, 0);
        assert_eq!(calls, usize::from(!retire));
        assert_eq!(k.heap.free_bytes(), baseline);
    }
}

#[test]
fn classic_dialog_controls_never_burn_their_pixels_into_guest_screen_memory() {
    let (mut cpu, mut k, _) = fixture();
    parent(&mut k);
    k.set_classic_windows(true);
    let h = control(&mut k, ControlClass::Button, 0);
    k.controls.get_mut(h).unwrap().text = "Browse".into();
    k.framebuffer.cpu_mut().unwrap().pixels.fill(0x39);
    let before = k.framebuffer.resident_cpu().unwrap().pixels.clone();
    let thunk = tests::thunk_at(0x70000100);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &thunk,
    };
    repaint_controls(&mut ctx);
    assert_eq!(
        ctx.kernel.framebuffer.resident_cpu().unwrap().pixels,
        before
    );
    assert_ne!(
        ctx.kernel.presentation_framebuffer().unwrap().pixels,
        before
    );
    ctx.kernel.controls.destroy(h);
    assert_eq!(
        ctx.kernel.framebuffer.resident_cpu().unwrap().pixels,
        before
    );
}

#[test]
fn taskbar_routes_foreign_identity_without_aliasing_local_window_and_restores_request() {
    use pocket_kernel::taskbar::{Announcement, ApplicationWindow};

    let (mut cpu, mut kernel, mut dispatcher) = fixture();
    parent(&mut kernel);
    let local = 0x111;
    let taskbar = 0x112;
    kernel.window_classes.insert(local, "Application".into());
    kernel.window_classes.insert(taskbar, "Taskbar".into());
    kernel.shell_registration.taskbar = Some((taskbar, false));
    let identity = kernel.taskbar_application_windows()[0].handle;
    assert!((identity as i32) > 0);
    assert_eq!(identity & 1, 0);
    // A shell restoring an older snapshot can still hold a legacy alias.
    let remote = 0xe000_0024;
    let view = &mut kernel.shell_registration.taskbar_windows;
    view.foreign.insert(
        remote,
        (
            2,
            ApplicationWindow {
                hwnd: local,
                handle: remote,
                title: "Other process".into(),
                style: 0x1000_0000,
                extended_style: 0,
                icon: None,
            },
        ),
    );
    let notifications = &mut kernel.shell_registration.taskbar_notifications;
    notifications.registered = Some(taskbar);
    notifications.shown.insert(
        remote,
        Announcement {
            owner: 2,
            title: "Other process".into(),
            identity: remote,
        },
    );
    for api in ["IsWindow", "IsWindowVisible"] {
        assert_eq!(
            value(&mut cpu, &mut kernel, &mut dispatcher, api, &[remote]),
            1
        );
    }
    assert_eq!(
        value(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "SetForegroundWindow",
            &[remote | 1]
        ),
        1,
    );
    assert_eq!(kernel.active_window(), local);

    let restored = cold(&mut kernel);
    let shell = &restored.shell_registration;
    assert_eq!(shell.taskbar_notifications.activation, Some((2, remote)));
    assert_eq!(
        shell.taskbar_notifications.handles.get(&local),
        Some(&identity)
    );
    assert!(shell.taskbar_windows.foreign.is_empty());
}

#[test]
fn taskbar_routes_a_minimized_explorer_window_through_the_shared_activation() {
    let (mut cpu, mut kernel, mut dispatcher) = fixture();
    kernel.set_classic_windows(true);
    let local = next_top_level_hwnd(
        &kernel.window_classes,
        &kernel.window_parents,
        FAKE_HWND,
        true,
    )
    .unwrap();
    let taskbar = 0x112;
    assert!((local as i32) > 0);
    assert_eq!(local & 1, 0);
    kernel.window_styles.insert(local, (0x10cf_0000, 0));
    kernel.window_rects.insert(local, (0, 0, 200, 180));
    kernel.window_visibility.insert(local, true);
    kernel.activate_preserving_focus(local);
    kernel.window_classes.insert(local, "CabinetWClass".into());
    kernel.window_classes.insert(taskbar, "Taskbar".into());
    kernel.shell_registration.taskbar = Some((taskbar, false));
    let identity = kernel.taskbar_application_windows()[0].handle;
    let request = (kernel.object_handles.process_id(), identity);
    let bounds = kernel.window_rects[&local];
    assert!(classic_window::show_state(&mut kernel, local, 0xf020));
    assert_ne!(kernel.window_rects[&local], bounds);
    assert_eq!(
        value(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "SetForegroundWindow",
            &[local | 1]
        ),
        1
    );

    let mut restored = cold(&mut kernel);
    assert_eq!(
        restored.shell_registration.taskbar_notifications.activation,
        Some(request)
    );
    let window = restored.taskbar_application_windows().remove(0);
    assert_eq!((window.hwnd, window.handle), (local, identity));
    assert!(activate_taskbar_window(&mut restored, window.hwnd));
    assert_eq!(restored.window_styles[&local].0 & 0x2000_0000, 0);
    assert_eq!(restored.window_rects[&local], bounds);
    assert_eq!(restored.active_window(), local);
}

fn pocket_pc_application(k: &mut KernelState) {
    k.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
    k.window_classes.insert(FAKE_HWND, "Application".into());
    k.window_rects.insert(FAKE_HWND, (0, 0, 240, 320));
    k.window_visibility.insert(FAKE_HWND, true);
    k.window_styles.insert(FAKE_HWND, (0x1000_0000, 0));
    k.window_procs.insert(FAKE_HWND, 0x1234);
    k.synthetic_size_sent = true;
    k.activate_preserving_focus(FAKE_HWND);
    k.gdi.shell_menus.taskbar_visibility = pocket_kernel::shell_menu::TaskbarVisibility::Shown;
}

#[test]
fn pocket_pc_two_minimize_restore_cycles_post_one_pair_per_transition() {
    let (mut cpu, mut k, mut d) = fixture();
    pocket_pc_application(&mut k);
    let visible = [(FAKE_HWND, true)];
    let raised = [FAKE_HWND];
    for cycle in 0..2 {
        for cmd in [6, 6] {
            assert_eq!(
                value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, cmd]),
                1
            );
        }
        assert_eq!(k.window_styles[&FAKE_HWND].0, 0x3000_0000);
        super::tests::assert_window_state(
            &k,
            (0, 0),
            &visible,
            &[],
            &raised[..cycle],
            &[(FAKE_HWND, WM_ACTIVATE, 0, 0), (FAKE_HWND, 8, 0, 0)],
        );
        k.posted_messages.clear();
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, 9]),
            1
        );
        assert_eq!(k.window_styles[&FAKE_HWND].0, 0x1000_0000);
        super::tests::assert_window_state(
            &k,
            (FAKE_HWND, FAKE_HWND),
            &visible,
            &[],
            &raised,
            &[
                (FAKE_HWND, WM_ACTIVATE, 1, 0),
                (FAKE_HWND, WM_SETFOCUS, 0, 0),
            ],
        );
        k.posted_messages.clear();
    }
}

#[test]
fn pocket_pc_taskbar_reactivates_once_after_a_cold_restore() {
    let (mut cpu, mut k, mut d) = fixture();
    pocket_pc_application(&mut k);
    let visible = [(FAKE_HWND, true)];
    super::tests::assert_window_state(&k, (FAKE_HWND, 0), &visible, &[], &[], &[]);
    let bounds = k.window_rects[&FAKE_HWND];
    for cmd in [6, 6, 5] {
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, cmd]),
            1
        );
    }
    assert_eq!(value(&mut cpu, &mut k, &mut d, "GetActiveWindow", &[]), 0);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "GetFocus", &[]), 0);
    assert_eq!(k.window_styles[&FAKE_HWND].0, 0x3000_0000);
    super::tests::assert_window_state(
        &k,
        (0, 0),
        &visible,
        &[],
        &[],
        &[(FAKE_HWND, WM_ACTIVATE, 0, 0), (FAKE_HWND, 8, 0, 0)],
    );
    k.posted_messages.clear();
    let mut k = cold(&mut k);
    super::tests::assert_window_state(&k, (0, 0), &visible, &[], &[], &[]);
    let thunk = tests::dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &thunk,
    };
    for ev in [
        InputEvent::PointerDown { x: 120, y: 80 },
        InputEvent::PointerUp { x: 120, y: 80 },
    ] {
        assert_eq!(controls_take_input(&mut ctx, ev), Some(None));
        assert!(ctx.kernel.pocket_pc_minimized());
    }
    for ev in [
        InputEvent::PointerDown { x: 120, y: 10 },
        InputEvent::PointerMove { x: 120, y: 40 },
        InputEvent::PointerUp { x: 120, y: 40 },
    ] {
        assert_eq!(controls_take_input(&mut ctx, ev), Some(None));
    }
    super::tests::assert_window_state(
        &k,
        (FAKE_HWND, FAKE_HWND),
        &visible,
        &[],
        &[FAKE_HWND],
        &[
            (FAKE_HWND, WM_ACTIVATE, 1, 0),
            (FAKE_HWND, WM_SETFOCUS, 0, 0),
        ],
    );
    assert_eq!(k.window_rects[&FAKE_HWND], bounds);
    assert_eq!(k.window_styles[&FAKE_HWND].0, 0x1000_0000);
    assert!(!k.gdi.shell_menus.taskbar_captured);
}

#[test]
fn pocket_pc_restore_keeps_fullscreen_preferences_and_excludes_other_shells() {
    for restore in ["ShowWindow", "SetForegroundWindow"] {
        let (mut cpu, mut k, mut d) = fixture();
        pocket_pc_application(&mut k);
        k.gdi.shell_menus.taskbar_visibility = pocket_kernel::shell_menu::TaskbarVisibility::Hidden;
        k.gdi.shell_menus.start_icon_hidden = true;
        assert!(!k.pocket_pc_taskbar_visible());
        value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, 6]);
        assert!(k.pocket_pc_taskbar_visible());
        value(&mut cpu, &mut k, &mut d, restore, &[FAKE_HWND, 9]);
        assert_eq!(k.active_window(), FAKE_HWND);
        assert!(!k.pocket_pc_taskbar_visible());
        assert_eq!(k.window_styles[&FAKE_HWND].0, 0x1000_0000);
    }
    for classic in [false, true] {
        let (mut cpu, mut k, mut d) = fixture();
        pocket_pc_application(&mut k);
        if classic {
            k.set_classic_windows(true);
        } else {
            k.gapi_action_key = pocket_kernel::gapi::VK_A;
        }
        value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, 6]);
        assert_eq!(k.active_window(), FAKE_HWND);
        assert!(k.posted_messages.is_empty());
        assert_eq!(k.window_styles[&FAKE_HWND].0, 0x1000_0000);
    }
}

#[test]
fn image_metadata_rejects_the_previous_layout_before_decoding() {
    use pocket_snapshot::fields::{FieldSet, Plan};
    let (_, mut k, _) = fixture();
    k.image_metadata.high_resolution_aware = true;
    assert!(cold(&mut k).image_metadata.high_resolution_aware);
    let mut bytes = Vec::new();
    Plan::new(&k.capture_snapshot().unwrap())
        .unwrap()
        .write(&mut bytes)
        .unwrap();
    let mut offset = 2;
    while offset < bytes.len() {
        let header = &mut bytes[offset..offset + 12];
        if u16::from_le_bytes(header[..2].try_into().unwrap()) == 0x0718 {
            assert_eq!(header[2..4], 2u16.to_le_bytes());
            header[2..4].copy_from_slice(&1u16.to_le_bytes());
            let err = pocket_kernel::KernelSnapshot::read_archive(&mut bytes.as_slice())
                .err()
                .unwrap();
            assert!(err
                .to_string()
                .contains("0x0718 (image_metadata) version 1"));
            return;
        }
        offset += 12 + u64::from_le_bytes(header[4..].try_into().unwrap()) as usize;
    }
    panic!("image metadata missing");
}

#[test]
fn gx_owner_can_suspend_in_response_to_deactivation() {
    use pocket_kernel::Dispatcher;
    let (mut cpu, mut k, mut d) = fixture();
    fullscreen_gx(&mut k, 480, 800);
    for _ in 0..2 {
        value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, 6]);
    }
    assert!(k.pocket_pc_minimized());
    assert!(!k.display_sync.suspended());
    let mut k = cold(&mut k);
    assert_eq!(
        k.posted_messages.pop_front(),
        Some((FAKE_HWND, WM_ACTIVATE, 0, 0))
    );
    for (api, suspended) in [("?GXSuspend@@YAHXZ", true), ("?GXResume@@YAHXZ", false)] {
        let thunk = pocket_kernel::Thunk {
            dll: "gx.dll".into(),
            binding: pocket_pe::ImportBinding::Name(api.into()),
            ..tests::dummy_thunk()
        };
        assert_eq!(
            d.dispatch(&mut cpu, &thunk, &mut k).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(k.display_sync.suspended(), suspended);
        if suspended {
            assert_eq!(k.posted_messages.pop_front(), Some((FAKE_HWND, 8, 0, 0)));
            assert!(k.posted_messages.is_empty());
            value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, 9]);
            assert_eq!(
                k.posted_messages.pop_front(),
                Some((FAKE_HWND, WM_ACTIVATE, 1, 0))
            );
        }
    }
    assert_eq!(k.active_window(), FAKE_HWND);
    assert!(k.gdi.shell_menus.gx_fullscreen);
}

#[test]
fn dynamic_gx_input_exports_are_distinct() {
    let (mut cpu, mut k, mut d) = fixture();
    for (api, addr) in [
        ("?GXOpenInput@@YAHXZ", 0x1110),
        ("?GXCloseInput@@YAHXZ", 0x2220),
    ] {
        k.dynamic_exports
            .entry(0x10000001)
            .or_default()
            .insert(api.into(), addr);
        wide(&mut cpu, 0x50000000, api);
        assert_eq!(
            value(
                &mut cpu,
                &mut k,
                &mut d,
                "GetProcAddressW",
                &[0x10000001, 0x50000000]
            ),
            addr
        );
    }
}

#[test]
fn pocket_pc_capture_preserves_keyboard_scans() {
    let (mut cpu, mut k, mut d) = fixture();
    fullscreen_gx(&mut k, 480, 800);
    value(&mut cpu, &mut k, &mut d, "AllKeys", &[1]);
    for (vk, scan) in [(0x0d, 0x1c), (0x72, 0x3d)] {
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "MapVirtualKeyW", &[vk, 4]),
            scan
        );
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "MapVirtualKeyW", &[scan, 3]),
            vk
        );
        assert_eq!(
            input_to_message(InputEvent::KeyDown { vk: vk as u16 }),
            Some((WM_KEYDOWN, vk, 1 | (scan << 16)))
        );
    }
}

#[test]
fn application_buttons_are_not_number_keys() {
    let (mut cpu, mut k, mut d) = fixture();
    pocket_pc_application(&mut k);
    for vk in pocket_kernel::gapi::POCKET_PC_BUTTONS {
        let key = u32::from(vk);
        let scan = key - 0xc1 + 2;
        let lp = 1;
        for mode in [0, 4] {
            assert_eq!(
                value(&mut cpu, &mut k, &mut d, "MapVirtualKeyW", &[key, mode]),
                0
            );
        }
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "MapVirtualKeyW", &[scan, 1]),
            u32::from(b'1') + key - 0xc1
        );
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "MapVirtualKeyW", &[key, 2]),
            0
        );
        assert_eq!(
            input_to_message(InputEvent::KeyDown { vk }),
            Some((WM_KEYDOWN, key, lp))
        );
        assert_eq!(repeat_message(&k, vk).unwrap().3, lp | 0x4000_0000);
        assert_eq!(
            input_to_message(InputEvent::KeyUp { vk }),
            Some((WM_KEYUP, key, lp | 0xc000_0000))
        );
    }
}

#[test]
fn physical_digit_scans_round_trip_independently_of_the_application_keys() {
    let (mut cpu, mut k, mut d) = fixture();
    pocket_pc_application(&mut k);
    for digit in b'1'..=b'4' {
        let vk = u32::from(digit);
        let scan = value(&mut cpu, &mut k, &mut d, "MapVirtualKeyW", &[vk, 0]);
        assert_eq!(scan, u32::from(digit - b'1') + 2);
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "MapVirtualKeyW", &[scan, 1]),
            vk
        );
        assert_eq!(
            input_to_message(InputEvent::KeyDown { vk: digit.into() }),
            Some((WM_KEYDOWN, vk, 1 | (scan << 16)))
        );
    }
}

#[test]
fn suspended_display_does_not_repeat_keys_across_task_switches() {
    let (mut cpu, mut k, mut d) = fixture();
    pocket_pc_application(&mut k);
    k.gdi.shell_menus.gx_fullscreen = true;
    k.controls.direct_surface_hwnd = FAKE_HWND;
    k.hold_key(0xc1, 0);
    value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, 6]);
    assert!(k.held_keys().is_empty());
    assert!(k.pocket_pc_minimized());
    k.display_sync.suspend();
    value(&mut cpu, &mut k, &mut d, "ShowWindow", &[FAKE_HWND, 6]);
    assert!(k.pocket_pc_minimized());
    assert!(!k.pressed_keys[0xc1]);
    let thunk = tests::dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &thunk,
    };
    update_key_state(&mut ctx, InputEvent::KeyDown { vk: 0x25 });
    assert!(restore_pocket_pc(ctx.kernel, FAKE_HWND));
    assert!(ctx.kernel.display_sync.suspended());
    assert!(ctx.kernel.held_keys().is_empty());
    assert_eq!(ctx.kernel.key_repeat_deadline(), None);
    update_key_state(&mut ctx, InputEvent::KeyDown { vk: 0x26 });
    assert_eq!(ctx.kernel.held_keys(), &[0x26]);
}

fn fullscreen_gx(k: &mut KernelState, width: u32, height: u32) {
    pocket_pc_application(k);
    k.framebuffer = pocket_kernel::framebuffer::deferred::DeferredFramebuffer::new(
        pocket_kernel::Framebuffer::new(width, height),
    )
    .unwrap();
    let (w, h) = k.user_screen_size();
    k.window_rects.insert(FAKE_HWND, (0, 0, w as i32, h as i32));
    k.controls.direct_surface_hwnd = FAKE_HWND;
    k.gdi.shell_menus.gx_fullscreen = true;
}

#[test]
fn pocket_pc_logical_metrics_do_not_depend_on_display_ownership() {
    let (mut cpu, mut k, mut d) = fixture();
    for (w, h, scale) in [
        (240, 320, 1),
        (400, 240, 1),
        (320, 480, 1),
        (480, 640, 2),
        (640, 480, 2),
        (800, 480, 2),
        (480, 800, 2),
    ] {
        fullscreen_gx(&mut k, w, h);
        for owner in [0, FAKE_HWND] {
            k.controls.direct_surface_hwnd = owner;
            k.gdi.shell_menus.gx_fullscreen = owner != 0;
            for (index, pixels) in [w, h].into_iter().enumerate() {
                let logical = pixels / scale;
                assert_eq!(
                    value(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "GetSystemMetrics",
                        &[index as u32]
                    ),
                    logical
                );
                assert_eq!(
                    value(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "GetDeviceCaps",
                        &[0, 8 + index as u32 * 2]
                    ),
                    logical
                );
            }
            assert_eq!((k.framebuffer.width, k.framebuffer.height), (w, h));
        }
    }
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "GetDeviceCaps", &[0, 88]),
        96
    );
    k.image_metadata.high_resolution_aware = true;
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "GetDeviceCaps", &[0, 90]),
        192
    );
    assert_eq!(k.user_screen_size(), (480, 800));
    k.image_metadata.high_resolution_aware = false;
    k.ce_version = Some((5, 0, 0));
    assert_eq!(k.user_screen_size(), (480, 800));
    k.ce_version = None;
    k.gapi_action_key = pocket_kernel::gapi::VK_A;
    assert_eq!(k.user_screen_size(), (480, 800));
}

#[test]
fn pocket_pc_subsystem_controls_metrics_and_touch_before_graphics_startup() {
    for (major, minor, aware, scale) in [
        (4u32, 20u32, false, 2u32),
        (4, 20, true, 1),
        (4, 21, false, 1),
        (5, 2, false, 1),
    ] {
        let (mut cpu, mut k, mut d) = fixture();
        k.image_metadata.process_version = (major << 16) | minor;
        k.image_metadata.high_resolution_aware = aware;
        fullscreen_gx(&mut k, 800, 480);
        k.controls.direct_surface_hwnd = 0;
        k.gdi.shell_menus.gx_fullscreen = false;
        k.pending_startup.clear();
        k.pending_create = None;
        let p = 0x50000000;
        let (w, h) = (800 / scale, 480 / scale);
        assert_eq!(value(&mut cpu, &mut k, &mut d, "GetSystemMetrics", &[0]), w);
        assert_eq!(value(&mut cpu, &mut k, &mut d, "GetSystemMetrics", &[1]), h);
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "GetDeviceCaps", &[0, 88]),
            192 / scale
        );
        value(&mut cpu, &mut k, &mut d, "GetClientRect", &[FAKE_HWND, p]);
        assert_eq!(cpu.read_u32_le(p + 8).unwrap(), w);
        assert_eq!(cpu.read_u32_le(p + 12).unwrap(), h);
        k.pending_input
            .push_back(InputEvent::PointerDown { x: 799, y: 479 });
        assert_eq!(
            value(
                &mut cpu,
                &mut k,
                &mut d,
                "PeekMessageW",
                &[p, 0, WM_LBUTTONDOWN, WM_LBUTTONDOWN, 1]
            ),
            1
        );
        assert_eq!(cpu.read_u32_le(p + 12).unwrap(), (w - 1) | ((h - 1) << 16));
    }
}

#[test]
fn legacy_gdi_doubles_only_the_presented_copy() {
    let (_, mut k, _) = fixture();
    fullscreen_gx(&mut k, 480, 800);
    k.controls.direct_surface_hwnd = 0;
    k.gdi.shell_menus.gx_fullscreen = false;
    let offset = (399 * 480 + 239) * 2;
    let end = 480 * 800 * 2;
    k.framebuffer.cpu_mut().unwrap().pixels[offset..offset + 2].copy_from_slice(&[12, 34]);
    let frame = k.presentation_framebuffer().unwrap();
    for row in [end - 960, end] {
        assert_eq!(&frame.pixels[row - 4..row], &[12, 34, 12, 34]);
    }
    drop(frame);
    k.fb_mapped = true;
    let frame = k.presentation_framebuffer().unwrap();
    assert_eq!(&frame.pixels[offset..offset + 2], &[12, 34]);
    assert_eq!(&frame.pixels[end - 4..end], &[0; 4]);
}

#[test]
fn guest_cursor_injection_round_trips_in_logical_coordinates() {
    let (mut cpu, mut k, mut d) = fixture();
    fullscreen_gx(&mut k, 480, 800);
    k.pending_startup.clear();
    k.pending_create = None;
    let p = 0x50000000;
    value(&mut cpu, &mut k, &mut d, "SetCursorPos", &[111, 189]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "PeekMessageW",
            &[p, 0, WM_MOUSEMOVE, WM_MOUSEMOVE, 1]
        ),
        1
    );
    assert_eq!(cpu.read_u32_le(p + 12).unwrap(), 111 | (189 << 16));
    value(&mut cpu, &mut k, &mut d, "GetCursorPos", &[p]);
    assert_eq!(cpu.read_u32_le(p).unwrap(), 111);
    assert_eq!(cpu.read_u32_le(p + 4).unwrap(), 189);
}

#[test]
fn physical_stylus_is_converted_once_for_peek_cursor_and_message_position() {
    let (mut cpu, mut k, mut d) = fixture();
    fullscreen_gx(&mut k, 480, 800);
    k.pending_startup.clear();
    k.pending_create = None;
    let p = 0x50000000;
    let x = 479;
    let y = 799;
    for (ev, msg) in [
        (InputEvent::PointerDown { x, y }, WM_LBUTTONDOWN),
        (InputEvent::PointerMove { x, y }, WM_MOUSEMOVE),
        (InputEvent::PointerUp { x, y }, WM_LBUTTONUP),
    ] {
        k.pending_input.push_back(ev);
        for remove in [0, 1] {
            assert_eq!(
                value(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "PeekMessageW",
                    &[p, 0, msg, msg, remove]
                ),
                1
            );
            assert_eq!(
                cpu.read_mem(p + 12, 4).unwrap(),
                (239u32 | 399 << 16).to_le_bytes()
            );
            assert_eq!(cpu.read_mem(p + 20, 4).unwrap(), 239u32.to_le_bytes());
            assert_eq!(cpu.read_mem(p + 24, 4).unwrap(), 399u32.to_le_bytes());
        }
        assert!(k.pending_input.is_empty());
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "GetMessagePos", &[]),
            239 | 399 << 16
        );
        assert_eq!(k.controls.cursor_position, (239, 399));
    }
}

#[test]
fn legacy_gx_point_mapping_includes_capture_and_signed_offsets() {
    let (mut cpu, mut k, mut d) = fixture();
    fullscreen_gx(&mut k, 800, 480);
    let p = 0x50000000;
    value(&mut cpu, &mut k, &mut d, "GetClientRect", &[FAKE_HWND, p]);
    assert_eq!(cpu.read_mem(p + 8, 4).unwrap(), 400u32.to_le_bytes());
    assert_eq!(cpu.read_mem(p + 12, 4).unwrap(), 240u32.to_le_bytes());
    k.window_rects.insert(FAKE_HWND, (10, 20, 400, 240));
    k.controls.pointer_capture.insert(0, FAKE_HWND);
    let ev = InputEvent::PointerMove { x: 9, y: 25 };
    assert_eq!(addressed_input(&k, ev).unwrap().3, 0x0005_ffff);
    words(&mut cpu, p, &[9, 25]);
    value(&mut cpu, &mut k, &mut d, "ScreenToClient", &[FAKE_HWND, p]);
    assert_eq!(cpu.read_mem(p, 4).unwrap(), (-1i32).to_le_bytes());
    assert_eq!(cpu.read_mem(p + 4, 4).unwrap(), 5u32.to_le_bytes());
    value(&mut cpu, &mut k, &mut d, "ClientToScreen", &[FAKE_HWND, p]);
    assert_eq!(cpu.read_mem(p, 4).unwrap(), 9u32.to_le_bytes());
    assert_eq!(cpu.read_mem(p + 4, 4).unwrap(), 25u32.to_le_bytes());
}

#[test]
fn directory_watch_restores_pending_names_and_rearms_after_read() {
    use pocket_kernel::ce_services::FileChange;
    let (mut cpu, mut k, mut d) = fixture();
    let h = value(&mut cpu, &mut k, &mut d, "CreateEventW", &[0, 1, 0, 0]);
    assert_ne!(h, 0);
    k.watch_directory(h, r"\Documents", false, 0x80000001)
        .unwrap();
    let change = FileChange {
        event: 2,
        path: r"\Documents\a".into(),
        destination: None,
    };
    k.notify_directories(&change).unwrap();
    let restored = cold(&mut k);
    assert!(restored.object_handles.services.has_directory_watches());
    assert!(restored.events.get(&h).unwrap().signalled);
    let (record, remaining) = restored.read_directory_changes(h, 16).unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(&record[12..], b"a\0\0\0");
    assert!(!restored.events.get(&h).unwrap().signalled);
    restored.notify_directories(&change).unwrap();
    assert!(restored.events.get(&h).unwrap().signalled);
}

#[test]
fn taskbar_switch_raises_the_target_without_moving_keyboard_focus() {
    let (_, mut k, _) = fixture();
    let (a, b) = (0x111, 0x112);
    parent(&mut k);
    k.controls.focus = a;
    for hwnd in [b, a] {
        k.window_classes.insert(hwnd, "Application".into());
        k.window_styles.insert(hwnd, (0x10cf0000, 0));
        k.window_rects.insert(hwnd, (0, 0, 200, 180));
        k.window_visibility.insert(hwnd, true);
        k.window_procs.insert(hwnd, 0x1234);
        raise_window_panels(&mut k, hwnd);
    }
    let visible = [(a, true), (b, true)];
    super::tests::assert_window_state(&k, (a, a), &visible, &[], &[b, a], &[]);
    assert!(activate_taskbar_window(&mut k, b));
    super::tests::assert_window_state(&k, (b, a), &visible, &[], &[a, b], &[]);
    assert!(activate_taskbar_window(&mut k, a));
    super::tests::assert_window_state(&k, (a, a), &visible, &[], &[b, a], &[]);
}
