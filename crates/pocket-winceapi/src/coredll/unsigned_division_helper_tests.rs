use crate::bluetooth::tests::{call, setup};
use pocket_kernel::DispatchOutcome;
#[test]
fn unsigned_long_long_division_uses_dividend_first_and_preserves_both_result_words() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (dividend, divisor, quotient) in [
        (0x01dd68ac_f12facc0u64, 10_000_000u64, 13_437_865_588u64),
        (0x1_0000_0000, 60, 71_582_788),
        (u64::MAX, 1, u64::MAX),
        (u64::MAX, 3, 0x5555_5555_5555_5555),
        (0x8000_0000_0000_0000, 2, 0x4000_0000_0000_0000),
        (0x1234_5678_9abc_def0, 0x1_0000_0001, 0x1234_5678),
        (0, 17, 0),
    ] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "__ull_div",
                &[
                    dividend as u32,
                    (dividend >> 32) as u32,
                    divisor as u32,
                    (divisor >> 32) as u32
                ]
            ),
            DispatchOutcome::ReturnedR0R1(quotient as u32, (quotient >> 32) as u32)
        );
    }
}
