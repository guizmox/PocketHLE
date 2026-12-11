use super::*;
use crate::bluetooth::tests::{call, setup};
use pocket_cpu::Cpu;
#[test]
fn atoi64_returns_full_arm_register_pair_and_decimal_prefix() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (text, expected) in [
        ("1791583200123trailing", 1791583200123i64),
        (" \t-4294967297", -4294967297),
        ("+9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
        ("+x", 0),
        ("", 0),
    ] {
        cpu.write_mem(0x1100, format!("{text}\0").as_bytes())
            .unwrap();
        let bits = expected as u64;
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "_atoi64",
                &[0x1100]
            ),
            DispatchOutcome::ReturnedR0R1(bits as u32, (bits >> 32) as u32)
        );
    }
}
