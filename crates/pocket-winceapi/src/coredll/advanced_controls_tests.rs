//! ABI, ownership and serialized callback tests for the shared controls.
use super::*;
use pocket_cpu::{stub::StubCpu, Cpu};
use pocket_kernel::controls::common::{TreeItem, TREE_LAST, TREE_ROOT};
use pocket_kernel::Dispatcher;
use pocket_pe::ImportBinding;
pub(super) fn fixture() -> (StubCpu, KernelState, WinCeDispatcher) {
    let mut cpu = tests::scanf_cpu();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut k = tests::fresh_kernel();
    k.window_classes.insert(0x111, "PARENT".into());
    k.window_threads.insert(0x111, 0);
    (cpu, k, WinCeDispatcher::new())
}
pub(super) fn invoke(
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
    let t = pocket_kernel::Thunk {
        thunk_va: if name == "SendMessageW" {
            0x70001000
        } else if name == "DestroyWindow" {
            0x70002000
        } else {
            0x70003000
        },
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name(name.into()),
        friendly_name: None,
    };
    d.dispatch(cpu, &t, k).unwrap()
}
pub(super) fn value(
    cpu: &mut dyn Cpu,
    k: &mut KernelState,
    d: &mut WinCeDispatcher,
    name: &str,
    args: &[u32],
) -> u32 {
    match invoke(cpu, k, d, name, args) {
        DispatchOutcome::ReturnedR0(v) => v,
        out => panic!("unexpected callback {out:?}"),
    }
}
pub(super) fn words(cpu: &mut dyn Cpu, p: u32, v: &[u32]) {
    cpu.write_mem(
        p,
        &v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(),
    )
    .unwrap();
}
pub(super) fn wide(cpu: &mut dyn Cpu, p: u32, v: &str) {
    cpu.write_mem(
        p,
        &v.encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
}
pub(super) fn control(k: &mut KernelState, class: ControlClass, style: u32) -> u32 {
    let h = k.controls.create(
        0x111,
        class,
        77,
        String::new(),
        0x50010000 | style,
        0,
        0,
        180,
        120,
    );
    k.window_threads.insert(h, 0);
    h
}
fn item(k: &mut KernelState, h: u32, parent: u32, text: &str, data: u32) -> u32 {
    k.controls.get_mut(h).unwrap().tree.insert(
        parent,
        TREE_LAST,
        TreeItem {
            text: text.into(),
            data,
            image: -1,
            selected_image: -1,
            ..Default::default()
        },
    )
}
#[test]
fn actual_system_classes_create_without_inheriting_the_parent_proc() {
    let (mut cpu, mut k, mut d) = fixture();
    k.wnd_proc = 0x2100;
    k.window_procs.insert(0x111, 0x2100);
    for (class, expected) in [
        ("msctls_updown32", ControlClass::UpDown),
        ("SysTreeView32", ControlClass::TreeView),
        ("SysHeader32", ControlClass::Header),
    ] {
        wide(&mut cpu, 0x1100, class);
        let h = value(
            &mut cpu,
            &mut k,
            &mut d,
            "CreateWindowExW",
            &[0, 0x1100, 0, 0x50010000, 0, 0, 120, 40, 0x111, 9, 0, 0],
        );
        assert_eq!(k.controls.get(h).unwrap().class, expected);
        assert!(!k.window_procs.contains_key(&h));
        assert_eq!(
            value(&mut cpu, &mut k, &mut d, "GetClassNameW", &[h, 0x1200, 64]),
            class.len() as u32
        );
        assert_eq!(
            cpu.read_mem(0x1200, (class.len() * 2) as u32).unwrap(),
            class
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
    }
}
#[test]
fn numeric_full_range_buddy_parsing_bases_and_immediate_acceleration_are_real() {
    let (mut cpu, mut k, mut d) = fixture();
    let edit = control(&mut k, ControlClass::Edit, 0);
    let h = control(&mut k, ControlClass::UpDown, 2 | 0x80);
    let send = |cpu: &mut dyn Cpu, k: &mut KernelState, d: &mut WinCeDispatcher, m, w, l| {
        value(cpu, k, d, "SendMessageW", &[h, m, w, l])
    };
    send(
        &mut cpu,
        &mut k,
        &mut d,
        0x46f,
        i32::MIN as u32,
        i32::MAX as u32,
    );
    send(&mut cpu, &mut k, &mut d, 0x469, edit, 0);
    send(&mut cpu, &mut k, &mut d, 0x471, 0, i32::MIN as u32);
    assert_eq!(k.controls.get(edit).unwrap().text, "-2147483648");
    assert_eq!(
        send(&mut cpu, &mut k, &mut d, 0x472, 0, 0x1100),
        i32::MIN as u32
    );
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 0);
    send(&mut cpu, &mut k, &mut d, 0x46d, 16, 0);
    assert_eq!(k.controls.get(edit).unwrap().text, "80000000");
    k.controls.get_mut(edit).unwrap().text = "not a number".into();
    send(&mut cpu, &mut k, &mut d, 0x472, 0, 0x1100);
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 1);
    words(&mut cpu, 0x1100, &[0, 5]);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x46b, 1, 0x1100), 1);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x46c, 1, 0x1200), 1);
    assert_eq!(cpu.read_u32_le(0x1204).unwrap(), 5);
    words(&mut cpu, 0x1100, &[1, 9]);
    assert_eq!(send(&mut cpu, &mut k, &mut d, 0x46b, 1, 0x1100), 0);
    assert_eq!(k.controls.get(h).unwrap().updown.increment, 5);
    assert!(k.controls.updown_frames.is_empty());
}
#[test]
fn numeric_veto_modified_delta_and_native_buddy_keep_packet_until_both_return() {
    let (mut cpu, mut k, mut d) = fixture();
    let edit = control(&mut k, ControlClass::Edit, 0);
    let h = control(&mut k, ControlClass::UpDown, 2);
    value(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[h, 0x469, edit, 0],
    );
    k.window_procs.insert(0x111, 0x2100);
    k.window_procs.insert(edit, 0x2300);
    cpu.write_reg(ArmReg::Lr, 0x8888).unwrap();
    let free = k.heap.free_bytes();
    assert_eq!(
        invoke(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[h, updown::CHANGE, 1, 0]
        ),
        DispatchOutcome::JumpTo(0x2100)
    );
    let p = cpu.read_reg(ArmReg::R3).unwrap();
    assert_eq!(cpu.read_u32_le(p + 8).unwrap(), (-722i32) as u32);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "LocalFree", &[p]), p);
    for name in ["free", "??3@YAXPAX@Z"] {
        assert_eq!(value(&mut cpu, &mut k, &mut d, name, &[p]), 0);
        assert!(k.heap.msize(p).is_some());
    }
    assert!(k.heap.msize(p).is_some());
    cpu.write_reg(ArmReg::R0, 1).unwrap();
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SendMessageW", &[]), 0);
    assert_eq!(k.controls.get(h).unwrap().updown.position, 0);
    assert_eq!(k.heap.free_bytes(), free);
    assert_eq!(
        invoke(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[h, updown::CHANGE, 1, 0]
        ),
        DispatchOutcome::JumpTo(0x2100)
    );
    let p = cpu.read_reg(ArmReg::R3).unwrap();
    words(&mut cpu, p + 16, &[7]);
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "SendMessageW", &[]),
        DispatchOutcome::JumpTo(0x2300)
    );
    assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 0xc);
    assert_eq!(cpu.read_reg(ArmReg::R3).unwrap(), p + 20);
    assert_eq!(k.controls.get(h).unwrap().updown.position, 7);
    assert!(k.heap.msize(p).is_some());
    cpu.write_reg(ArmReg::R0, 1).unwrap();
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SendMessageW", &[]), 0);
    assert_eq!(k.heap.free_bytes(), free);
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x8888);
    assert!(k
        .posted_messages
        .iter()
        .any(|m| *m == (0x111, 0x115, (7 << 16) | 4, h)));
}
#[test]
fn builtin_buddy_delivers_edit_notifications_in_order_and_releases_numeric_packet() {
    let (mut cpu, mut k, mut d) = fixture();
    let edit = control(&mut k, ControlClass::Edit, 0);
    let h = control(&mut k, ControlClass::UpDown, 2);
    value(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[h, 0x469, edit, 0],
    );
    k.window_procs.insert(0x111, 0x2100);
    let free = k.heap.free_bytes();
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "SendMessageW", &[h, 0x471, 0, 23]),
        DispatchOutcome::JumpTo(0x2100)
    );
    assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), WM_COMMAND);
    assert_eq!(cpu.read_reg(ArmReg::R2).unwrap() >> 16, 0x400);
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "SendMessageW", &[]),
        DispatchOutcome::JumpTo(0x2100)
    );
    assert_eq!(cpu.read_reg(ArmReg::R2).unwrap() >> 16, 0x300);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SendMessageW", &[]), 0);
    assert_eq!(k.controls.get(edit).unwrap().text, "23");
    assert_eq!(k.heap.free_bytes(), free);
    assert!(k.control_notify_frames.is_empty());
}
#[test]
fn tree_and_header_ansi_payloads_orders_and_failed_inputs_do_not_mutate_storage() {
    let (mut cpu, mut k, mut d) = fixture();
    let tree = control(&mut k, ControlClass::TreeView, 1);
    let header = control(&mut k, ControlClass::Header, 2);
    cpu.write_mem(0x1200, b"\x80lite\0").unwrap();
    words(
        &mut cpu,
        0x1100,
        &[TREE_ROOT, TREE_LAST, 5, 0, 0, 0, 0x1200, 0, 0, 0, 0, 99],
    );
    let h = value(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[tree, 0x1100, 0, 0x1100],
    );
    assert_ne!(h, 0);
    assert_eq!(k.controls.get(tree).unwrap().tree.items[&h].text, "€lite");
    words(&mut cpu, 0x1100, &[1, h, 0, 0, 0x1300, 16, 0, 0, 0, 0]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[tree, 0x110c, 0, 0x1100]
        ),
        1
    );
    assert_eq!(cpu.read_mem(0x1300, 6).unwrap(), b"\x80lite\0");
    words(
        &mut cpu,
        0x1100,
        &[TREE_ROOT, TREE_LAST, 1, 0, 0, 0, u32::MAX, 0, 0, 0, 0, 0],
    );
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[tree, 0x1100, 0, 0x1100]
        ),
        0
    );
    assert_eq!(k.controls.get(tree).unwrap().tree.items.len(), 1);
    words(
        &mut cpu,
        0x1100,
        &[TREE_ROOT, TREE_LAST, 0x40, 0, 0, 0, 0, 0, 0, 0, u32::MAX, 0],
    );
    let branch = value(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[tree, 0x1132, 0, 0x1100],
    );
    assert_ne!(branch, 0);
    let item = &k.controls.get(tree).unwrap().tree.items[&branch];
    assert!(item.may_have_children());
    assert_eq!(item.child_hint(), -1);
    for text in ["One", "Two"] {
        wide(&mut cpu, 0x1200, text);
        words(&mut cpu, 0x1100, &[3, 60, 0x1200, 0, 16, 0, 0]);
        assert_ne!(
            value(
                &mut cpu,
                &mut k,
                &mut d,
                "SendMessageW",
                &[header, 0x120a, 99, 0x1100]
            ),
            u32::MAX
        );
    }
    words(&mut cpu, 0x1100, &[1, 0]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[header, 0x1212, 2, 0x1100]
        ),
        1
    );
    words(&mut cpu, 0x1100, &[0, 0]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[header, 0x1212, 2, 0x1100]
        ),
        0
    );
    assert_eq!(k.controls.get(header).unwrap().header.order, vec![1, 0]);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[header, 0x1204, 0, u32::MAX - 8]
        ),
        0
    );
    assert_eq!(k.controls.get(header).unwrap().header.items[0].text, "One");
}
#[test]
fn tree_selection_veto_changed_and_delete_notifications_preserve_old_item_data() {
    let (mut cpu, mut k, mut d) = fixture();
    let tree = control(&mut k, ControlClass::TreeView, 1);
    let a = item(&mut k, tree, TREE_ROOT, "root", 11);
    let b = item(&mut k, tree, a, "child", 22);
    k.window_procs.insert(0x111, 0x2100);
    let free = k.heap.free_bytes();
    assert_eq!(
        invoke(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[tree, 0x110b, 9, b]
        ),
        DispatchOutcome::JumpTo(0x2100)
    );
    let p = cpu.read_reg(ArmReg::R3).unwrap();
    assert_eq!(cpu.read_u32_le(p + 8).unwrap(), (-450i32) as u32);
    assert_eq!(cpu.read_u32_le(p + 56).unwrap(), 0x1c); // itemNew has only HANDLE/STATE/PARAM.
    cpu.write_reg(ArmReg::R0, 1).unwrap();
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SendMessageW", &[]), 0);
    assert_eq!(k.controls.get(tree).unwrap().tree.selected, 0);
    invoke(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[tree, 0x110b, 9, b],
    );
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "SendMessageW", &[]),
        DispatchOutcome::JumpTo(0x2100)
    );
    assert_eq!(k.controls.get(tree).unwrap().tree.selected, b);
    let p = cpu.read_reg(ArmReg::R3).unwrap();
    assert_eq!(cpu.read_u32_le(p + 8).unwrap(), (-451i32) as u32);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SendMessageW", &[]), 1);
    invoke(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[tree, 0x1101, 0, a],
    );
    let p = cpu.read_reg(ArmReg::R3).unwrap();
    assert_eq!(cpu.read_u32_le(p + 8).unwrap(), (-458i32) as u32);
    assert_eq!(cpu.read_u32_le(p + 52).unwrap(), 22);
    assert!(k.controls.get(tree).unwrap().tree.items.is_empty());
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "SendMessageW", &[]),
        DispatchOutcome::JumpTo(0x2100)
    );
    assert_eq!(cpu.read_u32_le(p + 52).unwrap(), 11);
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SendMessageW", &[]), 1);
    assert_eq!(k.heap.free_bytes(), free);
}
#[test]
fn header_click_uses_nmheader_and_nonlocal_unwind_retires_only_its_scope() {
    let (mut cpu, mut k, mut d) = fixture();
    let h = control(&mut k, ControlClass::Header, 2);
    k.controls
        .get_mut(h)
        .unwrap()
        .header
        .items
        .push(Default::default());
    k.controls.get_mut(h).unwrap().header.order.push(0);
    k.window_procs.insert(0x111, 0x2100);
    let free = k.heap.free_bytes();
    invoke(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[h, common_controls::CHANGE, (-322i32) as u32, 0],
    );
    let p = cpu.read_reg(ArmReg::R3).unwrap();
    assert_eq!(cpu.read_u32_le(p + 8).unwrap(), (-322i32) as u32);
    assert_eq!(cpu.read_u32_le(p + 12).unwrap(), 0);
    assert!(k.owns_system_block(p));
    let t = tests::dummy_thunk();
    crate::callback_unwind::to_stack(
        &mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &t,
        },
        0x9000,
    )
    .unwrap();
    assert_eq!(k.heap.free_bytes(), free);
    assert!(k.controls.common_frames.is_empty());
}
#[cfg(feature = "unicorn-tests")]
#[test]
fn cold_arm_restore_resumes_numeric_and_tree_callbacks_without_duplicating_changes() {
    use pocket_cpu::unicorn::UnicornCpu;
    use pocket_snapshot::fields::{FieldSet, Plan};
    for numeric in [true, false] {
        let (_, mut k, mut d) = fixture();
        let mut cpu = UnicornCpu::new().unwrap();
        cpu.map_region(0x1000, 0x9000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
        let h = control(
            &mut k,
            if numeric {
                ControlClass::UpDown
            } else {
                ControlClass::TreeView
            },
            0,
        );
        let target = if numeric {
            0
        } else {
            item(&mut k, h, TREE_ROOT, "saved", 55)
        };
        k.window_procs.insert(0x111, 0x2100);
        let free = k.heap.free_bytes();
        invoke(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[
                h,
                if numeric { updown::CHANGE } else { 0x110b },
                if numeric { 1 } else { 9 },
                target,
            ],
        );
        let packet = cpu.read_reg(ArmReg::R3).unwrap();
        let saved = k.capture_snapshot().unwrap();
        let mut bytes = Vec::new();
        Plan::new(&saved).unwrap().write(&mut bytes).unwrap();
        let memory = serde_json::to_vec(&cpu.capture_arm_memory().unwrap()).unwrap();
        drop(saved);
        drop(k);
        drop(cpu);
        let mut k = tests::fresh_kernel();
        pocket_kernel::KernelSnapshot::read_archive(&mut bytes.as_slice())
            .unwrap()
            .restore(&mut k)
            .unwrap();
        let mut cpu = UnicornCpu::new().unwrap();
        cpu.restore_arm_memory(
            serde_json::from_slice(&memory).unwrap(),
            k.heap.image_page_budget(),
        )
        .unwrap();
        cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert!(k.owns_system_block(packet));
        let result = invoke(&mut cpu, &mut k, &mut d, "SendMessageW", &[]);
        if numeric {
            assert_eq!(result, DispatchOutcome::ReturnedR0(0));
            assert_eq!(k.controls.get(h).unwrap().updown.position, 1);
        } else {
            assert_eq!(result, DispatchOutcome::JumpTo(0x2100));
            assert_eq!(value(&mut cpu, &mut k, &mut d, "SendMessageW", &[]), 1);
            assert_eq!(k.controls.get(h).unwrap().tree.selected, target);
        }
        assert_eq!(k.heap.free_bytes(), free);
        assert!(!k.owns_system_block(packet));
    }
}

#[test]
fn destroying_tree_notifies_every_item_before_discarding_the_window() {
    let (mut cpu, mut k, mut d) = fixture();
    let h = control(&mut k, ControlClass::TreeView, 0);
    item(&mut k, h, TREE_ROOT, "one", 1);
    item(&mut k, h, TREE_ROOT, "two", 2);
    k.window_procs.insert(0x111, 0x2100);
    let free = k.heap.free_bytes();
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "DestroyWindow", &[h]),
        DispatchOutcome::JumpTo(0x2100)
    );
    let p = cpu.read_reg(ArmReg::R3).unwrap();
    assert_eq!(cpu.read_u32_le(p + 8).unwrap(), (-458i32) as u32);
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "DestroyWindow", &[]),
        DispatchOutcome::JumpTo(0x2100)
    );
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "DestroyWindow", &[]),
        DispatchOutcome::JumpTo(0x70002000)
    );
    assert_eq!(value(&mut cpu, &mut k, &mut d, "DestroyWindow", &[]), 1);
    assert!(k.controls.get(h).is_none());
    assert_eq!(k.heap.free_bytes(), free);
}
#[test]
fn a_parent_destroying_numeric_control_during_notify_leaves_no_dangling_buddy_write() {
    let (mut cpu, mut k, mut d) = fixture();
    let h = control(&mut k, ControlClass::UpDown, 0);
    k.window_procs.insert(0x111, 0x2100);
    let free = k.heap.free_bytes();
    invoke(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[h, updown::CHANGE, 1, 0],
    );
    let p = cpu.read_reg(ArmReg::R3).unwrap();
    k.controls.destroy(h);
    assert!(k.heap.msize(p).is_some());
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(value(&mut cpu, &mut k, &mut d, "SendMessageW", &[]), 0);
    assert_eq!(k.heap.free_bytes(), free);
}

#[test]
fn dialog_item_wrapper_resumes_before_reinterpreting_callback_return_registers() {
    let (mut cpu, mut k, mut d) = fixture();
    let h = control(&mut k, ControlClass::TreeView, 0);
    let node = item(&mut k, h, TREE_ROOT, "node", 42);
    k.window_procs.insert(0x111, 0x2100);
    assert_eq!(
        invoke(
            &mut cpu,
            &mut k,
            &mut d,
            "SendDlgItemMessageW",
            &[0x111, 77, 0x110b, 9, node]
        ),
        DispatchOutcome::JumpTo(0x2100)
    );
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "SendDlgItemMessageW", &[]),
        DispatchOutcome::JumpTo(0x2100)
    );
    assert_eq!(
        value(&mut cpu, &mut k, &mut d, "SendDlgItemMessageW", &[]),
        1
    );
    assert_eq!(k.controls.get(h).unwrap().tree.selected, node);
    assert!(k.controls.common_frames.is_empty());
}
#[test]
fn packet_allocation_failure_precedes_numeric_mutation_and_tree_deletion() {
    let (mut cpu, mut k, mut d) = fixture();
    let numeric = control(&mut k, ControlClass::UpDown, 0);
    let tree = control(&mut k, ControlClass::TreeView, 0);
    let node = item(&mut k, tree, TREE_ROOT, "retained", 42);
    k.heap = pocket_kernel::Heap::new(0x50000000, 16);
    k.window_procs.insert(0x111, 0x2100);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[numeric, 0x471, 0, 90]
        ),
        0
    );
    assert_eq!(k.controls.get(numeric).unwrap().updown.position, 0);
    assert_eq!(
        value(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[tree, 0x1101, 0, node]
        ),
        0
    );
    assert!(k.controls.get(tree).unwrap().tree.items.contains_key(&node));
    assert!(k.controls.common_frames.is_empty());
    assert!(k.controls.updown_frames.is_empty());
}
#[test]
fn snapshot_rejects_a_packet_claimed_by_two_control_families() {
    let (mut cpu, mut k, mut d) = fixture();
    let numeric = control(&mut k, ControlClass::UpDown, 0);
    let tree = control(&mut k, ControlClass::TreeView, 0);
    let node = item(&mut k, tree, TREE_ROOT, "retained", 42);
    k.window_procs.insert(0x111, 0x2100);
    invoke(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[numeric, updown::CHANGE, 1, 0],
    );
    cpu.write_reg(ArmReg::Sp, 0x8800).unwrap();
    invoke(
        &mut cpu,
        &mut k,
        &mut d,
        "SendMessageW",
        &[tree, 0x110b, 9, node],
    );
    let numeric_packet = k.controls.updown_frames[0].scratch;
    k.controls.common_frames[0].scratch = numeric_packet;
    assert!(k
        .capture_snapshot()
        .unwrap()
        .restore(&mut tests::fresh_kernel())
        .is_err());
}
