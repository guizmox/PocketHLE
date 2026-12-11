use crate::bluetooth::tests::{call, setup};
use pocket_kernel::DispatchOutcome;

#[test]
fn signed_division_and_wrapping_multiplication_preserve_both_words() {
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (name, a, b, expected) in [
        ("__ll_div", 180i64 << 32, 0xb40000i64, 65536i64),
        ("__ll_div", 300i64 << 32, 0xf00000, 81920),
        ("__ll_div", i64::MIN, -1, i64::MIN),
        ("__ll_div", -9223372036854775807, 3, -3074457345618258602),
        ("__ll_div", 55, -7, -7),
        ("__ll_mul", -255, 65536, -16711680),
        ("__ll_mul", i64::MAX, 2, -2),
        ("__ll_mul", 0x100000001, 0x100000001, 0x200000001),
    ] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                name,
                &[
                    a as u32,
                    (a as u64 >> 32) as u32,
                    b as u32,
                    (b as u64 >> 32) as u32
                ]
            ),
            DispatchOutcome::ReturnedR0R1(expected as u32, (expected as u64 >> 32) as u32)
        );
    }
}
