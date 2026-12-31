use super::{WM_ACTIVATE, WM_SETFOCUS, WS_EX_NOACTIVATE};
use crate::mfc::{
    drive,
    tests::{drive_with, framework_setup},
};
use pocket_cpu::{regs::ArmReg, Cpu};
use pocket_kernel::{KernelState, Thunk};
use pocket_pe::ImportBinding;

const OLD: u32 = 0xdead_1000;
const NEW: u32 = 0xdead_2000;
const PROC: u32 = 0x6000;

fn window(k: &mut KernelState, hwnd: u32, visible: bool) {
    k.window_classes.insert(hwnd, "ActivationTest".into());
    k.window_procs.insert(hwnd, PROC);
    k.window_styles
        .insert(hwnd, (if visible { 0x1000_0000 } else { 0 }, 0));
    k.window_visibility.insert(hwnd, visible);
    k.window_rects.insert(hwnd, (0, 0, 240, 320));
}

fn entry(name: &str) -> Thunk {
    Thunk {
        thunk_va: 0x7000_0000,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name(name.into()),
        friendly_name: None,
    }
}

const CHILD: u32 = 0xdead_1100;
const WM_KILLFOCUS: u32 = 8;
const INACTIVE: [u32; 4] = [OLD, WM_ACTIVATE, 0, NEW];
const ACTIVE: [u32; 4] = [NEW, WM_ACTIVATE, 1, OLD];

fn show(
    cpu: &mut dyn Cpu,
    k: &mut KernelState,
    d: &mut crate::WinCeDispatcher,
    cmd: u32,
    mut handler: impl FnMut([u32; 4], &mut KernelState),
) -> Vec<[u32; 4]> {
    cpu.write_arg(0, NEW).unwrap();
    cpu.write_arg(1, cmd).unwrap();
    let mut messages = Vec::new();
    let sp = cpu.read_reg(ArmReg::Sp).unwrap();
    let result = drive_with(cpu, k, d, entry("ShowWindow"), 128, |pc, cpu, k, _| {
        assert_eq!(pc, PROC);
        let args = std::array::from_fn(|i| cpu.read_arg(i as u8).unwrap());
        messages.push(args);
        handler(args, k);
        0
    });
    assert_eq!(result, 1);
    assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), sp);
    messages
}

fn pair(k: &mut KernelState) {
    window(k, OLD, true);
    window(k, NEW, false);
    k.activate_and_focus_window(OLD);
}

#[test]
fn secondary_activation_precedes_focus_and_repeated_show_respects_null_focus() {
    let (mut cpu, mut k, mut d) = framework_setup();
    pair(&mut k);
    let messages = show(&mut cpu, &mut k, &mut d, 5, |_, _| {});
    assert_eq!(
        messages,
        [
            INACTIVE,
            ACTIVE,
            [OLD, WM_KILLFOCUS, NEW, 0],
            [NEW, WM_SETFOCUS, OLD, 0]
        ]
    );
    assert_eq!((k.active_window(), k.controls.focus), (NEW, NEW));
    for focused in [NEW, 0] {
        k.controls.focus = focused;
        assert!(show(&mut cpu, &mut k, &mut d, 5, |_, _| {}).is_empty());
        assert_eq!(k.controls.focus, focused);
    }
}

#[test]
fn focus_on_a_child_does_not_consume_the_parents_activation() {
    for redirect_at in [INACTIVE, ACTIVE] {
        let (mut cpu, mut k, mut d) = framework_setup();
        pair(&mut k);
        window(&mut k, CHILD, true);
        k.window_styles.get_mut(&CHILD).unwrap().0 |= 0x4000_0000;
        k.window_parents.insert(CHILD, NEW);
        let messages = show(&mut cpu, &mut k, &mut d, 5, |args, k| {
            if args == redirect_at {
                k.controls.focus = CHILD;
            }
        });
        assert_eq!(messages, [INACTIVE, ACTIVE]);
        assert_eq!((k.active_window(), k.controls.focus), (NEW, CHILD));
    }
}

#[test]
fn callbacks_stop_when_the_target_is_no_longer_eligible() {
    let changes: [fn(&mut KernelState); 4] = [
        |k| {
            k.window_visibility.insert(NEW, false);
        },
        |k| k.discard_one_window_metadata(&NEW),
        |k| k.activate_preserving_focus(OLD),
        |k| k.window_styles.get_mut(&NEW).unwrap().0 |= 0x0800_0000,
    ];
    for change in changes {
        for interrupt in [INACTIVE, ACTIVE] {
            let (mut cpu, mut k, mut d) = framework_setup();
            pair(&mut k);
            let messages = show(&mut cpu, &mut k, &mut d, 5, |args, k| {
                if args == interrupt {
                    change(k);
                }
            });
            assert_eq!(messages.last(), Some(&interrupt));
            assert_eq!(k.controls.focus, OLD);
        }
    }
}

#[test]
fn nonactivating_shows_do_not_steal_focus() {
    for (cmd, style, ex) in [
        (0, 0, 0),
        (4, 0, 0),
        (6, 0, 0),
        (7, 0, 0),
        (8, 0, 0),
        (5, 0, WS_EX_NOACTIVATE),
        (5, 0x4000_0000, 0),
        (5, 0x0800_0000, 0),
    ] {
        let (mut cpu, mut k, mut d) = framework_setup();
        pair(&mut k);
        k.window_styles.insert(NEW, (style, ex));
        assert!(show(&mut cpu, &mut k, &mut d, cmd, |_, _| {}).is_empty());
        assert_eq!((k.active_window(), k.controls.focus), (OLD, OLD));
    }
}

#[test]
fn a_foreign_queue_receives_no_synchronous_focus_or_activation_calls() {
    let (mut cpu, mut k, mut d) = framework_setup();
    pair(&mut k);
    k.window_threads.insert(NEW, k.current_thread + 1);
    assert!(show(&mut cpu, &mut k, &mut d, 5, |_, _| {}).is_empty());
    assert_eq!(k.controls.focus, OLD);
}

#[test]
fn move_window_repaints_only_when_the_bounds_change() {
    let (mut cpu, mut k, mut d) = framework_setup();
    window(&mut k, NEW, true);
    let mut shift = |k: &mut KernelState, x: u32| {
        for (index, value) in [NEW, x, 0, 240].into_iter().enumerate() {
            cpu.write_arg(index as u8, value).unwrap();
        }
        let sp = cpu.read_reg(ArmReg::Sp).unwrap();
        cpu.write_mem(sp, &320u32.to_le_bytes()).unwrap();
        cpu.write_mem(sp + 4, &1u32.to_le_bytes()).unwrap();
        let result = drive(&mut cpu, k, &mut d, entry("MoveWindow"), |_, _| 0);
        assert_eq!(result, 1);
        k.gdi.pending_window_updates.remove(&NEW).is_some()
    };
    assert!(!shift(&mut k, 0));
    assert!(shift(&mut k, 8));
    assert!(!shift(&mut k, 8));
}

#[test]
fn missing_message_service_releases_the_show_frame() {
    use pocket_kernel::{Dispatcher, KernelError};
    let (mut cpu, mut k, mut d) = framework_setup();
    pair(&mut k);
    k.dynamic_exports
        .get_mut(&1)
        .unwrap()
        .remove("SendMessageW")
        .unwrap();
    let exports = k.dynamic_exports[&1].clone();
    let sp = cpu.read_reg(ArmReg::Sp).unwrap();
    let free = k.heap.free_bytes();
    cpu.write_arg(0, NEW).unwrap();
    cpu.write_arg(1, 5).unwrap();
    let result = d.dispatch(&mut cpu, &entry("ShowWindow"), &mut k);
    assert!(
        matches!(result, Err(KernelError::Dispatch(reason)) if reason.contains("SendMessageW"))
    );
    assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), sp);
    assert_eq!(k.dynamic_exports[&1], exports);
    assert_eq!(k.heap.free_bytes(), free);
    assert_eq!(k.controls.focus, OLD);
}

#[test]
fn preexisting_child_focus_does_not_prevent_activation() {
    let (mut cpu, mut k, mut d) = framework_setup();
    pair(&mut k);
    window(&mut k, CHILD, true);
    k.window_styles.get_mut(&CHILD).unwrap().0 |= 0x4000_0000;
    k.window_parents.insert(CHILD, NEW);
    k.controls.focus = CHILD;
    assert_eq!(
        show(&mut cpu, &mut k, &mut d, 5, |_, _| {}),
        [INACTIVE, ACTIVE]
    );
    assert_eq!(k.controls.focus, CHILD);
}
