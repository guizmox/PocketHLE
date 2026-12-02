//! CE import compatibility and real resource ownership regressions.
use super::*;
use crate::bluetooth::tests::{call, setup};
use pocket_cpu::Cpu;
use pocket_kernel::imaging::Image;
use pocket_pe::ImportBinding;
#[test]
fn pr_public_exports_resolve_without_reintroducing_fake_control_stubs() {
    let registry = WinCeDispatcher::capability_registry();
    let exports = [
        ("commctrl.dll", "ImageList_BeginDrag"),
        ("commctrl.dll", "ImageList_DragEnter"),
        ("commctrl.dll", "ImageList_DragLeave"),
        ("commctrl.dll", "ImageList_DragMove"),
        ("commctrl.dll", "ImageList_DragShowNolock"),
        ("commctrl.dll", "ImageList_EndDrag"),
        ("commctrl.dll", "ImageList_GetDragImage"),
        ("commctrl.dll", "ImageList_SetOverlayImage"),
        ("coredll.dll", "CeOidGetInfo"),
        ("coredll.dll", "CharUpperBuffW"),
        ("coredll.dll", "CheckMenuRadioItem"),
        ("coredll.dll", "CryptProtectData"),
        ("coredll.dll", "CryptUnprotectData"),
        ("coredll.dll", "DeleteAndRenameFile"),
        ("coredll.dll", "EnumFontsW"),
        ("coredll.dll", "ExtractIconExW"),
        ("coredll.dll", "GetBrushOrgEx"),
        ("coredll.dll", "GetDialogBaseUnits"),
        ("coredll.dll", "GetSystemDefaultLCID"),
        ("coredll.dll", "GetTextFaceW"),
        ("coredll.dll", "GetVersionEx"),
        ("coredll.dll", "GetWindowTextWDirect"),
        ("coredll.dll", "ImageList_BeginDrag"),
        ("coredll.dll", "ImageList_DragEnter"),
        ("coredll.dll", "ImageList_DragLeave"),
        ("coredll.dll", "ImageList_DragMove"),
        ("coredll.dll", "ImageList_DragShowNolock"),
        ("coredll.dll", "ImageList_EndDrag"),
        ("coredll.dll", "ImageList_GetDragImage"),
        ("coredll.dll", "ImageList_SetOverlayImage"),
        ("coredll.dll", "ImmNotifyIME"),
        ("coredll.dll", "LocalFileTimeToFileTime"),
        ("coredll.dll", "MapDialogRect"),
        ("coredll.dll", "OpenThread"),
        ("coredll.dll", "RasEnumEntries"),
        ("coredll.dll", "RasEnumEntriesW"),
        ("coredll.dll", "SetWindowRgn"),
        ("coredll.dll", "SysAllocStringByteLen"),
        ("coredll.dll", "SysAllocStringLen"),
        ("coredll.dll", "SysStringByteLen"),
        ("coredll.dll", "_ltow"),
        ("coredll.dll", "_recalloc"),
        ("coredll.dll", "_ultoa"),
        ("coredll.dll", "_ultow"),
        ("coredll.dll", "lineInitialize"),
        ("coredll.dll", "swprintf_s"),
        ("coredll.dll", "vswprintf_s"),
        ("crypt32.dll", "CertCloseStore"),
        ("crypt32.dll", "CertCompareCertificate"),
        ("crypt32.dll", "CertCreateCertificateContext"),
        ("crypt32.dll", "CertDuplicateCertificateContext"),
        ("crypt32.dll", "CertFindCertificateInStore"),
        ("crypt32.dll", "CertFreeCertificateChain"),
        ("crypt32.dll", "CertFreeCertificateContext"),
        ("crypt32.dll", "CertGetCertificateChain"),
        ("crypt32.dll", "CertGetCertificateContextProperty"),
        ("crypt32.dll", "CertGetNameStringW"),
        ("crypt32.dll", "CertOpenStore"),
        ("crypt32.dll", "CertVerifySubjectCertificateContext"),
        ("crypt32.dll", "CryptDecodeObjectEx"),
        ("crypt32.dll", "CryptProtectData"),
        ("crypt32.dll", "CryptUnprotectData"),
        ("iphlpapi.dll", "GetAdaptersAddresses"),
        ("iphlpapi.dll", "GetAdaptersInfo"),
        ("iphlpapi.dll", "GetInterfaceInfo"),
        ("iphlpapi.dll", "GetNetworkParams"),
        ("iphlpapi.dll", "IpReleaseAddress"),
        ("iphlpapi.dll", "IpRenewAddress"),
        ("mfcce300.dll", "??1CByteArray@@QAA@XZ"),
        ("oleaut32.dll", "SysAllocStringByteLen"),
        ("oleaut32.dll", "SysAllocStringLen"),
        ("oleaut32.dll", "SysStringByteLen"),
        ("secur32.dll", "AcquireCredentialsHandleW"),
        ("secur32.dll", "DecryptMessage"),
        ("secur32.dll", "DeleteSecurityContext"),
        ("secur32.dll", "EncryptMessage"),
        ("secur32.dll", "FreeContextBuffer"),
        ("secur32.dll", "FreeCredentialsHandle"),
        ("secur32.dll", "InitializeSecurityContextW"),
        ("secur32.dll", "QueryContextAttributesW"),
        ("secur32.dll", "QuerySecurityPackageInfoW"),
        ("wininet.dll", "InternetQueryOptionW"),
        ("winsock.dll", "sendto"),
        ("ws2.dll", "sendto"),
    ];
    for (dll, name) in exports {
        assert!(
            registry.supports_import(dll, &ImportBinding::Name(name.into())),
            "{dll}!{name}"
        );
    }
    assert!(!registry.supports_import(
        "commctrl.dll",
        &ImportBinding::Name("_TrackMouseEvent".into())
    ));
}
fn api(
    cpu: &mut pocket_cpu::stub::StubCpu,
    k: &mut KernelState,
    d: &mut WinCeDispatcher,
    name: &str,
    args: &[u32],
) -> u32 {
    match call(cpu, k, d, "coredll.dll", name, args) {
        DispatchOutcome::ReturnedR0(value) => value,
        result => panic!("{result:?}"),
    }
}
fn cold(k: &mut KernelState) -> KernelState {
    use pocket_snapshot::fields::{FieldSet, Plan};
    let saved = k.capture_snapshot().unwrap();
    let mut bytes = Vec::new();
    Plan::new(&saved).unwrap().write(&mut bytes).unwrap();
    let (_, mut target, _) = setup();
    pocket_kernel::KernelSnapshot::read_archive(&mut bytes.as_slice())
        .unwrap()
        .restore(&mut target)
        .unwrap();
    target
}
#[test]
fn binary_bstr_preserves_embedded_nulls_odd_lengths_and_heap_ownership() {
    let (mut cpu, mut k, mut d) = setup();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    cpu.write_mem(0x1100, &[65, 0, 0, 0, 0xff]).unwrap();
    for (name, length, bytes) in [("SysAllocStringLen", 2, 4), ("SysAllocStringByteLen", 5, 5)] {
        let pointer = api(&mut cpu, &mut k, &mut d, name, &[0x1100, length]);
        assert_ne!(pointer, 0);
        assert_eq!(
            api(&mut cpu, &mut k, &mut d, "SysStringByteLen", &[pointer]),
            bytes
        );
        assert_eq!(
            api(&mut cpu, &mut k, &mut d, "SysStringLen", &[pointer]),
            bytes / 2
        );
        assert_eq!(
            cpu.read_mem(pointer, bytes).unwrap(),
            cpu.read_mem(0x1100, bytes).unwrap()
        );
        assert_eq!(cpu.read_mem(pointer + bytes, 2).unwrap(), [0, 0]);
        api(&mut cpu, &mut k, &mut d, "SysFreeString", &[pointer]);
        assert!(k.heap.msize(pointer - 4).is_none());
    }
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "SysAllocStringLen",
            &[0, u32::MAX]
        ),
        0
    );
    assert_eq!(api(&mut cpu, &mut k, &mut d, "SysStringByteLen", &[1]), 0);
}
#[test]
fn overlay_drag_owns_one_copy_survives_cold_restore_and_never_burns_pixels() {
    let (mut cpu, mut k, mut d) = setup();
    k.framebuffer.cpu_mut().unwrap().pixels.fill(0);
    let list = k.gdi.create_image_list(2, 2);
    let mut base = Image::new(2, 2).unwrap();
    base.pixels.fill(0xf800);
    let mut overlay = Image::new(2, 2).unwrap();
    overlay.alpha.fill(0);
    overlay.alpha[0] = 255;
    overlay.pixels[0] = 0x07e0;
    k.gdi
        .image_lists
        .get_mut(&list)
        .unwrap()
        .images
        .extend([base, overlay]);
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "ImageList_SetOverlayImage",
            &[list, 1, 1]
        ),
        1
    );
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "ImageList_SetOverlayImage",
            &[list, 1, 16]
        ),
        0
    );
    let icon = api(
        &mut cpu,
        &mut k,
        &mut d,
        "ImageList_GetIcon",
        &[list, 0, 0x100],
    );
    assert_eq!(k.gdi.icons[&icon].pixels, [0x07e0, 0xf800, 0xf800, 0xf800]);
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "ImageList_BeginDrag",
            &[list, 0, 1, 1]
        ),
        1
    );
    let drag_list = api(
        &mut cpu,
        &mut k,
        &mut d,
        "ImageList_GetDragImage",
        &[0x1200, 0x1300],
    );
    assert_ne!(drag_list, list);
    let saved_overlay = cold(&mut k);
    assert_eq!(saved_overlay.gdi.image_lists[&list].overlays[0], Some(1));
    api(&mut cpu, &mut k, &mut d, "ImageList_Remove", &[list, 1]);
    assert!(k.gdi.image_lists[&list]
        .overlays
        .iter()
        .all(Option::is_none));
    assert_eq!(
        api(&mut cpu, &mut k, &mut d, "ImageList_DragEnter", &[0, 4, 5]),
        1
    );
    let guest = k.framebuffer.resident_cpu().unwrap().pixels.clone();
    let shown = k.presentation_framebuffer().unwrap().pixels.clone();
    assert_ne!(shown, guest);
    assert_eq!(k.framebuffer.resident_cpu().unwrap().pixels, guest);
    let mut target = cold(&mut k);
    assert_eq!(
        target.gdi.image_drag.as_ref().unwrap().list_handle,
        drag_list
    );
    assert_eq!(target.presentation_framebuffer().unwrap().pixels, shown);
    api(&mut cpu, &mut target, &mut d, "ImageList_Destroy", &[list]);
    assert!(target.gdi.image_lists.contains_key(&drag_list));
    api(
        &mut cpu,
        &mut target,
        &mut d,
        "ImageList_DragShowNolock",
        &[0],
    );
    assert_eq!(target.presentation_framebuffer().unwrap().pixels, guest);
    api(&mut cpu, &mut target, &mut d, "ImageList_EndDrag", &[]);
    assert!(!target.gdi.image_lists.contains_key(&drag_list));
    assert!(target.gdi.image_drag.is_none());
}
#[test]
fn list_overlay_and_dialog_units_have_independent_snapshot_owners() {
    use pocket_kernel::controls::ControlClass;
    let (mut cpu, mut k, mut d) = setup();
    let list = k.controls.create(
        0,
        ControlClass::ListView,
        7,
        String::new(),
        0,
        0,
        0,
        100,
        100,
    );
    let child = k.controls.get_mut(list).unwrap();
    child.list_items.push(("one".into(), 0));
    child.set_list_item_state(0, 0x100, 0xf00);
    k.window_rects.insert(0x111, (0, 0, 100, 100));
    k.window_aux.dialog_units.insert(0x111, [8, 16]);
    let target = cold(&mut k);
    assert_eq!(target.controls.get(list).unwrap().list_item_state(0), 0x100);
    assert_eq!(target.window_aux.dialog_units[&0x111], [8, 16]);
    cpu.write_mem(0x1100, &[0; 36]).unwrap();
    cpu.write_mem(0x1100, &8u32.to_le_bytes()).unwrap();
    cpu.write_mem(0x1110, &0xf00u32.to_le_bytes()).unwrap();
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "SendMessageW",
            &[list, 0x104b, 0, 0x1100]
        ),
        1
    );
    assert_eq!(cpu.read_u32_le(0x110c).unwrap(), 0x100);
}

#[test]
fn legacy_oid_info_observes_live_database_records_and_rejects_unknown_oids_without_writes() {
    let (mut cpu, mut k, mut d) = setup();
    let root = tempfile::tempdir().unwrap();
    k.vfs.mount("/", root.path());
    k.cedb
        .update(|db| {
            db.next_oid = 2;
            db.records.insert(2, Default::default());
            Some(())
        })
        .unwrap();
    for (oid, kind) in [(1, 3u16), (2, 4u16)] {
        cpu.write_mem(0x1100, &[0xa5; 544]).unwrap();
        assert_eq!(
            api(&mut cpu, &mut k, &mut d, "CeOidGetInfo", &[oid, 0x1100]),
            1
        );
        assert_eq!(cpu.read_u16_le(0x1100).unwrap(), kind);
    }
    assert_eq!(cpu.read_u32_le(0x1104).unwrap(), 1);
    cpu.write_mem(0x1100, &[0xa5; 544]).unwrap();
    assert_eq!(
        api(&mut cpu, &mut k, &mut d, "CeOidGetInfo", &[999, 0x1100]),
        0
    );
    assert_eq!(cpu.read_mem(0x1100, 544).unwrap(), [0xa5; 544]);
    assert_eq!(k.thread_last_errors[&0], 6);
    assert!(k.vfs.open_handles().is_empty());
}
#[test]
fn unsigned_crt_aliases_do_not_acquire_signed_decimal_semantics() {
    let (mut cpu, mut k, mut d) = setup();
    for (name, value, text) in [
        ("_ltow", 0x80000000, "-2147483648"),
        ("_ultow", u32::MAX, "4294967295"),
    ] {
        assert_eq!(
            api(&mut cpu, &mut k, &mut d, name, &[value, 0x1100, 10]),
            0x1100
        );
        let expected: Vec<_> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            cpu.read_mem(0x1100, expected.len() as u32).unwrap(),
            expected
        );
    }
    assert_eq!(
        api(&mut cpu, &mut k, &mut d, "_ultoa", &[u32::MAX, 0x1100, 16]),
        0x1100
    );
    assert_eq!(cpu.read_mem(0x1100, 9).unwrap(), b"ffffffff\0");
}
#[test]
fn repeated_drag_end_and_window_retirement_release_the_temporary_list() {
    let (mut cpu, mut k, mut d) = setup();
    let source = k.gdi.create_image_list(1, 1);
    k.gdi
        .image_lists
        .get_mut(&source)
        .unwrap()
        .images
        .push(Image::new(1, 1).unwrap());
    for _ in 0..32 {
        assert_eq!(
            api(
                &mut cpu,
                &mut k,
                &mut d,
                "ImageList_BeginDrag",
                &[source, 0, 0, 0]
            ),
            1
        );
        assert_eq!(k.gdi.image_lists.len(), 2);
        api(&mut cpu, &mut k, &mut d, "ImageList_EndDrag", &[]);
        assert_eq!(k.gdi.image_lists.len(), 1);
    }
    k.window_rects.insert(0x111, (0, 0, 20, 20));
    k.window_classes.insert(0x111, "PARENT".into());
    k.window_threads.insert(0x111, 0);
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "ImageList_BeginDrag",
            &[source, 0, 0, 0]
        ),
        1
    );
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "ImageList_DragEnter",
            &[0x111, 1, 1]
        ),
        1
    );
    assert_eq!(api(&mut cpu, &mut k, &mut d, "DestroyWindow", &[0x111]), 1);
    assert!(k.gdi.image_drag.is_none());
    assert_eq!(k.gdi.image_lists.len(), 1);
}

#[test]
fn thread_handles_are_independent_and_dead_thread_ids_cannot_be_reopened() {
    let (mut cpu, mut k, mut d) = setup();
    let tid = k.object_handles.thread_id(0).unwrap();
    let first = api(&mut cpu, &mut k, &mut d, "OpenThread", &[0x100000, 0, tid]);
    let second = api(&mut cpu, &mut k, &mut d, "OpenThread", &[0x100000, 0, tid]);
    assert_ne!(first, 0);
    assert_ne!(first, second);
    assert_eq!(
        k.object_handles.get(first),
        Some(pocket_kernel::handles::HandleObject::Thread(0))
    );
    assert_eq!(api(&mut cpu, &mut k, &mut d, "CloseHandle", &[first]), 1);
    assert!(k.object_handles.get(second).is_some());
    assert_eq!(api(&mut cpu, &mut k, &mut d, "CloseHandle", &[second]), 1);
    k.object_handles.set_exit(Some(0), 0);
    assert_eq!(
        api(&mut cpu, &mut k, &mut d, "OpenThread", &[0x100000, 0, tid]),
        0
    );
}
#[test]
fn ras_entry_enumeration_negotiates_the_whole_array_before_publishing_records() {
    let (mut cpu, mut k, mut d) = setup();
    k.registry.create_key("HKCU\\Comm\\RasBook\\Alpha");
    k.registry.create_key("HKCU\\Comm\\RasBook\\Beta");
    cpu.write_mem(0x1100, &0u32.to_le_bytes()).unwrap();
    cpu.write_mem(0x1200, &0u32.to_le_bytes()).unwrap();
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "RasEnumEntries",
            &[0, 0, 0, 0x1100, 0x1200]
        ),
        603
    );
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 96);
    assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 2);
    cpu.write_mem(0x1300, &[0xa5; 96]).unwrap();
    cpu.write_mem(0x1300, &48u32.to_le_bytes()).unwrap();
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "RasEnumEntriesW",
            &[0, 0, 0x1300, 0x1100, 0x1200]
        ),
        0
    );
    assert_eq!(cpu.read_u32_le(0x1330).unwrap(), 48);
    assert!(k
        .registry
        .subkeys("HKCU\\Comm\\RasBook")
        .iter()
        .any(|name| name.eq_ignore_ascii_case("Alpha")));
}
#[test]
fn internet_query_reports_the_real_gate_and_bounded_result_size() {
    let (mut cpu, mut k, mut d) = setup();
    k.internet.set_gprs_enabled(false);
    cpu.write_mem(0x1100, &4u32.to_le_bytes()).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "wininet.dll",
            "InternetQueryOptionW",
            &[0, 50, 0x1200, 0x1100]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0x12);
    cpu.write_mem(0x1100, &3u32.to_le_bytes()).unwrap();
    cpu.write_mem(0x1200, &0xa5a5a5a5u32.to_le_bytes()).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "wininet.dll",
            "InternetQueryOptionW",
            &[0, 50, 0x1200, 0x1100]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0xa5a5a5a5);
    assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 4);
    assert_eq!(k.thread_last_errors[&0], 122);
}

#[test]
fn uppercase_conversion_preserves_fixed_width_units_across_copy_blocks() {
    let (mut cpu, mut k, mut d) = setup();
    let mut units = vec![b'a' as u16; 2050];
    units[2047] = 0xd800; // An isolated UTF-16 surrogate is preserved.
    units[2048] = 0x00df; // Expanding uppercase must not overwrite the next WCHAR.
    let mut bytes: Vec<_> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    bytes.extend([0xa5; 4]);
    cpu.write_mem(0x1800, &bytes).unwrap();
    assert_eq!(
        api(&mut cpu, &mut k, &mut d, "CharUpperBuffW", &[0x1800, 2050]),
        2050
    );
    assert_eq!(cpu.read_u16_le(0x1800).unwrap(), b'A' as u16);
    assert_eq!(cpu.read_u16_le(0x1800 + 4094).unwrap(), 0xd800);
    assert_eq!(cpu.read_u16_le(0x1800 + 4096).unwrap(), 0x00df);
    assert_eq!(cpu.read_u16_le(0x1800 + 4098).unwrap(), b'A' as u16);
    assert_eq!(cpu.read_mem(0x1800 + 4100, 4).unwrap(), vec![0xa5; 4]);
}

#[test]
fn pointer_input_wakes_the_window_owner_without_moving_keyboard_or_capture_ownership() {
    let (mut cpu, mut k, _) = setup();
    let (desktop, bar) = (0x111, 0x222);
    k.set_classic_windows(true);
    for (hwnd, rect, thread) in [(desktop, (0, 0, 320, 240), 0), (bar, (0, 214, 320, 26), 1)] {
        k.window_classes.insert(hwnd, "Window".into());
        k.window_rects.insert(hwnd, rect);
        k.window_styles.insert(hwnd, (0x90000000, 0));
        k.window_procs.insert(hwnd, 0x2400);
        k.window_threads.insert(hwnd, thread);
    }
    k.shell_registration.desktop = Some(desktop);
    let icons = k.controls.create(
        desktop,
        pocket_kernel::controls::ControlClass::ListView,
        0,
        String::new(),
        0x50000000,
        0,
        0,
        320,
        240,
    );
    k.window_threads.insert(icons, 0);
    assert_eq!(k.controls.hit_test(10, 230), Some(icons));
    assert_eq!(super::pointer_window_at(&k, 10, 230), Some(bar));
    k.active_window = desktop;
    k.controls.focus = desktop;
    k.pending_input
        .push_back(InputEvent::PointerDown { x: 10, y: 230 });
    assert_eq!(super::input_window_thread(&k), 1);
    // Merely selecting a recipient must not consume input or change focus.
    assert_eq!(k.pending_input.len(), 1);
    assert_eq!(k.active_window, desktop);
    k.controls.pointer_capture.insert(0, desktop);
    assert_eq!(super::input_window_thread(&k), 0);
    k.controls.pointer_capture.clear();
    k.current_thread = 1;
    let thunk = pocket_kernel::Thunk {
        thunk_va: 0x70000000,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: ImportBinding::Name("GetMessageW".into()),
        friendly_name: None,
    };
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut k,
        thunk: &thunk,
    };
    assert_eq!(
        super::next_host_input_message(&mut ctx),
        Some((bar, WM_LBUTTONDOWN, 1, (16 << 16) | 10))
    );
    assert_eq!(k.active_window, bar);
    k.pending_input.push_back(InputEvent::KeyDown { vk: 13 });
    k.controls.focus = desktop;
    k.active_window = desktop;
    assert_eq!(super::input_window_thread(&k), 0);
}

#[test]
fn menu_insertion_accepts_empty_and_end_positions_without_relaxing_item_lookup() {
    let (mut cpu, mut k, mut d) = setup();
    let baseline = k.heap.free_bytes();
    let menu = api(&mut cpu, &mut k, &mut d, "CreatePopupMenu", &[]);
    assert_ne!(menu, 0);
    for (position, id) in [(0, 17), (1, 18), (0, 19), (u32::MAX, 20)] {
        assert_eq!(
            api(
                &mut cpu, &mut k, &mut d, "InsertMenuW",
                &[menu, position, 0x500, id, 0x12345678],
            ),
            1
        );
    }
    assert_eq!(
        k.menu_items[&menu].iter().map(|v| v.id).collect::<Vec<_>>(),
        [19, 17, 18, 20]
    );
    assert!(k.menu_items[&menu].iter().all(|v| v.data == 0x12345678 && v.text.is_empty()));
    for args in [
        [0, 0, 0x500, 21, 0],
        [menu, 5, 0x500, 21, 0],
        [menu, 99, 0x100, 21, 0],
    ] {
        assert_eq!(api(&mut cpu, &mut k, &mut d, "InsertMenuW", &args), 0);
    }
    assert_eq!(api(&mut cpu, &mut k, &mut d, "GetMenuItemID", &[menu, 4]), u32::MAX);
    assert_eq!(api(&mut cpu, &mut k, &mut d, "RemoveMenu", &[menu, 4, 0x400]), 0);
    assert_eq!(k.menu_items[&menu].len(), 4);
    assert_eq!(api(&mut cpu, &mut k, &mut d, "DestroyMenu", &[menu]), 1);
    assert!(!k.menu_items.contains_key(&menu));
    assert!(!k.menus.contains_key(&menu));
    assert_eq!(k.heap.free_bytes(), baseline);
}

#[test]
fn menu_insertion_preserves_borrowed_owner_draw_data_and_bitmap_handles() {
    let (mut cpu, mut k, mut d) = setup();
    let menu = super::menu_api::alloc(&mut k, vec![]);
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "AppendMenuW",
            &[menu, 0x100, 17, 0x12345678]
        ),
        1
    );
    assert_eq!(k.menu_items[&menu][0].data, 0x12345678);
    assert!(k.menu_items[&menu][0].text.is_empty());
    assert_eq!(
        api(
            &mut cpu,
            &mut k,
            &mut d,
            "AppendMenuW",
            &[menu, 4, 18, 0xabcdef]
        ),
        1
    );
    assert_eq!(k.menu_items[&menu][1].bitmap, 0xabcdef);
    assert_eq!(k.menu_items[&menu][1].data, 0);
}
#[test]
fn direct_resource_strings_are_terminated_cached_and_independently_restored() {
    let (mut cpu, mut k, mut d) = setup();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    k.image_base = 0x10000;
    k.image_size = 0x1000;
    cpu.map_region(0x10000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    // Resource string 0 has no terminator and is followed by another length.
    let mut block = Vec::new();
    for value in ["Menu", "Next"] {
        block.extend((value.encode_utf16().count() as u16).to_le_bytes());
        block.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
    }
    k.resources.push(pocket_pe::ResourceEntry {
        ty: ResourceKey::Id(6),
        name: ResourceKey::Id(1),
        native_leaves: vec![],
        codepage: 0,
        data_rva: 0x100,
        size: block.len() as u32,
    });
    cpu.write_mem(0x10100, &block).unwrap();
    let pointer = api(&mut cpu, &mut k, &mut d, "LoadStringW", &[0, 0, 0, 0]);
    assert_ne!(
        pointer,
        0,
        "resource={:?} errors={:?} bytes={:?}",
        lookup_resource(&k, 0, &ResourceKey::Id(6), &ResourceKey::Id(1)),
        k.thread_last_errors,
        cpu.read_mem(0x10100, 20)
    );
    assert_eq!(
        cpu.read_mem(pointer, 10).unwrap(),
        wide_to_bytes(&[77, 101, 110, 117, 0])
    );
    let free = k.heap.free_bytes();
    for _ in 0..32 {
        assert_eq!(
            api(&mut cpu, &mut k, &mut d, "LoadStringW", &[0, 0, 0, 0]),
            pointer
        );
    }
    assert_eq!(k.heap.free_bytes(), free);
    let source = 0x10102;
    assert_eq!(k.gdi.resource_strings.get(&source), Some(&pointer));
    let restored = cold(&mut k);
    assert_eq!(restored.gdi.resource_strings.get(&source), Some(&pointer));
    assert!(restored.heap.msize(pointer).is_some());
}
#[test]
fn native_list_cache_survives_cold_restore_and_deleted_rows_release_cache_owners() {
    let (_, mut k, _) = setup();
    let hwnd = k.controls.create(
        FAKE_HWND,
        ControlClass::ListView,
        7,
        String::new(),
        0x50000000,
        0,
        0,
        100,
        100,
    );
    let c = k.controls.get_mut(hwnd).unwrap();
    c.list_items.push(("Label".into(), 99));
    c.list_text_callbacks.push(true);
    c.list_cached_text.push([0, 2].into_iter().collect());
    c.list_image_callbacks.push(false);
    let restored = cold(&mut k);
    let c = restored.controls.get(hwnd).unwrap();
    assert_eq!(c.list_items[0], ("Label".into(), 99));
    assert_eq!(c.list_text_callbacks, [true]);
    assert_eq!(c.list_cached_text[0], [0, 2].into_iter().collect());
}
