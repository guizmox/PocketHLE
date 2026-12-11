use crate::bluetooth::tests::{call, setup};
use pocket_cpu::{Cpu, Prot};
use pocket_kernel::DispatchOutcome;
#[test]
fn shell_launch_has_no_implicit_executable_argument() {
    for command in [None, Some("-d \"\\Data Files\\Game\"".to_string())] {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        kernel.module_path = "\\Program Files\\Game\\game.exe".into();
        kernel.command_line = command.clone();
        let DispatchOutcome::ReturnedR0(ptr) = call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "GetCommandLineW",
            &[],
        ) else {
            panic!("unexpected result")
        };
        let expected: Vec<_> = command
            .unwrap_or_default()
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(cpu.read_mem(ptr, expected.len() as u32).unwrap(), expected);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "GetCommandLineW",
                &[]
            ),
            DispatchOutcome::ReturnedR0(ptr)
        );
    }
}
