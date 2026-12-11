use crate::bluetooth::tests::{call, setup};
use pocket_cpu::{Cpu, Prot};
#[test]
fn win32_character_and_pointer_forms_and_crt_strings_do_not_expand_buffers() {
    let (mut cpu, mut k, mut d) = setup();
    cpu.map_region(0x10000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let input: Vec<_> = "aßé"
        .encode_utf16()
        .chain([0, 0x7777])
        .flat_map(u16::to_le_bytes)
        .collect();
    cpu.write_mem(0x10000, &input).unwrap();
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "CharUpperW",
        &[0x10000],
    );
    let expected: Vec<_> = "AßÉ"
        .encode_utf16()
        .chain([0, 0x7777])
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(
        cpu.read_mem(0x10000, expected.len() as u32).unwrap(),
        expected
    );
    assert!(
        matches!(call(&mut cpu,&mut k,&mut d,"coredll.dll","CharLowerW",&['É' as u32]),pocket_kernel::DispatchOutcome::ReturnedR0(n) if n=='é' as u32)
    );
    cpu.write_mem(0x1000, &input).unwrap();
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "_wcsupr",
        &[0x1000],
    );
    assert_eq!(
        cpu.read_mem(0x1000, expected.len() as u32).unwrap(),
        expected
    );
}
