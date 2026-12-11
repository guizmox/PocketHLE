use super::*;
use crate::bluetooth::tests::{call, setup};
#[test]
fn press_is_reported_once_before_and_after_message_delivery() {
    let (mut cpu, mut k, mut d) = setup();
    k.pending_input.push_back(InputEvent::KeyDown { vk: 0x25 });
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetAsyncKeyState",
            &[0x25]
        ),
        DispatchOutcome::ReturnedR0(0xffff8001)
    ));
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetAsyncKeyState",
            &[0x25]
        ),
        DispatchOutcome::ReturnedR0(0xffff8000)
    ));
    k.pop_pending_input();
    k.pressed_keys[0x25] = true;
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetAsyncKeyState",
            &[0x25]
        ),
        DispatchOutcome::ReturnedR0(0xffff8000)
    ));
    k.pending_input.push_back(InputEvent::KeyUp { vk: 0x25 });
    k.pending_input.push_back(InputEvent::KeyDown { vk: 0x25 });
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetKeyState",
            &[0x25]
        ),
        DispatchOutcome::ReturnedR0(0xffff8000)
    ));
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetAsyncKeyState",
            &[0x25]
        ),
        DispatchOutcome::ReturnedR0(0xffff8001)
    ));
}
#[test]
fn quick_tap_survives_release_and_filtered_or_sdl_removal() {
    for vk in [1, 0x26, 0xc1] {
        let (mut cpu, mut k, mut d) = setup();
        if vk == 1 {
            k.pending_input
                .push_back(InputEvent::PointerDown { x: 20, y: 30 });
            k.pending_input
                .push_back(InputEvent::PointerUp { x: 20, y: 30 });
        } else {
            k.pending_input.push_back(InputEvent::KeyDown { vk });
            k.pending_input.push_back(InputEvent::KeyUp { vk });
        }
        k.remove_pending_input(0);
        k.pop_pending_input();
        assert!(matches!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetAsyncKeyState",
                &[u32::from(vk)]
            ),
            DispatchOutcome::ReturnedR0(1)
        ));
        assert!(matches!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetAsyncKeyState",
                &[u32::from(vk)]
            ),
            DispatchOutcome::ReturnedR0(0)
        ));
    }
}
#[test]
fn pending_stylus_and_mouse_buttons_report_the_current_held_state() {
    let (mut cpu, mut k, mut d) = setup();
    k.pending_input
        .push_back(InputEvent::PointerDown { x: 10, y: 20 });
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetAsyncKeyState",
            &[1]
        ),
        DispatchOutcome::ReturnedR0(0xffff8001)
    ));
    assert!(matches!(
        call(&mut cpu, &mut k, &mut d, "coredll.dll", "GetKeyState", &[1]),
        DispatchOutcome::ReturnedR0(0xffff8000)
    ));
    k.pending_input
        .push_back(InputEvent::PointerUp { x: 10, y: 20 });
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetAsyncKeyState",
            &[1]
        ),
        DispatchOutcome::ReturnedR0(0)
    ));
}
#[test]
fn pocket_pc_polling_stays_active_until_direction_or_stylus_release() {
    for vk in [1, 0x25, 0x26, 0x27, 0x28] {
        let (mut cpu, mut k, mut d) = setup();
        k.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
        let down = if vk == 1 {
            InputEvent::PointerDown { x: 10, y: 20 }
        } else {
            InputEvent::KeyDown { vk }
        };
        let up = if vk == 1 {
            InputEvent::PointerUp { x: 10, y: 20 }
        } else {
            InputEvent::KeyUp { vk }
        };
        k.pending_input.push_back(down);
        for _ in 0..10 {
            assert!(matches!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "GetAsyncKeyState",
                    &[u32::from(vk)]
                ),
                DispatchOutcome::ReturnedR0(0xffff8001)
            ));
        }
        k.pending_input.push_back(up);
        assert!(matches!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetAsyncKeyState",
                &[u32::from(vk)]
            ),
            DispatchOutcome::ReturnedR0(0)
        ));
    }
}
#[test]
fn gizmondo_shift_remains_active_until_tab_release() {
    let (mut cpu, mut k, mut d) = setup();
    k.registry.set_volatile_value(
        r"HKLM\System\Platform",
        "PlatformType",
        pocket_kernel::registry::RegistryValue::Sz("Gizmondo Terminal".into()),
    );
    k.pending_input.push_back(InputEvent::KeyDown { vk: 0x09 });
    for expected in [0xffff8001, 0xffff8001, 0] {
        if expected == 0 {
            k.pending_input.push_back(InputEvent::KeyUp { vk: 0x09 });
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetAsyncKeyState",
                &[0x09]
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
}

#[test]
fn held_key_repeat_does_not_create_new_presses() {
    let (mut cpu, mut k, mut d) = setup();
    k.pending_input.push_back(InputEvent::KeyDown { vk: 0x27 });
    let _ = call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "GetAsyncKeyState",
        &[0x27],
    );
    k.pending_input.push_back(InputEvent::KeyDown { vk: 0x27 });
    assert!(matches!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetAsyncKeyState",
            &[0x27]
        ),
        DispatchOutcome::ReturnedR0(0xffff8000)
    ));
}
