use super::*;
use pocket_cpu::{stub::StubCpu, Cpu};
use pocket_kernel::Dispatcher;
use pocket_pe::ImportBinding;

fn fixture() -> (StubCpu, KernelState, WinCeDispatcher) {
    let mut cpu = super::super::tests::scanf_cpu();
    cpu.map_region(0x10000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut state = super::super::tests::fresh_kernel();
    for hwnd in [0x111, 0x112] {
        state.window_rects.insert(hwnd, (1, 2, 30, 40));
        state.window_classes.insert(hwnd, "FRAME".into());
        state.window_threads.insert(hwnd, 0);
    }
    (cpu, state, WinCeDispatcher::new())
}
fn invoke(
    cpu: &mut dyn Cpu,
    k: &mut KernelState,
    d: &mut WinCeDispatcher,
    name: &str,
    args: &[u32],
) -> DispatchOutcome {
    let sp = cpu.read_reg(ArmReg::Sp).unwrap();
    for (i, &v) in args.iter().enumerate() {
        if i < 4 {
            cpu.write_arg(i as u8, v).unwrap();
        } else {
            cpu.write_mem(sp + (i as u32 - 4) * 4, &v.to_le_bytes())
                .unwrap();
        }
    }
    let thunk = pocket_kernel::Thunk {
        thunk_va: if name == "EndDeferWindowPos" {
            0x70001000
        } else {
            0x70002000
        },
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name(name.into()),
        friendly_name: Some(name.into()),
    };
    d.dispatch(cpu, &thunk, k).unwrap()
}
fn value(
    cpu: &mut dyn Cpu,
    k: &mut KernelState,
    d: &mut WinCeDispatcher,
    name: &str,
    args: &[u32],
) -> u32 {
    let DispatchOutcome::ReturnedR0(value) = invoke(cpu, k, d, name, args) else {
        panic!("unexpected callback");
    };
    value
}
fn string(cpu: &mut dyn Cpu, at: u32, text: &str) {
    cpu.write_mem(
        at,
        &text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
}
fn batch(cpu: &mut dyn Cpu, k: &mut KernelState, d: &mut WinCeDispatcher) -> u32 {
    let h = value(cpu, k, d, "BeginDeferWindowPos", &[2]);
    assert_ne!(h, 0);
    for hwnd in [0x111, 0x112] {
        assert_eq!(
            value(
                cpu,
                k,
                d,
                "DeferWindowPos",
                &[h, hwnd, 0, 10, 20, 50, 60, 0x14]
            ),
            h
        );
    }
    h
}
#[test]
fn properties_copy_utf16_keys_borrow_values_and_retire_only_the_destroyed_window() {
    let (mut cpu, mut k, mut d) = fixture();
    let owned = value(&mut cpu, &mut k, &mut d, "LocalAlloc", &[0, 12]);
    string(&mut cpu, 0x11000, "Native subclass");
    let before = k.heap.free_bytes();
    for (hwnd, data) in [(0x111, owned), (0x112, 7)] {
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "SetPropW", &[hwnd, 0x11000, data]),
            1
        );
    }
    string(&mut cpu, 0x12000, "Native subclass");
    cpu.write_mem(0x11000, &[0; 32]).unwrap();
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "GetPropW", &[0x111, 0x12000]),
        owned
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SetProp", &[0x111, 17, 99]),
        1
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "RemovePropW", &[0x111, 17]),
        99
    );
    let child = k.controls.create(
        0x111,
        ControlClass::Button,
        8,
        "child".into(),
        0x50000000,
        0,
        0,
        20,
        20,
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SetPropW", &[child, 17, 7]),
        1
    );
    let thunk = super::super::tests::dummy_thunk();
    discard_window_metadata(
        &mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &thunk,
        },
        &0x111,
    )
    .unwrap();
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "GetProp", &[0x112, 0x12000]),
        7
    );
    assert!(!k.window_aux.properties.contains_key(&child));
    assert!(k.heap.owns_global_block(owned));
    assert_eq!(k.heap.free_bytes(), before);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "LocalFree", &[owned]), 0);
}
#[test]
fn layouts_commit_together_notify_synchronously_and_never_rewrite_the_callers_stack() {
    let (mut cpu, mut k, mut d) = fixture();
    let before = k.heap.free_bytes();
    let h = batch(&mut cpu, &mut k, &mut d);
    // A later NOSIZE retains the first requested size for the same window.
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "DeferWindowPos",
            &[h, 0x111, 0, 12, 22, 0, 0, 0x15]
        ),
        h
    );
    assert_eq!(k.window_rects[&0x111], (1, 2, 30, 40));
    k.window_procs.insert(0x111, 0x2100);
    k.window_procs.insert(0x112, 0x2200);
    cpu.write_reg(ArmReg::Lr, 0xabcdef00).unwrap();
    let stack = cpu.read_mem(0x9000, 16).unwrap();
    let mut result = invoke(&mut cpu, &mut k, &mut d, "EndDeferWindowPos", &[h]);
    assert_eq!(k.window_rects[&0x111], (12, 22, 50, 60));
    assert_eq!(k.window_rects[&0x112], (10, 20, 50, 60));
    let mut messages = Vec::new();
    while let DispatchOutcome::JumpTo(_) = result {
        let hwnd = cpu.read_reg(ArmReg::R0).unwrap();
        let message = cpu.read_reg(ArmReg::R1).unwrap();
        messages.push((hwnd, message));
        if message == 0x47 {
            assert_eq!(cpu.read_reg(ArmReg::R3).unwrap(), h);
            assert_eq!(cpu.read_u32_le(h).unwrap(), hwnd);
        }
        assert_eq!(value(&mut cpu, &mut k, &mut d, "LocalFree", &[h]), h);
        result = invoke(&mut cpu, &mut k, &mut d, "EndDeferWindowPos", &[0xdeadbeef]);
        assert!(messages.len() <= 4);
    }
    assert_eq!(
        messages,
        [(0x111, 5), (0x111, 0x47), (0x112, 5), (0x112, 0x47)]
    );
    assert_eq!(result, DispatchOutcome::ReturnedR0(1));
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0xabcdef00);
    assert_eq!(cpu.read_mem(0x9000, 16).unwrap(), stack);
    assert!(k.window_aux.frames.is_empty());
    assert!(k.notify_message_frames.is_empty());
    assert_eq!(k.heap.free_bytes(), before);
}
#[test]
fn invalid_batches_and_nonlocal_unwind_refund_their_system_blocks() {
    let (mut cpu, mut k, mut d) = fixture();
    let before = k.heap.free_bytes();
    for _ in 0..16 {
        let h = batch(&mut cpu, &mut k, &mut d);
        assert_eq!(
            value(
                &mut cpu,
                &mut k,
                &mut d,
                "DeferWindowPos",
                &[h, 0, 0, 0, 0, 2, 2, 0]
            ),
            0
        );
        assert_eq!(k.heap.msize(h), None);
        assert_eq!(k.window_rects[&0x111], (1, 2, 30, 40));
    }
    let h = batch(&mut cpu, &mut k, &mut d);
    k.window_procs.insert(0x111, 0x2100);
    assert!(matches!(
        invoke(&mut cpu, &mut k, &mut d, "EndDeferWindowPos", &[h]),
        DispatchOutcome::JumpTo(_)
    ));
    let thunk = super::super::tests::dummy_thunk();
    crate::callback_unwind::to_stack(
        &mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &thunk,
        },
        0x9000,
    )
    .unwrap();
    assert!(k.window_aux.frames.is_empty());
    assert!(k.notify_message_frames.is_empty());
    assert_eq!(k.heap.free_bytes(), before);
    let h = batch(&mut cpu, &mut k, &mut d);
    k.main_thread.exit_code = Some(0);
    k.reclaim_finished_stacks(&mut cpu).unwrap();
    assert_eq!(k.heap.msize(h), None);
    assert_eq!(k.heap.free_bytes(), before);
}
#[cfg(feature = "unicorn-tests")]
#[test]
fn deferred_callbacks_and_window_properties_survive_serialized_cold_arm_restore() {
    use pocket_cpu::unicorn::UnicornCpu;
    use pocket_snapshot::fields::{FieldSet, Plan};
    let (_, mut k, mut d) = fixture();
    let mut cpu = UnicornCpu::new().unwrap();
    cpu.map_region(0x1000, 0x1f000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
    string(&mut cpu, 0x11000, "Saved property");
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SetPropW", &[0x111, 0x11000, 77]),
        1
    );
    let before = k.heap.free_bytes();
    let h = batch(&mut cpu, &mut k, &mut d);
    k.window_procs.insert(0x111, 0x2100);
    k.window_procs.insert(0x112, 0x2200);
    assert!(matches!(
        invoke(&mut cpu, &mut k, &mut d, "EndDeferWindowPos", &[h]),
        DispatchOutcome::JumpTo(_)
    ));
    assert!(matches!(
        invoke(&mut cpu, &mut k, &mut d, "EndDeferWindowPos", &[0]),
        DispatchOutcome::JumpTo(_)
    ));
    assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 0x47);
    let saved = k.capture_snapshot().unwrap();
    let mut records = Vec::new();
    Plan::new(&saved).unwrap().write(&mut records).unwrap();
    let memory = serde_json::to_vec(&cpu.capture_arm_memory().unwrap()).unwrap();
    drop(saved);
    drop(k);
    drop(cpu);
    let mut restored = super::super::tests::fresh_kernel();
    pocket_kernel::KernelSnapshot::read_archive(&mut records.as_slice())
        .unwrap()
        .restore(&mut restored)
        .unwrap();
    let mut cpu = UnicornCpu::new().unwrap();
    cpu.restore_arm_memory(
        serde_json::from_slice(&memory).unwrap(),
        restored.heap.image_page_budget(),
    )
    .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
    assert_eq!(
        value(
            &mut cpu,
            &mut restored,
            &mut d,
            "GetPropW",
            &[0x111, 0x11000]
        ),
        77
    );
    assert!(matches!(
        invoke(&mut cpu, &mut restored, &mut d, "EndDeferWindowPos", &[0]),
        DispatchOutcome::JumpTo(0x2200)
    ));
    assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 5);
    assert!(matches!(
        invoke(&mut cpu, &mut restored, &mut d, "EndDeferWindowPos", &[0]),
        DispatchOutcome::JumpTo(0x2200)
    ));
    assert_eq!(
        value(&mut cpu, &mut restored, &mut d, "EndDeferWindowPos", &[0]),
        1
    );
    assert_eq!(restored.heap.free_bytes(), before);
    assert!(restored.window_aux.frames.is_empty());
}

#[test]
fn batch_quota_and_foreign_thread_failures_preserve_live_owners_and_release_at_exit() {
    let (mut cpu, mut k, mut d) = fixture();
    let before = k.heap.free_bytes();
    let h = batch(&mut cpu, &mut k, &mut d);
    k.current_thread = 1;
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "EndDeferWindowPos", &[h]),
        0
    );
    assert_eq!(k.thread_last_errors[&1], 5);
    assert!(k.window_aux.batches.contains_key(&h));
    k.current_thread = 0;
    assert_eq!(value(&mut cpu, &mut k, &mut d, "OpenClipboard", &[0]), 1);
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SetClipboardData", &[99, h]),
        0
    );
    assert_eq!(k.thread_last_errors[&0], 87);
    assert!(k.window_aux.batches.contains_key(&h));
    assert_eq!(value(&mut cpu, &mut k, &mut d, "CloseClipboard", &[]), 1);
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "EndDeferWindowPos", &[h]),
        1
    );
    for _ in 0..MAX_BATCHES {
        assert_ne!(
            value(&mut cpu, &mut k, &mut d, "BeginDeferWindowPos", &[0]),
            0
        );
    }
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "BeginDeferWindowPos", &[0]),
        0
    );
    assert_eq!(k.thread_last_errors[&0], 8);
    k.main_thread.exit_code = Some(0);
    k.reclaim_finished_stacks(&mut cpu).unwrap();
    assert!(k.window_aux.batches.is_empty());
    assert_eq!(k.heap.free_bytes(), before);
}
