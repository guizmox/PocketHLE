//! Exercise delivery of a real ARM access violation through a guest filter.
#![cfg(feature = "unicorn")]

use pocket_core::{
    cpu::unicorn::UnicornCpu,
    kernel::{run_main_loop, Process},
    pe::{self, ImportBinding, ImportSymbol, LoadedImage, LoadedSection},
    winceapi::{resolve_ordinal, WinCeDispatcher},
};

#[test]
fn arm_exception_filter_reads_the_fault_address_and_resumes_at_the_edited_pc() {
    let filter = [
        0xe5902000, // ldr r2, [r0]      (EXCEPTION_RECORD)
        0xe5923018, // ldr r3, [r2, #24] (fault address)
        0xe3530004, // cmp r3, #4
        0x13a00000, // movne r0, #0
        0x112fff1e, // bxne lr            (continue search)
        0xe5900004, // ldr r0, [r0, #4]  (CONTEXT)
        0xe5901040, // ldr r1, [r0, #64] (faulting PC)
        0xe2811004, // add r1, r1, #4
        0xe5801040, // str r1, [r0, #64]
        0xe3e00000, // mvn r0, #0         (continue execution)
        0xe12fff1e, // bx lr
    ];
    run_guest_fault(
        ImportBinding::Name("SetUnhandledExceptionFilter".into()),
        &filter,
    );
}

#[test]
fn arm_ce_handler_can_edit_context_and_continue_after_a_real_fault() {
    let routine = [
        0xe590c018, // ldr ip, [r0, #24] (fault address)
        0xe35c0004, // cmp ip, #4
        0x0592c038, // ldreq ip, [r2, #56] (original SP)
        0x015c0001, // cmpeq ip, r1
        0x0593c00c, // ldreq ip, [r3, #12] (dispatcher context)
        0x015c0002, // cmpeq ip, r2
        0x13a00001, // movne r0, #1 (continue search)
        0x112fff1e, // bxne lr
        0xe5921040, // ldr r1, [r2, #64]
        0xe2811004, // add r1, r1, #4
        0xe5821040, // str r1, [r2, #64] (skip faulting load)
        0xe3a00000, // mov r0, #0 (ExceptionContinueExecution)
        0xe12fff1e, // bx lr
    ];
    run_guest_fault(ImportBinding::Name("SetExceptionHandler".into()), &routine);
    run_guest_fault(ImportBinding::Ordinal(583), &routine);
}

#[test]
fn arm_nested_fault_uses_a_distinct_filter_and_restores_both_contexts() {
    let code = [
        0xe3a01008, // mov r1, #8
        0xe5910000, // ldr r0, [r1] (nested fault)
        0xe5921040, // ldr r1, [r2, #64] (outer PC)
        0xe2811004, // add r1, r1, #4
        0xe5821040, // str r1, [r2, #64]
        0xe3a00000, // mov r0, #0 (continue outer execution)
        0xe12fff1e, // bx lr
        // Process filter at 0x1111c accepts only the nested fault.
        0xe5902000, // ldr r2, [r0]
        0xe5923018, // ldr r3, [r2, #24]
        0xe3530008, // cmp r3, #8
        0x13a00000, // movne r0, #0
        0x112fff1e, // bxne lr
        0xe5900004, // ldr r0, [r0, #4]
        0xe5901040, // ldr r1, [r0, #64]
        0xe2811004, // add r1, r1, #4
        0xe5801040, // str r1, [r0, #64]
        0xe3e00000, // mvn r0, #0 (continue nested execution)
        0xe12fff1e, // bx lr
    ];
    run_guest_fault_with_filter(ImportBinding::Ordinal(583), &code, 0x1111c);
}

fn run_guest_fault(binding: ImportBinding, filter: &[u32]) {
    run_guest_fault_with_filter(binding, filter, 0);
}

fn run_guest_fault_with_filter(binding: ImportBinding, filter: &[u32], process_filter: u32) {
    let entry = [
        0xe1a0400e, // mov r4, lr
        0xe59f0018, // ldr r0, =filter
        0xe59fc018, // ldr r12, =IAT slot
        0xe59cc000, // ldr r12, [r12]
        0xe12fff3c, // blx r12 (register callback)
        0xe3a01004, // mov r1, #4
        0xe5910000, // ldr r0, [r1] (access violation)
        0xe3a0002a, // mov r0, #42
        0xe12fff14, // bx r4
        0x00011100, // filter
        0x00011800, // IAT slot
    ];
    let mut code = vec![0; 0x1000];
    for (offset, words) in [(0, entry.as_slice()), (0x100, filter)] {
        for (index, &word) in words.iter().enumerate() {
            let at = offset + 4 * index;
            code[at..at + 4].copy_from_slice(&u32::to_le_bytes(word));
        }
    }
    let image = LoadedImage {
        source_path: "arm_exception_filter".into(),
        machine: pe::machine::ARM,
        subsystem: pe::subsystem::WINDOWS_CE_GUI,
        subsystem_version: (4, 0),
        ce_entry_thumb: None,
        image_base: 0x10000,
        size_of_image: 0x2000,
        stack_reserve: 0x10000,
        entry_point: 0x1000,
        sections: vec![LoadedSection {
            name: ".text".into(),
            virtual_address: 0x1000,
            virtual_size: 0x1000,
            characteristics: 0xe0000020,
            data: code,
        }],
        imports: vec![ImportSymbol {
            dll: "COREDLL.dll".into(),
            binding,
            iat_va: 0x11800,
        }],
        exports: Default::default(),
        resources: vec![],
        managed_runtime: None,
    };
    let mut cpu = UnicornCpu::new().unwrap();
    let mut dispatcher = WinCeDispatcher::new();
    let mut process = Process::map_into(image, &mut cpu, &resolve_ordinal, &dispatcher).unwrap();
    process.state.ce_runtime.exception_filter = process_filter;
    run_main_loop(&mut cpu, &mut process, &mut dispatcher, 1000, 32).unwrap();
    assert_eq!(process.state.process_exit_code, Some(42));
    assert!(process.state.dynamic_exports.values().all(|exports| exports
        .keys()
        .all(|name| { !name.starts_with(pocket_core::kernel::callback_frame::WINCE_ROOT) })));
}

mod legacy {
    use super::*;
    use pocket_core::cpu::Cpu;

    const TEXT: u32 = 0x11000;
    const OUTER: u32 = TEXT + 8;
    const INNER: u32 = TEXT + 0x108;
    const HANDLER: u32 = TEXT + 0x200;
    const FILTER: u32 = TEXT + 0x230;
    const CATCH: u32 = TEXT + 0x260;
    const CLEANUP: u32 = TEXT + 0x2a0;
    const DESTROY: u32 = TEXT + 0x2c0;
    const MARKER: u32 = TEXT + 0x3f0;
    const IAT: u32 = TEXT + 0x3e0;
    const SCOPE_OUTER: u32 = TEXT + 0x400;
    const SCOPE_INNER: u32 = TEXT + 0x480;
    const THROW_INFO: u32 = TEXT + 0x500;
    const OBJECT: u32 = TEXT + 0x570;

    struct Code(Vec<u8>);

    impl Code {
        fn word(&mut self, address: u32, values: &[u32]) {
            for (index, word) in values.iter().enumerate() {
                let at = (address - TEXT) as usize + index * 4;
                self.0[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
        }

        fn halfwords(&mut self, address: u32, values: &[u16]) {
            for (index, word) in values.iter().enumerate() {
                let at = (address - TEXT) as usize + index * 2;
                self.0[at..at + 2].copy_from_slice(&word.to_le_bytes());
            }
        }

        // Record in decimal the order in which the guest executes funclets.
        fn marker(&mut self, at: u32, digit: u32) {
            self.word(
                at,
                &[
                    0xe59f1014, // ldr r1, =marker
                    0xe5910000, // ldr r0, [r1]
                    0xe0800100, // add r0, r0, r0, lsl #2
                    0xe0800000, // add r0, r0, r0
                    0xe2800000 | digit,
                    0xe5810000, // str r0, [r1]
                    0xe12fff1e,
                    MARKER,
                ],
            );
        }
    }

    fn image(cpp: bool, thumb: bool, hardware: bool, version: u16) -> LoadedImage {
        let mut code = Code(vec![0; 0x1000]);
        code.word(OUTER - 8, &[HANDLER, SCOPE_OUTER]);
        code.word(
            OUTER,
            &[
                0xe92d4010, // push {r4,lr}
                0xe24dd008, // sub sp, sp, #8 (typed catch slot is [sp,#4])
                0xe59f4024, // ldr r4, =marker
                0xe59fc024, // ldr ip, =inner
                0xe12fff3c, // blx ip
                0xe3a00063, // normal return would be 99
                0xe28dd008,
                0xe8bd4010,
                0xe12fff1e,
                0xe5940000, // SEH landing, or continuation returned by the catch
                0xe28dd008,
                0xe8bd4010,
                0xe12fff1e,
                MARKER,
                INNER | u32::from(thumb),
            ],
        );
        code.word(INNER - 8, &[HANDLER, SCOPE_INNER]);
        if thumb {
            assert!(!cpp);
            code.halfwords(
                INNER,
                &[
                    0xb510, // push {r4,lr}
                    0x4c05, // ldr r4, =IAT
                    0x6824, // ldr r4, [r4]
                    0x2042,
                    0x2100,
                    0x2200,
                    0x2300,
                    if hardware { 0x6808 } else { 0x47a0 }, // ldr r0, [r1], or blx r4
                    0xbd10,                                 // pop {r4,pc}
                ],
            );
            code.word(INNER + 24, &[IAT]);
        } else {
            code.word(
                INNER,
                &[
                    0xe92d4010, // push {r4,lr}
                    0xe59fc01c, // ldr ip, =IAT
                    0xe59cc000,
                    if cpp { 0xe59f0018 } else { 0xe3a00042 },
                    if cpp { 0xe59f1018 } else { 0xe3a01000 },
                    0xe3a02000,
                    0xe3a03000,
                    0xe12fff3c, // blx ip
                    0xe8bd4010,
                    0xe12fff1e,
                    IAT,
                    OBJECT,
                    THROW_INFO,
                ],
            );
        }
        code.word(HANDLER, &[0xe59fc000, 0xe59cf000, IAT + 4]);
        code.marker(CLEANUP, 1);
        code.marker(DESTROY, 3);

        if cpp {
            let outer_unwind = SCOPE_OUTER + 0x1c;
            let outer_try = SCOPE_OUTER + 0x28;
            let outer_ips = SCOPE_OUTER + 0x40;
            let outer_catch = SCOPE_OUTER + 0x50;
            let inner_unwind = SCOPE_INNER + 0x1c;
            let inner_ips = SCOPE_INNER + 0x28;
            let typed = THROW_INFO + 0x24;
            let catchable = THROW_INFO + 0x34;
            let descriptor = THROW_INFO + 0x60;
            code.word(
                SCOPE_OUTER,
                &[
                    if version == 6 { 0x19930522 } else { 0x19930520 },
                    1,
                    outer_unwind,
                    1,
                    outer_try,
                    1,
                    outer_ips,
                ],
            );
            code.word(outer_unwind, &[u32::MAX, 0]);
            code.word(outer_try, &[0, 0, 1, 1, outer_catch]);
            code.word(outer_ips, &[OUTER + 8, 0]);
            code.word(outer_catch, &[0, descriptor, (-12_i32) as u32, 0, CATCH]);
            code.word(
                SCOPE_INNER,
                &[0x19930520, 1, inner_unwind, 0, 0, 1, inner_ips],
            );
            code.word(inner_unwind, &[u32::MAX, CLEANUP]);
            code.word(inner_ips, &[INNER + 4, 0]);
            code.word(THROW_INFO, &[0, DESTROY, 0, typed]);
            code.word(typed, &[1, catchable]);
            code.word(catchable, &[1, descriptor, 0, u32::MAX, 0, 4, 0]);
            code.word(descriptor, &[0, 0, u32::from_le_bytes(*b".H\0\0")]);
            code.word(OBJECT, &[42]);
            code.word(
                CATCH,
                &[
                    0xe51b000c, // ldr r0, [r11,#-12] (the typed catch object)
                    0xe350002a, // cmp r0, #42
                    0x13a00000, // movne r0, #0 (signals broken catch initialization)
                    0x112fff1e, // bxne lr
                    0xe59f101c, // ldr r1, =marker
                    0xe5910000,
                    0xe0800100,
                    0xe0800000,
                    0xe2800002,
                    0xe5810000,
                    0xe59f0008, // ldr r0, =continuation
                    0xe12fff1e,
                    0,
                    MARKER,
                    OUTER + 36,
                ],
            );
        } else {
            let expected = if hardware { 0xc0000005 } else { 0x42 };
            code.word(
                FILTER,
                &[
                    0xe5900000, // ldr r0, [r0] (EXCEPTION_POINTERS)
                    0xe5900000, // ldr r0, [r0] (EXCEPTION_RECORD.ExceptionCode)
                    0xe59f100c, // ldr r1, =expected
                    0xe1500001, // cmp r0, r1
                    0x03a00001, // moveq r0, #1
                    0x13a00000, // movne r0, #0
                    0xe12fff1e, expected,
                ],
            );
            code.word(SCOPE_OUTER, &[1, OUTER + 8, OUTER + 20, FILTER, OUTER + 36]);
            code.word(SCOPE_INNER, &[1, INNER + 2, INNER + 36, CLEANUP, 0]);
        }

        let table = [
            OUTER,
            0xc0000000 | (15 << 8) | 2,
            INNER,
            if thumb {
                0x80000000 | (9 << 8) | 1
            } else {
                0xc0000000 | (13 << 8) | 1
            },
        ];
        let pdata: Vec<_> = table.into_iter().flat_map(u32::to_le_bytes).collect();
        LoadedImage {
            source_path: "legacy_ce_exception".into(),
            machine: pe::machine::ARM,
            subsystem: pe::subsystem::WINDOWS_CE_GUI,
            subsystem_version: (version, 0),
            ce_entry_thumb: None,
            image_base: 0x10000,
            size_of_image: 0x4000,
            stack_reserve: 0x10000,
            entry_point: OUTER - 0x10000,
            sections: vec![
                LoadedSection {
                    name: ".text".into(),
                    virtual_address: 0x1000,
                    virtual_size: 0x1000,
                    characteristics: 0xe0000020,
                    data: code.0,
                },
                LoadedSection {
                    name: ".pdata".into(),
                    virtual_address: 0x2000,
                    virtual_size: pdata.len() as u32,
                    characteristics: 0x40000040,
                    data: pdata,
                },
            ],
            imports: [
                if cpp {
                    "__CxxThrowException"
                } else {
                    "RaiseException"
                },
                if cpp && version == 6 {
                    "__CxxFrameHandler3"
                } else if cpp {
                    "__CxxFrameHandler"
                } else {
                    "__C_specific_handler"
                },
            ]
            .into_iter()
            .enumerate()
            .map(|(index, name)| ImportSymbol {
                dll: "COREDLL.dll".into(),
                binding: ImportBinding::Name(name.into()),
                iat_va: IAT + index as u32 * 4,
            })
            .collect(),
            exports: Default::default(),
            resources: vec![],
            managed_runtime: None,
        }
    }

    fn run(cpp: bool, thumb: bool, hardware: bool, version: u16, expected: u32) {
        let mut cpu = UnicornCpu::new().unwrap();
        let mut dispatcher = WinCeDispatcher::new();
        let mut process = Process::map_into(
            image(cpp, thumb, hardware, version),
            &mut cpu,
            &resolve_ordinal,
            &dispatcher,
        )
        .unwrap();
        run_main_loop(&mut cpu, &mut process, &mut dispatcher, 1000, 128).unwrap();
        assert_eq!(process.state.process_exit_code, Some(expected));
        assert_eq!(cpu.read_u32_le(MARKER).unwrap(), expected);
        assert!(process.state.dynamic_exports.values().all(|exports| exports
            .keys()
            .all(|name| { !name.starts_with(pocket_core::kernel::callback_frame::WINCE_ROOT) })));
    }

    #[test]
    fn guest_null_callback_still_faults_after_sdl_activation() {
        let mut guest = image(false, false, false, 4);
        // Outside the protected functions, first call the empty SDL callback,
        // then make a real null call. Only the latter should reach the filter.
        let entry = TEXT + 0x800;
        guest.entry_point = entry - guest.image_base;
        let mut code = Code(std::mem::take(&mut guest.sections[0].data));
        code.word(
            entry,
            &[
                0xe59fc00c, // ldr ip, =GAPI_Activate
                0xe12fff3c, // blx ip
                0xe3a0c000, // mov ip, #0
                0xe12fff3c, // blx ip
                0xeafffffe, // no return
                pocket_core::kernel::SDL_GAPI_ACTIVATE_VA,
            ],
        );
        code.word(
            FILTER,
            &[
                0xe5901000, // ldr r1, [r0] (EXCEPTION_RECORD)
                0xe5912014, // ldr r2, [r1, #20] (operation)
                0xe5913018, // ldr r3, [r1, #24] (fault address)
                0xe59f0008, // ldr r0, =marker
                0xe880000c, // stmia r0, {r2,r3}
                0xe3a00000, // continue search
                0xe12fff1e, MARKER,
            ],
        );
        code.word(MARKER, &[0, u32::MAX]);
        guest.sections[0].data = code.0;
        let mut cpu = UnicornCpu::new().unwrap();
        let mut dispatcher = WinCeDispatcher::new();
        let mut process =
            Process::map_into(guest, &mut cpu, &resolve_ordinal, &dispatcher).unwrap();
        process.state.ce_runtime.exception_filter = FILTER;
        run_main_loop(&mut cpu, &mut process, &mut dispatcher, 1000, 128).unwrap();
        assert_eq!(cpu.read_u32_le(MARKER).unwrap(), 8);
        assert_eq!(cpu.read_u32_le(MARKER + 4).unwrap(), 0);
        assert_eq!(process.state.process_exit_code, Some(0xc0000005));
    }

    #[test]
    fn crt_filter_forwards_exception_pointers_by_ordinal_and_preserves_unwind() {
        let mut guest = image(false, true, true, 4);
        guest.imports.push(ImportSymbol {
            dll: "COREDLL.dll".into(),
            binding: ImportBinding::Ordinal(1645),
            iat_va: IAT + 8,
        });
        let mut code = Code(std::mem::take(&mut guest.sections[0].data));
        // Wrap the existing filter in a CRT call. The process callback
        // checks the actual access violation record before accepting it.
        code.word(SCOPE_OUTER + 12, &[CATCH]);
        code.word(
            CATCH,
            &[
                0xe1a01000, // mov r1, r0 (EXCEPTION_POINTERS)
                0xe5910000, // ldr r0, [r1]
                0xe5900000, // ldr r0, [r0] (ExceptionCode)
                0xe59fc000, // ldr ip, =IAT slot
                0xe59cf000, // ldr pc, [ip]
                IAT + 8,
            ],
        );
        guest.sections[0].data = code.0;
        let mut cpu = UnicornCpu::new().unwrap();
        let mut dispatcher = WinCeDispatcher::new();
        let mut process =
            Process::map_into(guest, &mut cpu, &resolve_ordinal, &dispatcher).unwrap();
        process.state.ce_runtime.exception_filter = FILTER;
        run_main_loop(&mut cpu, &mut process, &mut dispatcher, 1000, 128).unwrap();
        assert_eq!(process.state.process_exit_code, Some(1));
        assert_eq!(cpu.read_u32_le(MARKER).unwrap(), 1);
    }

    #[test]
    fn seh_runs_finally_when_unwinding_a_thumb_frame_to_an_arm_except() {
        for hardware in [false, true] {
            run(false, true, hardware, 4, 1);
        }
    }

    #[test]
    fn msvc_catch_receives_object_and_runs_both_destructors_in_order() {
        for version in [4, 6] {
            run(true, false, false, version, 123);
        }
    }

    #[test]
    fn pending_exception_survives_a_kernel_and_cpu_checkpoint() {
        use pocket_core::kernel::{
            resume_main_loop, run_main_loop_with_hook, FrameAction, FrameHook, KernelSnapshot,
            KernelState, ResumePoint,
        };
        use pocket_snapshot::fields::{FieldSet, Plan};

        #[derive(Default)]
        struct Capture {
            ready: bool,
            snapshot: Option<(Vec<u8>, Vec<u8>, ResumePoint)>,
        }

        impl FrameHook for Capture {
            fn on_frame(&mut self, state: &mut KernelState) -> FrameAction {
                self.ready = state.dynamic_exports.values().any(|exports| {
                    exports.keys().any(|name| {
                        name.starts_with(pocket_core::kernel::callback_frame::WINCE_ROOT)
                    })
                });
                if self.ready {
                    FrameAction::Stop
                } else {
                    FrameAction::Continue
                }
            }

            fn checkpoint_requested(&mut self) -> bool {
                self.ready
            }

            fn on_checkpoint(
                &mut self,
                cpu: &mut dyn Cpu,
                process: &mut Process,
                point: ResumePoint,
            ) {
                let cpu = (cpu as &mut dyn std::any::Any)
                    .downcast_mut::<UnicornCpu>()
                    .unwrap();
                let arm = cpu.capture_arm_execution(point.pc).unwrap();
                let state = process
                    .state
                    .capture_checkpoint_at(std::time::Instant::now())
                    .unwrap();
                let mut kernel_bytes = Vec::new();
                Plan::new(&state).unwrap().write(&mut kernel_bytes).unwrap();
                let mut arm_bytes = Vec::new();
                pocket_snapshot::write_value(&mut arm_bytes, &arm).unwrap();
                self.snapshot = Some((kernel_bytes, arm_bytes, point));
            }
        }

        let mut dispatcher = WinCeDispatcher::new();
        let mut cpu = UnicornCpu::new().unwrap();
        let mut process = Process::map_into(
            image(true, false, false, 6),
            &mut cpu,
            &resolve_ordinal,
            &dispatcher,
        )
        .unwrap();
        let mut hook = Capture::default();
        run_main_loop_with_hook(
            &mut cpu,
            &mut process,
            &mut dispatcher,
            1000,
            128,
            Some(&mut hook),
        )
        .unwrap();
        let (kernel_bytes, arm_bytes, point) = hook.snapshot.expect("guest exception checkpoint");
        drop(cpu);
        drop(process);

        let mut bootstrap = UnicornCpu::new().unwrap();
        let mut process = Process::map_into(
            image(true, false, false, 6),
            &mut bootstrap,
            &resolve_ordinal,
            &dispatcher,
        )
        .unwrap();
        drop(bootstrap);
        let kernel = KernelSnapshot::read_archive(&mut kernel_bytes.as_slice()).unwrap();
        assert!(kernel.restore(&mut process.state).unwrap().is_none());
        let arm: pocket_core::cpu::unicorn::ArmExecutionSnapshot =
            pocket_snapshot::read_value(arm_bytes.as_slice(), arm_bytes.len() as u64).unwrap();
        let (mut cpu, pc) = arm.restore(process.state.heap.image_page_budget()).unwrap();
        assert_eq!(pc, point.pc);
        assert!(process
            .state
            .image_metadata
            .ce_function_tables
            .contains_key(&0x10000));
        resume_main_loop(
            &mut cpu,
            &mut process,
            &mut dispatcher,
            1000,
            128,
            None,
            point,
        )
        .unwrap();
        assert_eq!(process.state.process_exit_code, Some(123));
    }
}
