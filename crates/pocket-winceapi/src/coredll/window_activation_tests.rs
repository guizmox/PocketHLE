use crate::mfc::{drive, tests::framework_setup};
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

#[test]
fn showing_a_second_top_level_window_moves_the_focus_before_returning() {
    let (mut cpu, mut k, mut d) = framework_setup();
    window(&mut k, OLD, true);
    window(&mut k, NEW, false);
    k.controls.focus = OLD;
    cpu.write_arg(0, NEW).unwrap();
    cpu.write_arg(1, 5).unwrap();
    let mut messages = Vec::new();
    drive(&mut cpu, &mut k, &mut d, entry("ShowWindow"), |pc, cpu| {
        assert_eq!(pc, PROC);
        messages.push((
            cpu.read_arg(0).unwrap(),
            cpu.read_arg(1).unwrap(),
            cpu.read_arg(2).unwrap(),
        ));
        0
    });
    assert_eq!(k.controls.focus, NEW);
    assert_eq!(k.active_window(), NEW);
    let at = |wanted| messages.iter().position(|m| *m == wanted).unwrap();
    // WM_ACTIVATE for the activated window, then its WM_SETFOCUS.
    assert!(at((NEW, 6, 1)) < at((NEW, 7, OLD)));
    // A repeated ShowWindow must not activate or refocus the same window.
    messages.clear();
    cpu.write_arg(0, NEW).unwrap();
    cpu.write_arg(1, 5).unwrap();
    drive(&mut cpu, &mut k, &mut d, entry("ShowWindow"), |_, cpu| {
        messages.push((cpu.read_arg(0).unwrap(), cpu.read_arg(1).unwrap(), 0));
        0
    });
    assert!(!messages.iter().any(|m| matches!(m.1, 6 | 7)));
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
