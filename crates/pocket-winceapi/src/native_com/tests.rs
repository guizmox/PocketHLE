use super::*;
use crate::{
    bluetooth::tests::call,
    mfc::tests::{drive_with, framework_setup},
};
use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
use pocket_kernel::{Dispatcher, KernelState, Thunk};
use pocket_pe::ImportBinding;
fn entry(name: &str) -> Thunk {
    Thunk {
        thunk_va: 0x70000000,
        iat_va: 0,
        dll: "ole32.dll".into(),
        binding: ImportBinding::Name(name.into()),
        friendly_name: None,
    }
}
fn args(cpu: &mut dyn Cpu, values: &[u32]) {
    let sp = cpu.read_reg(ArmReg::Sp).unwrap();
    for (i, &v) in values.iter().enumerate() {
        if i < 4 {
            cpu.write_arg(i as u8, v).unwrap();
        } else {
            cpu.write_mem(sp + (i as u32 - 4) * 4, &v.to_le_bytes())
                .unwrap();
        }
    }
}
fn fixture() -> (StubCpu, KernelState, WinCeDispatcher) {
    let (mut cpu, mut k, d) = framework_setup();
    cpu.map_region(0x6000, 0x1000, Prot::ALL).unwrap();
    k.heap = pocket_kernel::Heap::new(0x50000000, 0x10000);
    cpu.write_mem(0x1100, &0x1200u32.to_le_bytes()).unwrap();
    for (slot, target) in [
        (0, 0x6000u32),
        (1, 0x6010),
        (2, 0x6020),
        (3, 0x6030),
        (4, 0x6040),
    ] {
        cpu.write_mem(0x1200 + slot * 4, &target.to_le_bytes())
            .unwrap();
    }
    (cpu, k, d)
}
fn server(k: &mut KernelState) {
    let clsid = [0x11u8; 16];
    k.registry.set_value(
        &format!(
            r"HKCR\CLSID\{}\InprocServer32",
            crate::ole_guid::guid_string(&clsid)
        ),
        "",
        RegistryValue::Sz(r"\Windows\class.dll".into()),
    );
    k.com
        .native
        .servers
        .insert(r"\windows\class.dll".into(), 0x30000000);
    k.dynamic_exports
        .insert(0x30000000, [("DllGetClassObject".into(), 0x6000)].into());
    k.publish_module(pocket_kernel::LoadedModule {
        dependencies: vec![],
        attached: true,
        satellites: vec![],
        resident_regions: vec![],
        handle: 0x30000000,
        name: "class.dll".into(),
        base: 0x30000000,
        guest_path: r"\Windows\class.dll".into(),
        image_size: 4096,
        image_entry: 0,
        resources: vec![],
        refcount: 0,
    });
}
#[test]
fn free_unused_libraries_checks_the_server_and_balances_one_loader_reference() {
    let (mut cpu, mut k, mut d) = fixture();
    server(&mut k);
    k.retain_module(0x30000000);
    k.retain_module(0x30000000);
    let base = k.loaded_modules()[0].base;
    k.dynamic_exports
        .get_mut(&base)
        .unwrap()
        .insert("DllCanUnloadNow".into(), 0x6010);
    let before = k.heap.free_bytes();
    for (answer, remaining) in [(1, 2), (0, 1)] {
        let mut calls = 0;
        assert_eq!(
            drive_with(
                &mut cpu,
                &mut k,
                &mut d,
                entry("CoFreeUnusedLibraries"),
                12,
                |pc, _, _, _| {
                    assert_eq!(pc, 0x6010);
                    calls += 1;
                    answer
                }
            ),
            0
        );
        assert_eq!(calls, 1);
        assert_eq!(k.loaded_modules()[0].refcount, remaining);
        assert_eq!(k.heap.free_bytes(), before);
    }
    assert!(k.com.native.servers.is_empty());
}

#[test]
fn apartment_models_are_thread_local_nested_and_balanced() {
    let (mut cpu, mut k, mut d) = fixture();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "ole32.dll",
            "CoInitializeEx",
            &[0, 2]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        call(&mut cpu, &mut k, &mut d, "ole32.dll", "OleInitialize", &[0]),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "ole32.dll",
            "CoInitializeEx",
            &[0, 0]
        ),
        DispatchOutcome::ReturnedR0(0x80010106)
    );
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "ole32.dll",
        "OleUninitialize",
        &[],
    );
    assert_eq!(k.com.native.apartments[&0].count, 1);
    k.current_thread = 1;
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "ole32.dll",
            "CoInitializeEx",
            &[0, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    k.current_thread = 0;
    call(&mut cpu, &mut k, &mut d, "ole32.dll", "CoUninitialize", &[]);
    assert!(!k.com.native.apartments.contains_key(&0));
    assert!(k.com.native.apartments.contains_key(&1));
}
#[test]
fn native_factory_is_pinned_and_released_after_create_and_on_bad_publication() {
    for (context, aggregate, valid_output) in [1, 5, 7, 0x11, 0x17].into_iter().flat_map(|c| {
        [true, false]
            .into_iter()
            .flat_map(move |a| [true, false].map(|v| (c, a, v)))
    }) {
        let (mut cpu, mut k, mut d) = fixture();
        server(&mut k);
        cpu.write_mem(0x1300, &[0x11; 16]).unwrap();
        let outer = if aggregate { 0x1500 } else { 0 };
        let requested = if aggregate {
            [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]
        } else {
            FACTORY
        };
        cpu.write_mem(0x1400, &requested).unwrap();
        cpu.write_mem(0x1500, &0x1600u32.to_le_bytes()).unwrap();
        for (i, code) in [0x6100u32, 0x6110, 0x6120].into_iter().enumerate() {
            cpu.write_mem(0x1600 + i as u32 * 4, &code.to_le_bytes())
                .unwrap();
        }
        cpu.map_region(0x8000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        args(&mut cpu, &[0x1300, outer, context, 0x1400, 0x8000]);
        let initial = k.heap.free_bytes();
        let mut calls = Vec::new();
        let result = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("CoCreateInstance"),
            128,
            |pc, cpu, k, _| {
                calls.push(pc);
                match pc {
                    0x6000 => {
                        let out = cpu.read_reg(ArmReg::R2).unwrap();
                        cpu.write_mem(out, &0x1100u32.to_le_bytes()).unwrap();
                    }
                    0x6030 => {
                        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), outer);
                        let iid = cpu.read_reg(ArmReg::R2).unwrap();
                        assert_eq!(cpu.read_mem(iid, 16).unwrap(), requested);
                        let out = cpu.read_reg(ArmReg::R3).unwrap();
                        cpu.write_mem(out, &0x1100u32.to_le_bytes()).unwrap();
                        if !valid_output {
                            cpu.unmap_region(0x8000, 0x1000).unwrap();
                        }
                    }
                    0x6020 => assert!(k.unreachable_runtime_modules().is_empty()),
                    _ => panic!("unexpected native call {pc:x}"),
                }
                0
            },
        );
        assert_eq!(result, if valid_output { 0 } else { INVALID });
        assert_eq!(
            calls,
            if valid_output {
                vec![0x6000, 0x6030, 0x6020]
            } else {
                vec![0x6000, 0x6030, 0x6020, 0x6020]
            }
        );
        if valid_output {
            assert_eq!(cpu.read_u32_le(0x8000).unwrap(), 0x1100);
        }
        assert_eq!(k.heap.free_bytes(), initial);
        assert!(k.com.native.scopes.is_empty());
        assert!(k.dynamic_exports[&1]
            .keys()
            .all(|n| !n.starts_with(WINCE.root)));
    }
}
#[test]
fn native_class_lookup_accepts_location_alternatives_without_creating_a_server() {
    for context in [1, 0x11, 0x17] {
        let (mut cpu, mut k, mut d) = fixture();
        server(&mut k);
        cpu.write_mem(0x1300, &[0x11; 16]).unwrap();
        cpu.write_mem(0x1400, &FACTORY).unwrap();
        args(&mut cpu, &[0x1300, context, 0, 0x1400, 0x1500]);
        let initial = k.heap.free_bytes();
        let mut calls = Vec::new();
        let result = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("CoGetClassObject"),
            128,
            |pc, cpu, _, _| {
                calls.push(pc);
                assert_eq!(pc, 0x6000);
                let out = cpu.read_reg(ArmReg::R2).unwrap();
                cpu.write_mem(out, &0x1100u32.to_le_bytes()).unwrap();
                0
            },
        );
        assert_eq!(result, 0);
        assert_eq!(calls, [0x6000]);
        assert_eq!(cpu.read_u32_le(0x1500).unwrap(), 0x1100);
        assert_eq!(k.heap.free_bytes(), initial);
        assert!(k.com.native.scopes.is_empty());
    }
}
#[test]
fn native_activation_rejects_unavailable_locations_and_reserved_flags_without_allocating() {
    for name in ["CoCreateInstance", "CoGetClassObject"] {
        for context in [0, 2, 4, 0x10, 0x14, 9, 0x1f, u32::MAX] {
            let (mut cpu, mut k, mut d) = fixture();
            server(&mut k);
            cpu.write_mem(0x1300, &[0x11; 16]).unwrap();
            cpu.write_mem(0x1400, &FACTORY).unwrap();
            cpu.write_mem(0x1500, &u32::MAX.to_le_bytes()).unwrap();
            let parameters = if name == "CoCreateInstance" {
                [0x1300, 0, context, 0x1400, 0x1500]
            } else {
                [0x1300, context, 0, 0x1400, 0x1500]
            };
            let initial = k.heap.free_bytes();
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "ole32.dll", name, &parameters),
                DispatchOutcome::ReturnedR0(0x80004001)
            );
            assert_eq!(cpu.read_u32_le(0x1500).unwrap(), 0);
            assert_eq!(k.heap.free_bytes(), initial);
            assert!(k.com.native.scopes.is_empty());
        }
    }
}
#[test]
fn ole_run_releases_optional_interface_and_preserves_run_hresult() {
    for query in [0u32, 0x80004002] {
        let (mut cpu, mut k, mut d) = fixture();
        args(&mut cpu, &[0x1100]);
        let initial = k.heap.free_bytes();
        let mut calls = Vec::new();
        let result = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("OleRun"),
            128,
            |pc, cpu, _, _| {
                calls.push(pc);
                match pc {
                    0x6000 => {
                        let out = cpu.read_reg(ArmReg::R2).unwrap();
                        cpu.write_mem(out, &0x1100u32.to_le_bytes()).unwrap();
                        query
                    }
                    0x6040 => 0x80004005,
                    0x6020 => 42,
                    _ => panic!(),
                }
            },
        );
        assert_eq!(result, if query == 0 { 0x80004005 } else { 0 });
        assert_eq!(k.heap.free_bytes(), initial);
        assert_eq!(
            calls,
            if query == 0 {
                vec![0x6000, 0x6040, 0x6020]
            } else {
                vec![0x6000]
            }
        );
    }
}
#[test]
fn native_reference_unwind_uses_real_release_before_retiring_shared_frames() {
    let (mut cpu, mut k, mut d) = fixture();
    args(&mut cpu, &[0x1100]);
    let t = entry("OleRun");
    let initial = k.heap.free_bytes();
    assert_eq!(
        d.dispatch(&mut cpu, &t, &mut k).unwrap(),
        DispatchOutcome::JumpTo(0x6000)
    );
    let out = cpu.read_reg(ArmReg::R2).unwrap();
    cpu.write_mem(out, &0x1100u32.to_le_bytes()).unwrap();
    cpu.write_reg(ArmReg::R0, 0).unwrap();
    let continuation = guest_callbacks::service(
        &CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &t,
        },
        WINCE.continue_name,
    )
    .unwrap();
    let c = Thunk {
        thunk_va: continuation,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name(WINCE.continue_name.into()),
        friendly_name: None,
    };
    assert_eq!(
        d.dispatch(&mut cpu, &c, &mut k).unwrap(),
        DispatchOutcome::JumpTo(t.thunk_va)
    );
    assert_eq!(
        d.dispatch(&mut cpu, &t, &mut k).unwrap(),
        DispatchOutcome::JumpTo(0x6040)
    );
    cpu.write_reg(ArmReg::Sp, 0x3f00).unwrap();
    args(&mut cpu, &[0x4000]);
    let cleanup = k.dynamic_exports[&1][UNWIND];
    let mut cleanup_thunk = entry(UNWIND);
    cleanup_thunk.dll = "coredll.dll".into();
    cleanup_thunk.thunk_va = cleanup;
    let mut releases = 0;
    assert_eq!(
        drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            cleanup_thunk,
            64,
            |pc, _, _, _| {
                assert_eq!(pc, 0x6020);
                releases += 1;
                0
            }
        ),
        0
    );
    assert_eq!(releases, 1);
    crate::callback_unwind::to_stack(
        &mut CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &t,
        },
        0x4000,
    )
    .unwrap();
    assert!(k.com.native.scopes.is_empty());
    assert_eq!(k.heap.free_bytes(), initial);
}
#[test]
fn bind_context_publication_detects_reentrant_destruction_and_releases_new_reference() {
    let (mut cpu, mut k, mut d) = fixture();
    let exports = d
        .dynamic_names("ole32.dll")
        .into_iter()
        .enumerate()
        .map(|(i, n)| (n, 0x70100000 + i as u32 * 32))
        .collect();
    k.dynamic_exports
        .insert(pocket_kernel::OLE32_MODULE_HANDLE, exports);
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "ole32.dll",
        "CreateBindCtx",
        &[0, 0x1400],
    );
    let bind = cpu.read_u32_le(0x1400).unwrap();
    args(&mut cpu, &[bind, 0x1100]);
    let mut releases = 0;
    assert_eq!(
        drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("bind_register_bound"),
            128,
            |pc, cpu, k, d| {
                match pc {
                    0x6010 => {
                        let sp = cpu.read_reg(ArmReg::Sp).unwrap();
                        cpu.write_reg(ArmReg::Sp, sp - 32).unwrap();
                        let mut thunk = entry("bind_release");
                        thunk.thunk_va += 32;
                        args(cpu, &[bind]);
                        assert_eq!(
                            d.dispatch(cpu, &thunk, k).unwrap(),
                            DispatchOutcome::ReturnedR0(0)
                        );
                        cpu.write_reg(ArmReg::Sp, sp).unwrap();
                    }
                    0x6020 => releases += 1,
                    _ => panic!("unexpected {pc:x}"),
                };
                0
            }
        ),
        UNEXPECTED
    );
    assert_eq!(releases, 1);
    assert!(k.com.bindings.objects.is_empty());
    assert!(k.com.native.scopes.is_empty());
}

#[cfg(feature = "unicorn-tests")]
#[test]
fn a_native_ole_call_resumes_after_cold_archive_restore_and_releases_exactly_once() {
    use pocket_cpu::{unicorn::UnicornCpu, StopReason};
    use pocket_snapshot::fields::{FieldSet, Plan};
    let (_, mut k, mut d) = fixture();
    let mut cpu = UnicornCpu::new().unwrap();
    cpu.map_region(0x1000, 0x6000, Prot::ALL).unwrap();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x4000).unwrap();
    cpu.write_reg(ArmReg::Lr, 0x1234).unwrap();
    cpu.write_mem(0x1100, &0x1200u32.to_le_bytes()).unwrap();
    for (slot, target) in [(0, 0x6000u32), (2, 0x6020), (4, 0x6040)] {
        cpu.write_mem(0x1200 + slot * 4, &target.to_le_bytes())
            .unwrap();
    }
    for (address, code) in [
        (0x6000, vec![0xe5820000u32, 0xe3a00000, 0xe12fff1e]),
        (
            0x6020,
            vec![
                0xe59f100c, 0xe5912000, 0xe2822001, 0xe5812000, 0xe12fff1e, 0x1500,
            ],
        ),
        (0x6040, vec![0xe3a00007, 0xe12fff1e]),
    ] {
        cpu.write_mem(
            address,
            &code
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }
    k.dynamic_exports.insert(
        pocket_kernel::OLE32_MODULE_HANDLE,
        d.dynamic_names("ole32.dll")
            .into_iter()
            .enumerate()
            .map(|(i, n)| (n, 0x70100000 + i as u32 * 32))
            .collect(),
    );
    let before_objects = k.heap.free_bytes();
    args(&mut cpu, &[0, 0x1700]);
    assert_eq!(
        d.dispatch(&mut cpu, &entry("CreateBindCtx"), &mut k)
            .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    let binding = cpu.read_u32_le(0x1700).unwrap();
    args(&mut cpu, &[0, 1, 0x1704]);
    assert_eq!(
        d.dispatch(&mut cpu, &entry("CreateStreamOnHGlobal"), &mut k)
            .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    let stream = cpu.read_u32_le(0x1704).unwrap();
    cpu.write_mem(0x1600, b"cold").unwrap();
    args(&mut cpu, &[stream, 0x1600, 4, 0]);
    assert_eq!(
        d.dispatch(&mut cpu, &entry("stream_write"), &mut k)
            .unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    let continuation = k.dynamic_exports[&1][WINCE.continue_name];
    cpu.map_region(continuation & !0xfff, 0x1000, Prot::ALL)
        .unwrap();
    cpu.add_code_hook(continuation).unwrap();
    let t = entry("OleRun");
    let initial = k.heap.free_bytes();
    args(&mut cpu, &[0x1100]);
    assert_eq!(
        d.dispatch(&mut cpu, &t, &mut k).unwrap(),
        DispatchOutcome::JumpTo(0x6000)
    );
    assert_eq!(
        cpu.run_until_hook(0x6000, 64).unwrap(),
        StopReason::Hook(continuation)
    );
    let c = Thunk {
        thunk_va: continuation,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name(WINCE.continue_name.into()),
        friendly_name: None,
    };
    assert_eq!(
        d.dispatch(&mut cpu, &c, &mut k).unwrap(),
        DispatchOutcome::JumpTo(t.thunk_va)
    );
    assert_eq!(
        d.dispatch(&mut cpu, &t, &mut k).unwrap(),
        DispatchOutcome::JumpTo(0x6040)
    );
    let saved = k.capture_snapshot().unwrap();
    let mut records = Vec::new();
    Plan::new(&saved).unwrap().write(&mut records).unwrap();
    let memory = serde_json::to_vec(&cpu.capture_arm_memory().unwrap()).unwrap();
    let regs = (0..17)
        .map(|i| {
            cpu.read_reg(
                [
                    ArmReg::R0,
                    ArmReg::R1,
                    ArmReg::R2,
                    ArmReg::R3,
                    ArmReg::R4,
                    ArmReg::R5,
                    ArmReg::R6,
                    ArmReg::R7,
                    ArmReg::R8,
                    ArmReg::R9,
                    ArmReg::R10,
                    ArmReg::R11,
                    ArmReg::R12,
                    ArmReg::Sp,
                    ArmReg::Lr,
                    ArmReg::Pc,
                    ArmReg::Cpsr,
                ][i],
            )
            .unwrap()
        })
        .collect::<Vec<_>>();
    drop(saved);
    drop(k);
    drop(cpu);
    let (_, mut k, mut d) = fixture();
    pocket_kernel::KernelSnapshot::read_archive(&mut records.as_slice())
        .unwrap()
        .restore(&mut k)
        .unwrap();
    let mut cpu = UnicornCpu::new().unwrap();
    cpu.restore_arm_memory(
        serde_json::from_slice(&memory).unwrap(),
        k.heap.image_page_budget(),
    )
    .unwrap();
    for (r, v) in [
        ArmReg::R0,
        ArmReg::R1,
        ArmReg::R2,
        ArmReg::R3,
        ArmReg::R4,
        ArmReg::R5,
        ArmReg::R6,
        ArmReg::R7,
        ArmReg::R8,
        ArmReg::R9,
        ArmReg::R10,
        ArmReg::R11,
        ArmReg::R12,
        ArmReg::Sp,
        ArmReg::Lr,
        ArmReg::Pc,
        ArmReg::Cpsr,
    ]
    .into_iter()
    .zip(regs)
    {
        cpu.write_reg(r, v).unwrap();
    }
    cpu.add_code_hook(continuation).unwrap();
    for (address, next) in [
        (0x6040, DispatchOutcome::JumpTo(0x6020)),
        (0x6020, DispatchOutcome::ReturnedR0(7)),
    ] {
        assert_eq!(
            cpu.run_until_hook(address, 64).unwrap(),
            StopReason::Hook(continuation)
        );
        assert_eq!(
            d.dispatch(&mut cpu, &c, &mut k).unwrap(),
            DispatchOutcome::JumpTo(t.thunk_va)
        );
        assert_eq!(d.dispatch(&mut cpu, &t, &mut k).unwrap(), next);
    }
    assert_eq!(cpu.read_u32_le(0x1500).unwrap(), 1);
    assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), 0x4000);
    assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x1234);
    assert!(k.com.native.scopes.is_empty());
    assert_eq!(k.heap.free_bytes(), initial);
    assert!(k.com.bindings.objects.contains_key(&binding));
    let backing = k.com.streams.objects[&stream].backing;
    assert_eq!(
        cpu.read_mem(k.com.streams.backings[&backing].handle, 4)
            .unwrap(),
        b"cold"
    );
    for (name, object) in [("stream_release", stream), ("bind_release", binding)] {
        args(&mut cpu, &[object]);
        assert_eq!(
            d.dispatch(&mut cpu, &entry(name), &mut k).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
    }
    assert_eq!(k.heap.free_bytes(), before_objects);
}

#[test]
fn window_and_application_memory_dcs_keep_distinct_public_types() {
    let (mut cpu, mut k, mut d) = fixture();
    let hwnd = 0x111;
    k.window_rects.insert(hwnd, (0, 0, 32, 32));
    k.window_classes.insert(hwnd, "Frame".into());
    k.window_threads.insert(hwnd, 0);
    k.window_styles.insert(hwnd, (0x10000000, 0));
    k.window_visibility.insert(hwnd, true);
    let DispatchOutcome::ReturnedR0(window) =
        call(&mut cpu, &mut k, &mut d, "coredll.dll", "GetDC", &[hwnd])
    else {
        panic!("GetDC")
    };
    let DispatchOutcome::ReturnedR0(memory) = call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "CreateCompatibleDC",
        &[window],
    ) else {
        panic!("CreateCompatibleDC")
    };
    assert_ne!(window, 0);
    assert_ne!(memory, 0);
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetObjectType",
            &[window]
        ),
        DispatchOutcome::ReturnedR0(3)
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetObjectType",
            &[memory]
        ),
        DispatchOutcome::ReturnedR0(10)
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "DeleteDC",
            &[memory]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
}

#[test]
fn explicit_input_contexts_require_detachment_and_their_owning_thread() {
    let (mut cpu, mut k, mut d) = fixture();
    k.window_classes.insert(0x111, "Frame".into());
    k.window_threads.insert(0x111, 0);
    let DispatchOutcome::ReturnedR0(context) = call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "ImmCreateContext",
        &[],
    ) else {
        panic!("ImmCreateContext")
    };
    assert_ne!(context, 0);
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "ImmAssociateContext",
        &[0x111, context],
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "ImmDestroyContext",
            &[context]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "ImmAssociateContext",
        &[0x111, 0],
    );
    k.current_thread = 1;
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "ImmDestroyContext",
            &[context]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    k.current_thread = 0;
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "ImmDestroyContext",
            &[context]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(k.input_contexts.is_empty());
}

#[test]
fn storage_medium_frees_owned_memory_once_and_clears_the_public_medium() {
    let (mut cpu, mut k, mut d) = fixture();
    let DispatchOutcome::ReturnedR0(allocation) = call(
        &mut cpu,
        &mut k,
        &mut d,
        "ole32.dll",
        "CoTaskMemAlloc",
        &[64],
    ) else {
        panic!("allocation")
    };
    assert_ne!(allocation, 0);
    for (i, v) in [1u32, allocation, 0].into_iter().enumerate() {
        cpu.write_mem(0x2000 + i as u32 * 4, &v.to_le_bytes())
            .unwrap();
    }
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "ole32.dll",
        "ReleaseStgMedium",
        &[0x2000],
    );
    assert_eq!(cpu.read_mem(0x2000, 12).unwrap(), [0; 12]);
    assert_eq!(k.heap.msize(allocation), None);
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "ole32.dll",
        "ReleaseStgMedium",
        &[0x2000],
    );
}

#[test]
fn zero_region_payload_size_is_valid_and_short_output_does_not_publish() {
    let (mut cpu, mut k, mut d) = fixture();
    for (i, v) in [32u32, 1, 1, 0, 0, 0, 8, 9, 0, 0, 8, 9]
        .into_iter()
        .enumerate()
    {
        cpu.write_mem(0x2000 + i as u32 * 4, &v.to_le_bytes())
            .unwrap();
    }
    let DispatchOutcome::ReturnedR0(region) = call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "ExtCreateRegion",
        &[0, 48, 0x2000],
    ) else {
        panic!("region")
    };
    assert_ne!(region, 0);
    cpu.write_mem(0x2100, &[0xab; 48]).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetRegionData",
            &[region, 47, 0x2100]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x2100, 48).unwrap(), [0xab; 48]);
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetRegionData",
            &[region, 48, 0x2100]
        ),
        DispatchOutcome::ReturnedR0(48)
    );
}
