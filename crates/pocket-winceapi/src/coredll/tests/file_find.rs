#[test]
fn find_first_file_accepts_mounted_volume_directory_without_initial_slash() {
    let card = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(card.path().join("DataCD")).unwrap();
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount_read_only("/SD Card/", card.path());
    kernel.vfs.set_default_dir("/SD Card/Navigator/");
    let path: Vec<u16> = "SD Card/DataCD".encode_utf16().chain(Some(0)).collect();
    cpu.write_mem(0x2000, &wide_to_bytes(&path)).unwrap();
    cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
    cpu.write_reg(ArmReg::R1, 0x3000).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let result = find_first_file_w(&mut ctx).unwrap();
    assert_ne!(result, DispatchOutcome::ReturnedR0(u32::MAX));
    assert_eq!(ctx.cpu.read_u32_le(0x3000).unwrap() & 0x10, 0x10);
    assert_eq!(
        ctx.cpu.read_mem(0x3000 + FIND_DATA_NAME_OFF, 14).unwrap(),
        wide_to_bytes(&[68, 97, 116, 97, 67, 68, 0])
    );
}

#[test]
fn find_root_wildcard_does_not_enumerate_current_directory() {
    let card = tempfile::tempdir().unwrap();
    std::fs::create_dir(card.path().join("TomTom")).unwrap();
    std::fs::write(card.path().join("TomTom/not-in-root.txt"), b"data").unwrap();
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount_read_only("\\SD Card\\", card.path());
    kernel.vfs.set_default_dir("\\SD Card\\TomTom\\");
    write_wide_str(&mut cpu, 0x1000, 100, "\\*.*").unwrap();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    cpu.write_reg(ArmReg::R1, 0x1800).unwrap();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert!(
        matches!(find_first_file_w(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(h) if h != u32::MAX)
    );
    assert_eq!(
        String::from_utf16_lossy(&read_wstr(&mut ctx, 0x1800 + FIND_DATA_NAME_OFF, 260).unwrap()),
        "SD Card"
    );
    assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap() & 0x110, 0x110);
}
