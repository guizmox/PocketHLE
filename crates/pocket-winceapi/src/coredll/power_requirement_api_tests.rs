use crate::bluetooth::tests::{call, setup};
use pocket_cpu::Cpu;
use pocket_kernel::DispatchOutcome;
#[test]
fn system_power_query_reports_active_backlight_and_checks_buffer_capacity() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (capacity, expected) in [(2, 122), (3, 0)] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "GetSystemPowerState",
                &[0x2000, capacity, 0x2010],
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
    assert_eq!(cpu.read_mem(0x2000, 6).unwrap(), [b'o', 0, b'n', 0, 0, 0]);
    let display_flag = u8::from(pocket_kernel::power::host_display_is_on().unwrap_or(true)) * 2;
    assert_eq!(cpu.read_mem(0x2010, 4).unwrap(), [0, 0, 1, display_flag]);
}

#[test]
fn system_power_requests_use_the_ce_state_name_or_flags() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    cpu.write_mem(0x2000, &[b'O', 0, b'n', 0, 0, 0]).unwrap();
    for (args, expected) in [
        ([0, 0x0001_0000, 0], 0),
        ([0x2000, 0x0020_0000, 0x1000], 0),
        ([0, 0x0020_0000, 0], 50),
        ([0, 0, 0], 87),
        ([0x8000, 0x0001_0000, 0], 87),
    ] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "SetSystemPowerState",
                &args
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
}

#[test]
fn power_policy_accepts_unattended_mode_and_rejects_unknown_notifications() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (args, expected) in [
        ([3, 1], 1),
        ([3, 1], 1),
        ([3, 0], 1),
        ([3, 0], 1),
        ([u32::MAX, 0], 0),
    ] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "PowerPolicyNotify",
                &args,
            ),
            DispatchOutcome::ReturnedR0(expected)
        );
    }
    assert_eq!(kernel.thread_last_errors[&kernel.current_thread], 50);
}

#[test]
fn requirements_use_the_ce_abi_and_release_returns_a_status() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    cpu.write_mem(
        0x2000,
        &"LCD1:\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let DispatchOutcome::ReturnedR0(handle) = call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "SetPowerRequirement",
        &[0x2000, 0, 1, 0, 0],
    ) else {
        panic!("expected a handle");
    };
    assert_ne!(handle, 0);
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "ReleasePowerRequirement",
            &[handle]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "ReleasePowerRequirement",
            &[handle]
        ),
        DispatchOutcome::ReturnedR0(6)
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "SetPowerRequirement",
            &[0xfffffff0, 0, 1, 0, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(kernel.thread_last_errors[&kernel.current_thread], 87);
}
