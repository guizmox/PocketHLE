use crate::mfc::{drive, tests::framework_setup};
use pocket_cpu::Cpu;
use pocket_kernel::Thunk;
use pocket_pe::ImportBinding;
#[test]
fn set_focus_returns_the_actual_previous_handle_including_null() {
    let (mut cpu, mut k, mut d) = framework_setup();
    k.window_classes.insert(0xdead1000, "FocusTest".into());
    k.window_procs.insert(0xdead1000, 0x6000);
    let entry = Thunk {
        thunk_va: 0x70000000,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name("SetFocus".into()),
        friendly_name: None,
    };
    k.controls.focus = 0;
    cpu.write_arg(0, 0xdead1000).unwrap();
    assert_eq!(drive(&mut cpu, &mut k, &mut d, entry.clone(), |_, _| 0), 0);
    assert_eq!(k.controls.focus, 0xdead1000);
    cpu.write_arg(0, 0).unwrap();
    assert_eq!(drive(&mut cpu, &mut k, &mut d, entry, |_, _| 0), 0xdead1000);
    assert_eq!(k.controls.focus, 0);
}
