//! Clipboard ownership is exercised through the exported ABI with separate CPUs.
use super::super::tests::{dummy_thunk, fresh_kernel, scanf_cpu};
use super::*;
use pocket_cpu::{stub::StubCpu, Cpu};
use pocket_kernel::Dispatcher;
use pocket_pe::ImportBinding;

fn fixture() -> (StubCpu, KernelState, WinCeDispatcher) {
    let mut cpu = scanf_cpu();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    (cpu, fresh_kernel(), WinCeDispatcher::new())
}
fn call(
    cpu: &mut dyn Cpu,
    state: &mut KernelState,
    dispatcher: &mut WinCeDispatcher,
    name: &str,
    args: &[u32],
) -> u32 {
    for (index, &value) in args.iter().enumerate() {
        cpu.write_arg(index as u8, value).unwrap();
    }
    let mut thunk = dummy_thunk();
    thunk.dll = "coredll.dll".into();
    thunk.binding = ImportBinding::Name(name.into());
    thunk.friendly_name = Some(name.into());
    let DispatchOutcome::ReturnedR0(value) = dispatcher.dispatch(cpu, &thunk, state).unwrap()
    else {
        panic!("clipboard API did not return");
    };
    value
}
fn block(
    cpu: &mut dyn Cpu,
    state: &mut KernelState,
    dispatcher: &mut WinCeDispatcher,
    bytes: &[u8],
) -> u32 {
    let pointer = call(
        cpu,
        state,
        dispatcher,
        "LocalAlloc",
        &[0, bytes.len() as u32],
    );
    assert_ne!(pointer, 0);
    cpu.write_mem(pointer, bytes).unwrap();
    pointer
}

#[test]
fn cross_process_packets_and_copies_have_independent_local_owners() {
    let (mut source_cpu, mut source, mut dispatch) = fixture();
    let (mut reader_cpu, mut reader, mut reader_dispatch) = fixture();
    let (handle, _) = source.object_handles.new_child().unwrap();
    reader
        .attach_handle_context(source.child_handle_context(handle).unwrap())
        .unwrap();
    let baseline_source = source.heap.free_bytes();
    let baseline_reader = reader.heap.free_bytes();
    source_cpu
        .write_mem(
            0x1100,
            &"FileNameMap\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let format = call(
        &mut source_cpu,
        &mut source,
        &mut dispatch,
        "RegisterClipboardFormatW",
        &[0x1100],
    );
    reader_cpu
        .write_mem(
            0x1100,
            &"FILENAMEMap\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    assert_eq!(
        call(
            &mut reader_cpu,
            &mut reader,
            &mut reader_dispatch,
            "RegisterClipboardFormatW",
            &[0x1100]
        ),
        format
    );
    // Force different pointer values and verify no source CPU mapping is consulted.
    let padding = block(
        &mut reader_cpu,
        &mut reader,
        &mut reader_dispatch,
        &[0; 128],
    );
    for sequence in 0..16u8 {
        assert_eq!(
            call(
                &mut source_cpu,
                &mut source,
                &mut dispatch,
                "OpenClipboard",
                &[0]
            ),
            1
        );
        assert_eq!(
            call(
                &mut reader_cpu,
                &mut reader,
                &mut reader_dispatch,
                "OpenClipboard",
                &[0]
            ),
            0
        );
        assert_eq!(reader.recorded_error(0), Some(5));
        assert_eq!(
            call(
                &mut source_cpu,
                &mut source,
                &mut dispatch,
                "EmptyClipboard",
                &[]
            ),
            1
        );
        let packet = [sequence, 0, 0xff, 42, 0, 12];
        let supplied = block(&mut source_cpu, &mut source, &mut dispatch, &packet);
        assert_eq!(
            call(
                &mut source_cpu,
                &mut source,
                &mut dispatch,
                "SetClipboardData",
                &[format, supplied]
            ),
            supplied
        );
        // SetClipboardData transfers ownership; LocalFree/ReAlloc must not recycle it.
        assert_eq!(
            call(
                &mut source_cpu,
                &mut source,
                &mut dispatch,
                "LocalFree",
                &[supplied]
            ),
            supplied
        );
        assert_eq!(
            call(
                &mut source_cpu,
                &mut source,
                &mut dispatch,
                "LocalReAlloc",
                &[supplied, 64, 0]
            ),
            0
        );
        call(
            &mut source_cpu,
            &mut source,
            &mut dispatch,
            "CloseClipboard",
            &[],
        );
        call(
            &mut reader_cpu,
            &mut reader,
            &mut reader_dispatch,
            "OpenClipboard",
            &[0],
        );
        let cached = call(
            &mut reader_cpu,
            &mut reader,
            &mut reader_dispatch,
            "GetClipboardData",
            &[format],
        );
        assert_ne!(cached, supplied);
        assert_eq!(
            reader_cpu.read_mem(cached, packet.len() as u32).unwrap(),
            packet
        );
        assert_eq!(
            call(
                &mut reader_cpu,
                &mut reader,
                &mut reader_dispatch,
                "GetClipboardData",
                &[format]
            ),
            cached
        );
        let owned = call(
            &mut reader_cpu,
            &mut reader,
            &mut reader_dispatch,
            "GetClipboardDataAlloc",
            &[format],
        );
        assert_ne!(owned, cached);
        assert_eq!(
            reader_cpu.read_mem(owned, packet.len() as u32).unwrap(),
            packet
        );
        assert_eq!(
            call(
                &mut reader_cpu,
                &mut reader,
                &mut reader_dispatch,
                "LocalFree",
                &[owned]
            ),
            0
        );
        assert!(!reader.heap.owns_global_block(owned));
        assert_eq!(
            call(
                &mut reader_cpu,
                &mut reader,
                &mut reader_dispatch,
                "CountClipboardFormats",
                &[]
            ),
            1
        );
        assert_eq!(
            call(
                &mut reader_cpu,
                &mut reader,
                &mut reader_dispatch,
                "EnumClipboardFormats",
                &[0]
            ),
            format
        );
        assert_eq!(
            call(
                &mut reader_cpu,
                &mut reader,
                &mut reader_dispatch,
                "EnumClipboardFormats",
                &[format]
            ),
            0
        );
        call(
            &mut reader_cpu,
            &mut reader,
            &mut reader_dispatch,
            "CloseClipboard",
            &[],
        );
    }
    call(
        &mut reader_cpu,
        &mut reader,
        &mut reader_dispatch,
        "OpenClipboard",
        &[0],
    );
    call(
        &mut reader_cpu,
        &mut reader,
        &mut reader_dispatch,
        "EmptyClipboard",
        &[],
    );
    call(
        &mut reader_cpu,
        &mut reader,
        &mut reader_dispatch,
        "CloseClipboard",
        &[],
    );
    // Another process invalidates caches lazily; reclaim only on the owning CPU.
    call(
        &mut source_cpu,
        &mut source,
        &mut dispatch,
        "OpenClipboard",
        &[0],
    );
    call(
        &mut source_cpu,
        &mut source,
        &mut dispatch,
        "CloseClipboard",
        &[],
    );
    call(
        &mut reader_cpu,
        &mut reader,
        &mut reader_dispatch,
        "LocalFree",
        &[padding],
    );
    assert_eq!(source.heap.free_bytes(), baseline_source);
    assert_eq!(reader.heap.free_bytes(), baseline_reader);
}

#[test]
fn writer_exit_retains_text_and_a_reader_can_convert_and_take_ownership() {
    let (mut source_cpu, mut source, mut dispatch) = fixture();
    let (mut reader_cpu, mut reader, mut reader_dispatch) = fixture();
    let (handle, _) = source.object_handles.new_child().unwrap();
    reader
        .attach_handle_context(source.child_handle_context(handle).unwrap())
        .unwrap();
    let pointer = block(&mut source_cpu, &mut source, &mut dispatch, b"caf\xe9\0");
    call(
        &mut source_cpu,
        &mut source,
        &mut dispatch,
        "OpenClipboard",
        &[0],
    );
    call(
        &mut source_cpu,
        &mut source,
        &mut dispatch,
        "EmptyClipboard",
        &[],
    );
    call(
        &mut source_cpu,
        &mut source,
        &mut dispatch,
        "SetClipboardData",
        &[1, pointer],
    );
    // Exiting while holding the lock must not block other processes forever.
    source.object_handles.mark_inactive();
    drop(source);
    drop(source_cpu);
    assert_eq!(
        call(
            &mut reader_cpu,
            &mut reader,
            &mut reader_dispatch,
            "OpenClipboard",
            &[0]
        ),
        1
    );
    assert_eq!(
        call(
            &mut reader_cpu,
            &mut reader,
            &mut reader_dispatch,
            "GetClipboardOwner",
            &[]
        ),
        0
    );
    let converted = call(
        &mut reader_cpu,
        &mut reader,
        &mut reader_dispatch,
        "GetClipboardData",
        &[13],
    );
    assert_eq!(
        reader_cpu.read_mem(converted, 10).unwrap(),
        [99, 0, 97, 0, 102, 0, 233, 0, 0, 0]
    );
    let copy = call(
        &mut reader_cpu,
        &mut reader,
        &mut reader_dispatch,
        "GetClipboardDataAlloc",
        &[1],
    );
    call(
        &mut reader_cpu,
        &mut reader,
        &mut reader_dispatch,
        "EmptyClipboard",
        &[],
    );
    assert!(!reader.heap.owns_global_block(converted));
    assert_eq!(reader_cpu.read_mem(copy, 5).unwrap(), b"caf\xe9\0");
    assert_eq!(
        call(
            &mut reader_cpu,
            &mut reader,
            &mut reader_dispatch,
            "LocalFree",
            &[copy]
        ),
        0
    );
}

#[cfg(feature = "unicorn-tests")]
#[test]
fn clipboard_lock_cache_and_caller_owned_copy_survive_a_cold_arm_restore() {
    use pocket_cpu::unicorn::UnicornCpu;
    use pocket_snapshot::fields::{FieldSet, Plan};
    let mut cpu = UnicornCpu::new().unwrap();
    cpu.map_region(0x1000, 0x9000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
    let mut state = fresh_kernel();
    let mut dispatcher = WinCeDispatcher::new();
    let baseline = state.heap.free_bytes();
    let supplied = block(&mut cpu, &mut state, &mut dispatcher, b"checkpoint\0");
    call(&mut cpu, &mut state, &mut dispatcher, "OpenClipboard", &[0]);
    call(&mut cpu, &mut state, &mut dispatcher, "EmptyClipboard", &[]);
    call(
        &mut cpu,
        &mut state,
        &mut dispatcher,
        "SetClipboardData",
        &[1, supplied],
    );
    let converted = call(
        &mut cpu,
        &mut state,
        &mut dispatcher,
        "GetClipboardData",
        &[13],
    );
    let owned = call(
        &mut cpu,
        &mut state,
        &mut dispatcher,
        "GetClipboardDataAlloc",
        &[1],
    );
    let checkpoint = state.capture_snapshot().unwrap();
    let mut records = Vec::new();
    Plan::new(&checkpoint).unwrap().write(&mut records).unwrap();
    let memory = serde_json::to_vec(&cpu.capture_arm_memory().unwrap()).unwrap();
    drop(checkpoint);
    drop(state);
    drop(cpu);
    let mut restored = fresh_kernel();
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
        call(
            &mut cpu,
            &mut restored,
            &mut dispatcher,
            "OpenClipboard",
            &[0]
        ),
        0
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut restored,
            &mut dispatcher,
            "GetClipboardData",
            &[13]
        ),
        converted
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut restored,
            &mut dispatcher,
            "GetClipboardData",
            &[1]
        ),
        supplied
    );
    assert_eq!(cpu.read_mem(owned, 11).unwrap(), b"checkpoint\0");
    assert_eq!(
        call(
            &mut cpu,
            &mut restored,
            &mut dispatcher,
            "LocalFree",
            &[owned]
        ),
        0
    );
    call(
        &mut cpu,
        &mut restored,
        &mut dispatcher,
        "EmptyClipboard",
        &[],
    );
    assert_eq!(restored.heap.free_bytes(), baseline);
    assert_eq!(
        call(
            &mut cpu,
            &mut restored,
            &mut dispatcher,
            "CloseClipboard",
            &[]
        ),
        1
    );
}

#[test]
fn shared_owner_failure_is_not_converted_into_a_successful_void_or_zero_return() {
    fn failed_owner(_: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
        Err(KernelError::SharedState("injected clipboard failure"))
    }
    let (mut cpu, mut state, mut dispatcher) = fixture();
    dispatcher.register_handler("coredll.dll", "CloseClipboard", failed_owner);
    let mut thunk = dummy_thunk();
    thunk.binding = ImportBinding::Name("CloseClipboard".into());
    thunk.friendly_name = Some("CloseClipboard".into());
    assert!(matches!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut state),
        Err(KernelError::SharedState(_))
    ));
}
