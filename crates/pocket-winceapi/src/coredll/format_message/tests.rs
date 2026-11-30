use super::super::tests::{dummy_thunk, fresh_kernel, scanf_cpu};
use super::*;
use pocket_cpu::{stub::StubCpu, Cpu};
use pocket_kernel::Dispatcher;
use pocket_pe::ImportBinding;

fn setup() -> (StubCpu, KernelState, WinCeDispatcher) {
    let mut cpu = scanf_cpu();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    (cpu, fresh_kernel(), WinCeDispatcher::new())
}

fn put(cpu: &mut dyn Cpu, address: u32, text: &str) {
    cpu.write_mem(
        address,
        &text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
}

fn get(cpu: &mut dyn Cpu, address: u32) -> String {
    let mut units = Vec::new();
    loop {
        let unit = u16::from_le_bytes(
            cpu.read_mem(address + units.len() as u32 * 2, 2)
                .unwrap()
                .try_into()
                .unwrap(),
        );
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16(&units).unwrap()
}

fn call(
    cpu: &mut dyn Cpu,
    kernel: &mut KernelState,
    dispatcher: &mut WinCeDispatcher,
    name: &str,
    args: [u32; 7],
) -> u32 {
    for (index, value) in args.into_iter().enumerate() {
        if index < 4 {
            cpu.write_reg(
                [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3][index],
                value,
            )
            .unwrap();
        } else {
            cpu.write_mem(0x9000 + (index as u32 - 4) * 4, &value.to_le_bytes())
                .unwrap();
        }
    }
    let mut thunk = dummy_thunk();
    thunk.dll = "coredll.dll".into();
    thunk.binding = ImportBinding::Name(name.into());
    thunk.friendly_name = Some(name.into());
    let DispatchOutcome::ReturnedR0(value) = dispatcher.dispatch(cpu, &thunk, kernel).unwrap()
    else {
        panic!();
    };
    value
}

#[test]
fn rdp_resolution_labels_use_a_pointer_to_va_list_and_localfree_owned_storage() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    put(&mut cpu, 0x1100, "%1!ld! by %2!ld! pixels");
    cpu.write_mem(0x2100, &0x2200u32.to_le_bytes()).unwrap();
    cpu.write_mem(
        0x2200,
        &[640u32.to_le_bytes(), 480u32.to_le_bytes()].concat(),
    )
    .unwrap();
    let free = kernel.heap.free_bytes();
    kernel.thread_last_errors.insert(0, 1234);
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [ALLOCATE | FROM_STRING, 0x1100, 0, 0, 0x2000, 512, 0x2100]
        ),
        17
    );
    let pointer = cpu.read_u32_le(0x2000).unwrap();
    assert_eq!(get(&mut cpu, pointer), "640 by 480 pixels");
    assert!(kernel.heap.msize(pointer).unwrap() >= 1024);
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&1234));
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "LocalFree",
            [pointer, 0, 0, 0, 0, 0, 0]
        ),
        0
    );
    assert_eq!(kernel.heap.free_bytes(), free);
    assert_eq!(kernel.framebuffer.frame_counter, 0);
}

#[test]
fn indexed_inserts_reorder_unicode_and_numbers_without_modifying_the_array() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    put(&mut cpu, 0x1100, "%2!04X! %1 / %1%n%3!hs!");
    put(&mut cpu, 0x1200, "Привет");
    cpu.write_mem(0x1300, b"CE\0").unwrap();
    let array = [
        0x1200u32.to_le_bytes(),
        0x2au32.to_le_bytes(),
        0x1300u32.to_le_bytes(),
    ]
    .concat();
    cpu.write_mem(0x2100, &array).unwrap();
    let text = "002A Привет / Привет\r\nCE";
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [
                FROM_STRING | ARGUMENT_ARRAY,
                0x1100,
                0,
                0,
                0x3000,
                256,
                0x2100
            ]
        ),
        text.encode_utf16().count() as u32
    );
    assert_eq!(get(&mut cpu, 0x3000), text);
    assert_eq!(cpu.read_mem(0x2100, 12).unwrap(), array);
}

#[test]
fn ignored_inserts_escapes_width_and_terminator_do_not_dereference_arguments() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    put(&mut cpu, 0x1100, "one\r\ntwo %1!d!%% %nend%0ignored");
    let text = "one two %1!d!% \r\nend";
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [
                FROM_STRING | IGNORE_INSERTS | 0xff,
                0x1100,
                0,
                0,
                0x3000,
                256,
                0
            ]
        ),
        text.encode_utf16().count() as u32
    );
    assert_eq!(get(&mut cpu, 0x3000), text);
    put(&mut cpu, 0x1100, "one two three%nlast");
    call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "FormatMessageW",
        [FROM_STRING | 7, 0x1100, 0, 0, 0x3000, 256, 0],
    );
    assert_eq!(get(&mut cpu, 0x3000), "one two\r\nthree\r\nlast");
}

#[test]
fn format_failures_preserve_outputs_and_refund_unpublished_allocations() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    put(&mut cpu, 0x1100, "long message");
    cpu.write_mem(0x3000, &[0xa5; 32]).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [FROM_STRING, 0x1100, 0, 0, 0x3000, 4, 0]
        ),
        0
    );
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&122));
    assert_eq!(cpu.read_mem(0x3000, 32).unwrap(), [0xa5; 32]);
    put(&mut cpu, 0x1100, "%1");
    cpu.write_mem(0x2100, &0x7000u32.to_le_bytes()).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [
                FROM_STRING | ARGUMENT_ARRAY,
                0x1100,
                0,
                0,
                0x3000,
                256,
                0x2100
            ]
        ),
        0
    );
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&87));
    assert_eq!(cpu.read_mem(0x3000, 32).unwrap(), [0xa5; 32]);
    put(&mut cpu, 0x1100, "allocated");
    let free = kernel.heap.free_bytes();
    cpu.unmap_region(0x50000000, 0x10000).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [FROM_STRING | ALLOCATE, 0x1100, 0, 0, 0x3000, 0, 0]
        ),
        0
    );
    assert_eq!(kernel.heap.free_bytes(), free);
    assert_eq!(cpu.read_mem(0x3000, 32).unwrap(), [0xa5; 32]);
    cpu.protect_region(0x3000, 0x1000, Prot::READ).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [FROM_STRING | ALLOCATE, 0x1100, 0, 0, 0x3000, 0, 0]
        ),
        0
    );
    assert_eq!(kernel.heap.free_bytes(), free);
}

#[test]
fn message_tables_and_known_system_errors_fail_honestly_for_missing_ids() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let message: Vec<_> = "Native %1"
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut table = [
        1u32.to_le_bytes(),
        42u32.to_le_bytes(),
        42u32.to_le_bytes(),
        16u32.to_le_bytes(),
    ]
    .concat();
    table.extend(((message.len() + 4) as u16).to_le_bytes());
    table.extend(1u16.to_le_bytes());
    table.extend(message);
    cpu.write_mem(0x3500, &table).unwrap();
    kernel.image_base = 0x1000;
    kernel.resources.push(ResourceEntry {
        ty: ResourceKey::Id(11),
        name: ResourceKey::Id(1),
        data_rva: 0x2500,
        native_leaves: Vec::new(),
        size: table.len() as u32,
        codepage: 0,
    });
    call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "FormatMessageW",
        [
            FROM_MODULE | IGNORE_INSERTS,
            FAKE_MODULE_HANDLE,
            42,
            0,
            0x3000,
            256,
            0,
        ],
    );
    assert_eq!(get(&mut cpu, 0x3000), "Native %1");
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [FROM_MODULE, FAKE_MODULE_HANDLE, 43, 0, 0x3000, 256, 0]
        ),
        0
    );
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&317));
    call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "FormatMessageA",
        [FROM_SYSTEM, 0, 5, 0, 0x3000, 256, 0],
    );
    assert_eq!(
        cpu.read_mem(0x3000, 20).unwrap(),
        b"Access is denied.\r\n\0"
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [FROM_SYSTEM, 0, 0x12345678, 0, 0x3000, 256, 0]
        ),
        0
    );
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&317));
}

#[test]
fn argument_array_rejects_64_bit_values_without_publishing_a_result() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    put(&mut cpu, 0x1100, "%1!I64u!");
    cpu.write_mem(0x2200, &123u64.to_le_bytes()).unwrap();
    cpu.write_mem(0x3000, &[0xa5; 16]).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [
                FROM_STRING | ARGUMENT_ARRAY,
                0x1100,
                0,
                0,
                0x3000,
                8,
                0x2200
            ]
        ),
        0
    );
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&87));
    assert_eq!(cpu.read_mem(0x3000, 16).unwrap(), [0xa5; 16]);
}

#[test]
fn explicit_unknown_resource_language_is_not_silently_substituted() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [FROM_SYSTEM, 0, 5, 0x040c, 0x3000, 256, 0]
        ),
        0
    );
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&1815));
}

#[cfg(feature = "unicorn-tests")]
#[test]
fn allocated_messages_survive_serialized_kernel_and_arm_memory_restore() {
    use pocket_cpu::unicorn::UnicornCpu;
    use pocket_snapshot::fields::{FieldSet, Plan};
    let mut cpu = UnicornCpu::new().unwrap();
    cpu.map_region(0x1000, 0x9000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_reg(ArmReg::Sp, 0x9000).unwrap();
    let mut kernel = fresh_kernel();
    let mut dispatcher = WinCeDispatcher::new();
    let initial_free = kernel.heap.free_bytes();
    put(&mut cpu, 0x1100, "Restored message");
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [ALLOCATE | FROM_STRING, 0x1100, 0, 0, 0x2000, 64, 0]
        ),
        16
    );
    let pointer = cpu.read_u32_le(0x2000).unwrap();
    let checkpoint = kernel.capture_snapshot().unwrap();
    let mut records = Vec::new();
    Plan::new(&checkpoint).unwrap().write(&mut records).unwrap();
    let memory = serde_json::to_vec(&cpu.capture_arm_memory().unwrap()).unwrap();
    drop(checkpoint);
    drop(kernel);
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
    assert!(restored.heap.msize(pointer).is_some());
    assert_eq!(get(&mut cpu, pointer), "Restored message");
    assert_eq!(
        call(
            &mut cpu,
            &mut restored,
            &mut dispatcher,
            "LocalFree",
            [pointer, 0, 0, 0, 0, 0, 0]
        ),
        0
    );
    assert_eq!(restored.heap.free_bytes(), initial_free);
}

#[test]
fn opposite_width_character_and_string_inserts_share_the_current_ansi_codec() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    put(&mut cpu, 0x1100, "%1!C! / %2!S!");
    cpu.write_mem(0x2300, &[0x80, 0]).unwrap();
    let args = [0xe9u32.to_le_bytes(), 0x2300u32.to_le_bytes()].concat();
    cpu.write_mem(0x2200, &args).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [
                FROM_STRING | ARGUMENT_ARRAY,
                0x1100,
                0,
                0,
                0x3000,
                32,
                0x2200
            ]
        ),
        5
    );
    assert_eq!(get(&mut cpu, 0x3000), "é / €");
    assert_eq!(cpu.read_mem(0x2200, 8).unwrap(), args);
}

#[test]
fn malformed_message_table_offsets_and_unsupported_formats_fail_without_panicking() {
    let mut table = [
        1u32.to_le_bytes(),
        0u32.to_le_bytes(),
        1u32.to_le_bytes(),
        u32::MAX.to_le_bytes(),
    ]
    .concat();
    assert!(matches!(table_message(&table, 0), Err(Failure::Api(13))));
    table[12..16].copy_from_slice(&16u32.to_le_bytes());
    table.extend_from_slice(&[0, 0, 0, 0]);
    assert!(matches!(table_message(&table, 0), Err(Failure::Api(13))));

    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for format in ["%1!I64u!", "%1!llu!", "%1!l12d!", "%1!f!", "%1!*s!"] {
        put(&mut cpu, 0x1100, format);
        cpu.write_mem(0x3000, &[0xa5; 16]).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "FormatMessageW",
                [FROM_STRING, 0x1100, 0, 0, 0x3000, 8, 0]
            ),
            0
        );
        assert_eq!(kernel.thread_last_errors.get(&0), Some(&87));
        assert_eq!(cpu.read_mem(0x3000, 16).unwrap(), [0xa5; 16]);
    }
}

#[test]
fn absent_message_tables_report_the_resource_error_or_use_explicit_system_fallback() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [FROM_MODULE, FAKE_MODULE_HANDLE, 5, 0, 0x3000, 256, 0]
        ),
        0
    );
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&1813));
    assert!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [
                FROM_MODULE | FROM_SYSTEM,
                FAKE_MODULE_HANDLE,
                5,
                0,
                0x3000,
                256,
                0
            ]
        ) > 0
    );
    assert_eq!(get(&mut cpu, 0x3000), "Access is denied.\r\n");
}

#[test]
fn exhausted_image_ram_is_propagated_without_publishing_a_message() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(4096, 0).unwrap();
    assert!(kernel.heap.attach_ram(Some(ram)));
    let held = kernel.heap.alloc(16).unwrap();
    assert!(cpu
        .map_image_region(
            0x6000,
            4096,
            Prot::READ,
            vec![b'x', 0, 0, 0],
            kernel.heap.image_page_budget()
        )
        .unwrap());
    cpu.write_mem(0x3000, &[0xa5; 16]).unwrap();
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip([FROM_STRING, 0x6000, 0, 0])
    {
        cpu.write_reg(reg, value).unwrap();
    }
    cpu.write_mem(
        0x9000,
        &[
            0x3000u32.to_le_bytes(),
            8u32.to_le_bytes(),
            0u32.to_le_bytes(),
        ]
        .concat(),
    )
    .unwrap();
    let mut thunk = dummy_thunk();
    thunk.binding = ImportBinding::Name("FormatMessageW".into());
    thunk.friendly_name = Some("FormatMessageW".into());
    assert!(matches!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel),
        Err(KernelError::Cpu(CpuError::ImageOutOfMemory { va: 0x6000 }))
    ));
    assert_eq!(cpu.read_mem(0x3000, 16).unwrap(), [0xa5; 16]);
    kernel.heap.free(held);
    assert!(kernel.heap.msize(held).is_none());
}

#[test]
fn allocation_failure_preserves_the_output_cell_and_existing_heap_owners() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let ram = pocket_kernel::memory_division::MemoryDivision::new(4096, 0).unwrap();
    assert!(kernel.heap.attach_ram(Some(ram)));
    let held = kernel.heap.alloc(16).unwrap();
    let free = kernel.heap.free_bytes();
    put(&mut cpu, 0x1100, "message");
    cpu.write_mem(0x2000, &0x12345678u32.to_le_bytes()).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "FormatMessageW",
            [ALLOCATE | FROM_STRING, 0x1100, 0, 0, 0x2000, 8192, 0]
        ),
        0
    );
    assert_eq!(kernel.thread_last_errors.get(&0), Some(&8));
    assert_eq!(cpu.read_u32_le(0x2000).unwrap(), 0x12345678);
    assert_eq!(kernel.heap.free_bytes(), free);
    assert!(kernel.heap.msize(held).is_some());
    kernel.heap.free(held);
}
