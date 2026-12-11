use super::*;
use crate::bluetooth::tests::{call, setup};
use pocket_cpu::Cpu;
use pocket_kernel::Dispatcher;
use pocket_pe::ImportBinding;

fn wide(bytes: &[u8]) -> String {
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|u| *u != 0)
        .collect();
    String::from_utf16(&units).unwrap()
}

#[test]
fn ce_display_adapter_monitor_layout_alias_and_enumeration_end() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    cpu.write_mem(0x2000, &[0xa5; 848]).unwrap();
    cpu.write_mem(0x2000, &840u32.to_le_bytes()).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "COREDLL.dll",
            "EnumDisplayDevices",
            &[0, 0, 0x2000, 0]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    let adapter = cpu.read_mem(0x2000, 840).unwrap();
    assert_eq!(&adapter[..4], &840u32.to_le_bytes());
    assert_eq!(wide(&adapter[4..68]), PRIMARY_DISPLAY_NAME);
    assert_eq!(wide(&adapter[68..324]), "PocketHLE display adapter");
    assert_eq!(&adapter[324..328], &5u32.to_le_bytes());
    assert!(adapter[328..].iter().all(|b| *b == 0));
    assert_eq!(cpu.read_mem(0x2000 + 840, 8).unwrap(), vec![0xa5; 8]);
    // End of adapter enumeration must not overwrite the last valid result.
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "EnumDisplayDevices",
            &[0, 1, 0x2000, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x2000, 840).unwrap(), adapter);
    // The returned name is valid input, including when input aliases output.
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "EnumDisplayDevicesW",
            &[0x2004, 0, 0x2000, 0]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    let monitor = cpu.read_mem(0x2000, 840).unwrap();
    assert_eq!(wide(&monitor[4..68]), "DISPLAY1\\Monitor0");
    assert_eq!(wide(&monitor[68..324]), "PocketHLE display panel");
    assert_eq!(&monitor[324..328], &1u32.to_le_bytes());
    cpu.write_mem(0x1100, &adapter[4..68]).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "EnumDisplayDevices",
            &[0x1100, 1, 0x2000, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x2000, 840).unwrap(), monitor);
    // Monitor names do not recursively enumerate another adapter.
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "EnumDisplayDevices",
            &[0x2004, 0, 0x2000, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x2000, 840).unwrap(), monitor);
    // The adapter name works with the existing mode API.
    cpu.write_mem(0x3000, &[0; 188]).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "EnumDisplaySettings",
            &[0x1100, u32::MAX, 0x3000]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        cpu.read_u32_le(0x3000 + 172).unwrap(),
        kernel.framebuffer.width
    );
    assert_eq!(
        cpu.read_u32_le(0x3000 + 176).unwrap(),
        kernel.framebuffer.height
    );
}

#[test]
fn ce_display_enumeration_rejects_invalid_arguments_without_partial_output() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (device, index, output, flags, cb) in [
        (0, 0, 0x2000, 0, 0),
        (0, 0, 0x2000, 0, 328),
        (0, 0, 0x2000, 0, 844),
        (0, 0, 0x2000, 1, 840),
        (0, 0, 0, 0, 840),
        (0, 0, u32::MAX - 4, 0, 840),
        (0, 0, 0x4ff0, 0, 840),
        (0x9000, 0, 0x2000, 0, 840),
        (u32::MAX, 0, 0x2000, 0, 840),
    ] {
        cpu.write_mem(0x2000, &[0xa5; 848]).unwrap();
        cpu.write_mem(0x2000, &(cb as u32).to_le_bytes()).unwrap();
        cpu.write_mem(0x4ff0, &[0xa5; 16]).unwrap();
        cpu.write_mem(0x4ff0, &840u32.to_le_bytes()).unwrap();
        let before = cpu.read_mem(0x2000, 848).unwrap();
        let tail = cpu.read_mem(0x4ff0, 16).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "EnumDisplayDevices",
                &[device, index, output, flags]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x2000, 848).unwrap(), before);
        assert_eq!(cpu.read_mem(0x4ff0, 16).unwrap(), tail);
        assert_eq!(
            kernel.thread_last_errors.get(&kernel.current_thread),
            Some(&87)
        );
    }
    cpu.write_mem(0x2000, &840u32.to_le_bytes()).unwrap();
    cpu.write_mem(0x1100, &[b'X', 0, 0, 0]).unwrap();
    let before = cpu.read_mem(0x2000, 840).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "EnumDisplayDevices",
            &[0x1100, 0, 0x2000, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x2000, 840).unwrap(), before);
}

#[test]
fn ce_display_devices_is_resolved_by_coredll_ordinal_1778() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    cpu.write_mem(0x2000, &840u32.to_le_bytes()).unwrap();
    for (reg, value) in [
        (ArmReg::R0, 0),
        (ArmReg::R1, 0),
        (ArmReg::R2, 0x2000),
        (ArmReg::R3, 0),
    ] {
        cpu.write_reg(reg, value).unwrap();
    }
    let thunk = pocket_kernel::Thunk {
        thunk_va: 0x70000000,
        iat_va: 0,
        dll: "COREDLL.dll".into(),
        binding: ImportBinding::Ordinal(1778),
        friendly_name: None,
    };
    assert_eq!(
        dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        wide(&cpu.read_mem(0x2004, 64).unwrap()),
        PRIMARY_DISPLAY_NAME
    );
}
