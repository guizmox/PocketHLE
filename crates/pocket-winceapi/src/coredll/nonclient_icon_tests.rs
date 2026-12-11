use super::*;
use crate::bluetooth::tests::{call, setup};
#[test]
fn default_icon_messages_keep_sizes_separate_and_do_not_own_the_borrowed_images() {
    let (mut cpu, mut k, mut d) = setup();
    let hwnd = 0xdead1000;
    k.window_classes.insert(hwnd, "IconWindow".into());
    let small = k
        .gdi
        .register_icon(pocket_kernel::imaging::Image::new(2, 2).unwrap());
    let big = k
        .gdi
        .register_icon(pocket_kernel::imaging::Image::new(4, 4).unwrap());
    for (message, size, icon, expected) in [
        (0x80, 0, small, 0),
        (0x80, 1, big, 0),
        (0x7f, 0, 0, small),
        (0x7f, 1, 0, big),
        (0x80, 0, 0, small),
        (0x7f, 0, 0, 0),
    ] {
        assert!(
            matches!(call(&mut cpu, &mut k, &mut d, "coredll.dll", "DefWindowProcW", &[hwnd, message, size, icon]), DispatchOutcome::ReturnedR0(value) if value == expected)
        );
    }
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "DestroyWindow",
        &[hwnd],
    );
    assert!(!k.window_extra.keys().any(|(window, _)| *window == hwnd));
    assert!(k.gdi.icons.contains_key(&small));
    assert!(k.gdi.icons.contains_key(&big));
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "DestroyIcon",
        &[small],
    );
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "DestroyIcon",
        &[big],
    );
    assert!(!k.gdi.icons.contains_key(&small));
    assert!(!k.gdi.icons.contains_key(&big));
}
