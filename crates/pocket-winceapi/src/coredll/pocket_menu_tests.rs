use super::*;
use crate::bluetooth::tests::{call, setup};
use pocket_cpu::Cpu;
use pocket_kernel::MenuItem;
#[test]
fn legacy_mfc_menu_and_append_toolbar_keep_labels_and_submenus() {
    let (mut cpu, mut k, mut d) = setup();
    cpu.map_region(
        0x10000,
        0x4000,
        pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE,
    )
    .unwrap();
    k.menu_items.insert(
        10,
        vec![MenuItem {
            text: "&File".encode_utf16().collect(),
            submenu: 11,
            ..Default::default()
        }],
    );
    k.menu_items.insert(11, vec![]);
    let mut info = [0u8; 44];
    info[4..8].copy_from_slice(&0x10u32.to_le_bytes());
    info[36..40].copy_from_slice(&0x13000u32.to_le_bytes());
    info[40..44].copy_from_slice(&16u32.to_le_bytes());
    cpu.write_mem(0x2000, &info).unwrap();
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetMenuItemInfoW",
            &[10, 0, 1, 0x2000]
        ),
        DispatchOutcome::ReturnedR0(1)
    ));
    assert_eq!(cpu.read_u32_le(0x2028).unwrap(), 5);
    k.menu_items.insert(12, vec![]);
    let hwnd = 0xdead0b01;
    k.gdi.shell_menus.bars.insert(
        hwnd,
        pocket_kernel::shell_menu::Bar {
            bounds: None,
            close_button: false,
            owner: 123,
            menu: 12,
            sip: true,
            background: 0,
        },
    );
    cpu.write_mem(
        0x2200,
        &[u32::MAX - 1, 55, 0x9804, 11, 0x13000]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "SendMessageW",
            &[hwnd, 0x415, 0xffff, 0x2200]
        ),
        DispatchOutcome::ReturnedR0(1)
    ));
    assert_eq!(
        k.menu_items[&12][0].text,
        "&File".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(k.menu_items[&12][0].submenu, 11);
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "SendMessageW",
            &[hwnd, 0x416, 0, 0]
        ),
        DispatchOutcome::ReturnedR0(1)
    ));
    assert!(k.menu_items[&12].is_empty());
}
#[test]
fn popup_signatures_return_commands_and_cancel_without_notifications() {
    for ex in [false, true] {
        let (mut cpu, mut k, mut d) = setup();
        k.window_classes.insert(123, "Custom".into());
        k.window_visibility.insert(123, true);
        k.menu_items.insert(
            11,
            vec![
                MenuItem {
                    id: 201,
                    text: vec![65],
                    ..Default::default()
                },
                MenuItem {
                    id: 202,
                    text: vec![66],
                    ..Default::default()
                },
            ],
        );
        let name = if ex {
            "TrackPopupMenuEx"
        } else {
            "TrackPopupMenu"
        };
        let args = if ex {
            vec![11, 0x100, 10, 30, 123, 0]
        } else {
            vec![11, 0x100, 10, 30, 0, 123, 0]
        };
        assert!(matches!(
            call(&mut cpu, &mut k, &mut d, "coredll.dll", name, &args),
            DispatchOutcome::JumpTo(_)
        ));
        let raw = k.framebuffer.resident_cpu().unwrap().pixels.clone();
        assert_ne!(k.presentation_framebuffer().unwrap().pixels, raw);
        assert_eq!(k.framebuffer.resident_cpu().unwrap().pixels, raw);
        k.pending_input
            .push_back(InputEvent::PointerDown { x: 20, y: 55 });
        k.pending_input
            .push_back(InputEvent::PointerUp { x: 20, y: 55 });
        assert!(matches!(
            call(&mut cpu, &mut k, &mut d, "coredll.dll", name, &args),
            DispatchOutcome::ReturnedR0(202)
        ));
        assert!(k.posted_messages.is_empty());
        assert!(k.gdi.shell_menus.tracking.is_none());
        assert!(matches!(
            call(&mut cpu, &mut k, &mut d, "coredll.dll", name, &args),
            DispatchOutcome::JumpTo(_)
        ));
        k.pending_input.push_back(InputEvent::KeyDown { vk: 0x1b });
        assert!(matches!(
            call(&mut cpu, &mut k, &mut d, "coredll.dll", name, &args),
            DispatchOutcome::ReturnedR0(0)
        ));
        assert!(k.posted_messages.is_empty());
    }
}
