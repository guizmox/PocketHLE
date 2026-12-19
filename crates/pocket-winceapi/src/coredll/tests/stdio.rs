#[test]
fn stdio_byte_reads_and_eof_queries_keep_read_ahead_and_logical_position() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_kernel::vfs::Access;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("stream.dat"), b"abcdef").unwrap();
    let (mut cpu, mut k, mut d) = setup();
    k.vfs.mount("\\Data\\", dir.path());
    let h = k
        .vfs
        .open("\\Data\\stream.dat", Access::Read, false)
        .unwrap();
    macro_rules! api {
        ($name:literal,$args:expr) => {
            call(&mut cpu, &mut k, &mut d, "coredll.dll", $name, $args)
        };
    }
    assert_eq!(
        api!("fgetc", &[h]),
        DispatchOutcome::ReturnedR0(b'a' as u32)
    );
    assert!(k.vfs.has_stdio_read_ahead(h));
    for _ in 0..100 {
        assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(0));
        assert!(k.vfs.has_stdio_read_ahead(h));
    }
    assert_eq!(api!("ftell", &[h]), DispatchOutcome::ReturnedR0(1));
    assert_eq!(api!("fseek", &[h, 0, 2]), DispatchOutcome::ReturnedR0(0));
    assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(0));
    assert_eq!(api!("fgetc", &[h]), DispatchOutcome::ReturnedR0(u32::MAX));
    assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(1));
    assert_eq!(
        api!("ungetc", &[b'Z' as u32, h]),
        DispatchOutcome::ReturnedR0(b'Z' as u32)
    );
    assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(0));
    assert_eq!(
        api!("fgetc", &[h]),
        DispatchOutcome::ReturnedR0(b'Z' as u32)
    );
    assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(0));
    assert_eq!(api!("fgetc", &[h]), DispatchOutcome::ReturnedR0(u32::MAX));
    assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(1));
    api!("clearerr", &[h]);
    assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(0));
    api!("rewind", &[h]);
    assert_eq!(api!("fread", &[0x1800, 2, 3, h]), DispatchOutcome::ReturnedR0(3));
    assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(0));
    assert_eq!(api!("fread", &[0x1800, 1, 1, h]), DispatchOutcome::ReturnedR0(0));
    assert_eq!(api!("feof", &[h]), DispatchOutcome::ReturnedR0(1));
    api!("rewind", &[h]);
    assert_eq!(
        api!("fgetc", &[h]),
        DispatchOutcome::ReturnedR0(b'a' as u32)
    );
    api!("fflush", &[h]);
    assert!(!k.vfs.has_stdio_read_ahead(h));
    assert_eq!(api!("ftell", &[h]), DispatchOutcome::ReturnedR0(1));
    assert_eq!(
        api!("fgetc", &[h]),
        DispatchOutcome::ReturnedR0(b'b' as u32)
    );
}

#[test]
fn stdio_fread_probes_only_bytes_available_from_a_short_final_block() {
    use crate::bluetooth::tests::{call, setup};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("stream.dat"), b"abcd").unwrap();
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    kernel.vfs.mount(r"\Data", dir.path());
    let file = kernel
        .vfs
        .open(r"\Data\stream.dat", Access::Read, false)
        .unwrap();
    macro_rules! api {
        ($name:literal,$args:expr) => {
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                $name,
                $args,
            )
        };
    }

    assert_eq!(
        api!("fgetc", &[file]),
        DispatchOutcome::ReturnedR0(b'a'.into())
    );
    assert!(kernel.vfs.has_stdio_read_ahead(file));
    assert_eq!(
        api!("ungetc", &[b'A'.into(), file]),
        DispatchOutcome::ReturnedR0(b'A'.into())
    );
    // The buffer ends at a guard page. With only three writable bytes,
    // the failed read must leave both the file cursor and pushback intact.
    assert_eq!(
        api!("fread", &[0x4ffd, 2, 8, file]),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(api!("ferror", &[file]), DispatchOutcome::ReturnedR0(1));
    assert_eq!(
        api!("fread", &[0x4ffc, 2, 8, file]),
        DispatchOutcome::ReturnedR0(2)
    );
    assert_eq!(cpu.read_mem(0x4ffc, 4).unwrap(), b"Abcd");
    assert_eq!(api!("ferror", &[file]), DispatchOutcome::ReturnedR0(1));
    assert_eq!(api!("feof", &[file]), DispatchOutcome::ReturnedR0(1));
}

#[test]
fn stdio_ferror_is_sticky_and_distinct_from_eof() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_kernel::vfs::Access;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("stream.dat"), b"A").unwrap();
    let (mut cpu, mut k, mut d) = setup();
    k.vfs.mount("\\Data\\", dir.path());
    let reader = k
        .vfs
        .open("\\Data\\stream.dat", Access::Read, false)
        .unwrap();
    let writer = k
        .vfs
        .open("\\Data\\output.dat", Access::Write, true)
        .unwrap();
    macro_rules! api {
        ($name:literal,$args:expr) => {
            call(&mut cpu, &mut k, &mut d, "coredll.dll", $name, $args)
        };
    }
    assert_eq!(api!("ferror", &[reader]), DispatchOutcome::ReturnedR0(0));
    assert_eq!(api!("fgetc", &[reader]), DispatchOutcome::ReturnedR0(65));
    assert_eq!(
        api!("fgetc", &[reader]),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    assert_eq!(api!("ferror", &[reader]), DispatchOutcome::ReturnedR0(0));
    assert_eq!(
        api!("fputc", &[90, reader]),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    assert_eq!(api!("ferror", &[reader]), DispatchOutcome::ReturnedR0(1));
    api!("fseek", &[reader, 0, 0]);
    api!("fgetc", &[reader]);
    assert_eq!(api!("ferror", &[reader]), DispatchOutcome::ReturnedR0(1));
    api!("rewind", &[reader]);
    assert_eq!(api!("ferror", &[reader]), DispatchOutcome::ReturnedR0(0));
    api!("fgetc", &[writer]);
    assert_eq!(api!("ferror", &[writer]), DispatchOutcome::ReturnedR0(1));
    assert_eq!(api!("ferror", &[reader]), DispatchOutcome::ReturnedR0(0));
    api!("fclose", &[writer]);
    assert!(!k.crt_stream_errors.contains(&writer));
}

#[test]
fn stdio_ungetc_preserves_files_and_works_with_reads_scans_and_positioning() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_kernel::vfs::{Access, SeekKind};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("push.dat"), b"ab\n12 34").unwrap();
    let (mut cpu, mut k, mut d) = setup();
    k.vfs.mount("\\Data\\", dir.path());
    let h = k.vfs.open("\\Data\\push.dat", Access::Read, false).unwrap();
    let invoke = |cpu: &mut pocket_cpu::stub::StubCpu,
                  k: &mut KernelState,
                  d: &mut WinCeDispatcher,
                  name,
                  args: &[u32]| call(cpu, k, d, "coredll.dll", name, args);
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "fgetc", &[h]),
        DispatchOutcome::ReturnedR0(b'a' as u32)
    );
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "ungetc", &[b'X' as u32, h]),
        DispatchOutcome::ReturnedR0(b'X' as u32)
    );
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "ungetc", &[b'Y' as u32, h]),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "ftell", &[h]),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "fread", &[0x2000, 1, 2, h]),
        DispatchOutcome::ReturnedR0(2)
    );
    assert_eq!(cpu.read_mem(0x2000, 2).unwrap(), b"Xb");
    invoke(&mut cpu, &mut k, &mut d, "fseek", &[h, 3, 0]);
    invoke(&mut cpu, &mut k, &mut d, "ungetc", &[b'9' as u32, h]);
    cpu.write_mem(0x1800, b"%d\0").unwrap();
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "fscanf", &[h, 0x1800, 0x2000]),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(cpu.read_mem(0x2000, 4).unwrap(), 912i32.to_le_bytes());
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "fgetc", &[h]),
        DispatchOutcome::ReturnedR0(b' ' as u32)
    );
    invoke(&mut cpu, &mut k, &mut d, "fseek", &[h, 0, 2]);
    invoke(&mut cpu, &mut k, &mut d, "ungetc", &[b'Z' as u32, h]);
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "feof", &[h]),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "ungetc", &[u32::MAX, h]),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "fgetc", &[h]),
        DispatchOutcome::ReturnedR0(b'Z' as u32)
    );
    assert_eq!(
        invoke(&mut cpu, &mut k, &mut d, "fgetc", &[h]),
        DispatchOutcome::ReturnedR0(u32::MAX)
    );
    invoke(&mut cpu, &mut k, &mut d, "fseek", &[h, 0, 0]);
    invoke(&mut cpu, &mut k, &mut d, "ungetc", &[b'X' as u32, h]);
    invoke(&mut cpu, &mut k, &mut d, "fgets", &[0x2000, 8, h]);
    assert_eq!(cpu.read_mem(0x2000, 5).unwrap(), b"Xab\n\0");
    invoke(&mut cpu, &mut k, &mut d, "ungetc", &[b'Z' as u32, h]);
    invoke(&mut cpu, &mut k, &mut d, "fseek", &[h, 0, 1]);
    assert!(!k.crt_pushback.contains_key(&h));
    k.vfs.seek(h, 0, SeekKind::Begin);
    let mut bytes = [0; 8];
    k.vfs.read(h, &mut bytes);
    assert_eq!(&bytes, b"ab\n12 34");
    invoke(&mut cpu, &mut k, &mut d, "ungetc", &[b'Z' as u32, h]);
    invoke(&mut cpu, &mut k, &mut d, "fclose", &[h]);
    assert!(!k.crt_pushback.contains_key(&h));
}

#[test]
fn stdio_fseek_rejects_invalid_origin_without_changing_position_or_data() {
    use pocket_kernel::vfs::{Access, SeekKind};
    let dir = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..16384).map(|i| (i % 251) as u8).collect();
    std::fs::write(dir.path().join("seek.dat"), &data).unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.attach_ram(Some(
        pocket_kernel::memory_division::MemoryDivision::default(),
    ));
    kernel.vfs.mount("\\Data\\", dir.path());
    let host = kernel
        .vfs
        .open("\\Data\\seek.dat", Access::ReadWrite, false)
        .unwrap();
    let ram = kernel
        .vfs
        .open("\\seek-test.dat", Access::ReadWrite, true)
        .unwrap();
    assert_eq!(kernel.vfs.write(ram, &data), Some(data.len()));
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for h in [host, ram] {
        for origin in [3, 99, u32::MAX] {
            assert_eq!(ctx.kernel.vfs.seek(h, 4097, SeekKind::Begin), Some(4097));
            ctx.cpu.write_reg(ArmReg::R0, h).unwrap();
            ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
            ctx.cpu.write_reg(ArmReg::R2, origin).unwrap();
            assert_eq!(
                crt_fseek(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(u32::MAX)
            );
            ctx.cpu.write_reg(ArmReg::R0, h).unwrap();
            assert_eq!(
                crt_ftell(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(4097)
            );
            assert_eq!(
                crt_fgetc(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(u32::from(data[4097]))
            );
        }
        // A valid origin with a negative resulting position also fails atomically.
        ctx.cpu.write_reg(ArmReg::R0, h).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, u32::MAX).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, 0).unwrap();
        assert_eq!(
            crt_fseek(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(u32::MAX)
        );
        assert_eq!(ctx.kernel.vfs.seek(h, 0, SeekKind::Current), Some(4098));
        // All three supported origins keep working.
        for (offset, origin, expected) in [(5, 0, 5), (2, 1, 7), (u32::MAX, 2, 16383)] {
            ctx.cpu.write_reg(ArmReg::R0, h).unwrap();
            ctx.cpu.write_reg(ArmReg::R1, offset).unwrap();
            ctx.cpu.write_reg(ArmReg::R2, origin).unwrap();
            assert_eq!(crt_fseek(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
            assert_eq!(ctx.kernel.vfs.seek(h, 0, SeekKind::Current), Some(expected));
        }
        ctx.kernel.vfs.seek(h, 0, SeekKind::Begin).unwrap();
        let mut after = vec![0; data.len()];
        assert_eq!(ctx.kernel.vfs.read(h, &mut after), Some(data.len()));
        assert_eq!(after, data);
    }
}

#[test]
fn stdio_text_reads_translate_crlf_across_boundaries_and_preserve_binary() {
    use pocket_kernel::vfs::{Access, SeekKind};
    let dir = tempfile::tempdir().unwrap();
    let raw = b"A\r\nB\rC\r\nD\r";
    std::fs::write(dir.path().join("records.dat"), raw).unwrap();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount("\\Data\\", dir.path());
    let text = kernel
        .vfs
        .open("\\Data\\records.dat", Access::Read, false)
        .unwrap();
    let binary = kernel
        .vfs
        .open("\\Data\\records.dat", Access::Read, false)
        .unwrap();
    kernel.vfs.mark_text_mode(text);
    let mut cpu = scanf_cpu();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 1).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, text).unwrap();
    assert_eq!(crt_fread(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
    assert_eq!(ctx.cpu.read_mem(0x1000, 1).unwrap(), b"A");
    ctx.cpu.write_reg(ArmReg::R0, text).unwrap();
    assert_eq!(
        crt_fgetc(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(10)
    );
    assert_eq!(ctx.kernel.vfs.seek(text, 0, SeekKind::Current), Some(3));
    let mut output = [0u8; 16];
    let count = read_stdio_bytes(&mut ctx, text, &mut output[..3]);
    assert_eq!(&output[..count], b"B\rC");
    assert_eq!(ctx.kernel.vfs.seek(text, 0, SeekKind::Current), Some(6));
    let count = read_stdio_bytes(&mut ctx, text, &mut output);
    assert_eq!(&output[..count], b"\nD\r");
    assert_eq!(read_stdio_bytes(&mut ctx, text, &mut output), 0);
    let count = read_stdio_bytes(&mut ctx, binary, &mut output);
    assert_eq!(&output[..count], raw);
    // A bulk read crosses the internal 4096-byte raw chunk boundary.
    let mut boundary = vec![b'x'; 4095];
    boundary.extend_from_slice(b"\r\nY\rZ");
    std::fs::write(dir.path().join("boundary.dat"), &boundary).unwrap();
    let handle = ctx
        .kernel
        .vfs
        .open("\\Data\\boundary.dat", Access::Read, false)
        .unwrap();
    ctx.kernel.vfs.mark_text_mode(handle);
    let mut output = vec![0u8; boundary.len()];
    let count = read_stdio_bytes(&mut ctx, handle, &mut output);
    assert_eq!(count, boundary.len() - 1);
    assert_eq!(&output[4095..count], b"\nY\rZ");
}

#[test]
fn crt_relative_creation_shares_the_game_path_with_win32_file_opens() {
    let store = tempfile::tempdir().unwrap();
    let installed = tempfile::tempdir().unwrap();
    let saves = tempfile::tempdir().unwrap();
    let name = "TMPJPG_.TMP";
    std::fs::write(store.path().join(name), b"root file").unwrap();

    let mut kernel = fresh_kernel();
    kernel.vfs.mount_filesystem("\\", store.path());
    kernel.vfs.mount_read_only("\\Game", installed.path());
    kernel.vfs.mount_save_dir("\\Game", saves.path());
    kernel.vfs.set_default_dir("\\Game");
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };

    let stream = open_cstr_path(&mut ctx, name, "wb");
    assert_ne!(stream, 0);
    assert_eq!(ctx.kernel.vfs.write(stream, b"jpeg"), Some(4));
    assert!(ctx.kernel.vfs.close(stream));

    // CreateFileW passes its relative name directly to this VFS entry.
    let file = ctx.kernel.vfs.open_file(name, 1, 1, 3, false, 0).unwrap();
    let mut bytes = [0; 4];
    assert_eq!(ctx.kernel.vfs.read(file.handle, &mut bytes), Some(4));
    assert_eq!(&bytes, b"jpeg");
    assert!(ctx.kernel.vfs.close(file.handle));
    assert_eq!(
        std::fs::read(store.path().join(name)).unwrap(),
        b"root file"
    );
    assert!(!installed.path().join(name).exists());
}

#[test]
fn agaju_ansi_speech_paths_survive_all_narrow_formatters_and_fopen() {
    let dir = tempfile::tempdir().unwrap();
    let speech = dir.path().join("Audio/Speech/New");
    std::fs::create_dir_all(&speech).unwrap();
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.vfs.mount_read_only("\\SD Card\\", dir.path());
    let thunk = dummy_thunk();
    let format = b"\\SD Card\\audio\\speech\\new\\%s.lsf\0";
    cpu.write_mem(0x1000, format).unwrap();
    cpu.write_mem(0x1400, b"rb\0").unwrap();
    for name in [b"\xe4ren".as_slice(), b"tr\xe4d", b"s\xf6", b"pla"] {
        std::fs::write(
            speech.join(format!("{}.lsf", crate::crt_ansi::decode(name))),
            b"n1nj4n!\x02",
        )
        .unwrap();
        let mut argument = name.to_vec();
        argument.push(0);
        cpu.write_mem(0x1800, &argument).unwrap();
        let mut expected = b"\\SD Card\\audio\\speech\\new\\".to_vec();
        expected.extend_from_slice(name);
        expected.extend_from_slice(b".lsf\0");
        for kind in 0..4 {
            cpu.write_mem(0x2000, &0x1800u32.to_le_bytes()).unwrap();
            cpu.write_reg(ArmReg::R0, 0x3000).unwrap();
            if kind < 2 {
                cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
                cpu.write_reg(ArmReg::R2, if kind == 0 { 0x1800 } else { 0x2000 })
                    .unwrap();
            } else {
                cpu.write_reg(ArmReg::R1, 256).unwrap();
                cpu.write_reg(ArmReg::R2, 0x1000).unwrap();
                cpu.write_reg(ArmReg::R3, if kind == 2 { 0x1800 } else { 0x2000 })
                    .unwrap();
            }
            let result = {
                let mut ctx = CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut kernel,
                    thunk: &thunk,
                };
                match kind {
                    0 => sprintf(&mut ctx),
                    1 => vsprintf(&mut ctx),
                    2 => snprintf(&mut ctx),
                    _ => vsnprintf(&mut ctx),
                }
                .unwrap()
            };
            assert_eq!(
                result,
                DispatchOutcome::ReturnedR0(expected.len() as u32 - 1)
            );
            assert_eq!(
                cpu.read_mem(0x3000, expected.len() as u32).unwrap(),
                expected
            );
            cpu.write_reg(ArmReg::R0, 0x3000).unwrap();
            cpu.write_reg(ArmReg::R1, 0x1400).unwrap();
            let result = crt_fopen(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            })
            .unwrap();
            let DispatchOutcome::ReturnedR0(handle) = result else {
                panic!("unexpected fopen result: {result:?}");
            };
            assert_ne!(handle, 0, "formatter {kind}, name {name:?}");
            assert!(kernel.vfs.is_open(handle));
            let mut header = [0; 8];
            assert_eq!(kernel.vfs.read(handle, &mut header), Some(8));
            assert_eq!(&header, b"n1nj4n!\x02");
            kernel.vfs.close(handle);
        }
    }
}

#[test]
fn crt_relative_assets_follow_module_and_install_mount() {
    let install = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(install.path().join("bin/resources")).unwrap();
    std::fs::create_dir_all(install.path().join("resources")).unwrap();
    std::fs::write(install.path().join("bin/resources/tone.bin"), b"A").unwrap();
    std::fs::write(install.path().join("resources/map.bin"), b"B").unwrap();
    std::fs::write(install.path().join("bin/icon.bin"), b"C").unwrap();
    std::fs::write(work.path().join("icon.bin"), b"D").unwrap();
    let mut kernel = fresh_kernel();
    kernel.module_path = r"\Program Files\Example\bin\app.exe".into();
    // Exact mounts prevent the VFS suffix lookup from hiding CRT mistakes.
    kernel
        .vfs
        .mount_read_only_filesystem(r"\Program Files\Example", install.path());
    kernel.vfs.mount_filesystem(r"\Work", work.path());
    kernel.vfs.set_default_dir(r"\Work");
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (name, expected) in [("tone.bin", b'A'), ("./map.bin", b'B'), ("icon.bin", b'D')] {
        let handle = open_cstr_path(&mut ctx, name, "rb");
        assert_ne!(handle, 0, "{name}");
        let mut byte = [0];
        assert_eq!(ctx.kernel.vfs.read(handle, &mut byte), Some(1));
        assert_eq!(byte[0], expected);
        assert!(ctx.kernel.vfs.close(handle));
    }
    assert_eq!(open_cstr_path(&mut ctx, r"\Work\tone.bin", "rb"), 0);
    assert_eq!(open_cstr_path(&mut ctx, r"..\tone.bin", "rb"), 0);
}

#[test]
fn crt_relative_writes_do_not_retry_another_save_location() {
    let install = tempfile::tempdir().unwrap();
    let saves = tempfile::tempdir().unwrap();
    let other = saves.path().join("profile.sav");
    std::fs::write(&other, b"preserve").unwrap();
    let mut kernel = fresh_kernel();
    kernel
        .vfs
        .mount_read_only_filesystem(r"\Work", install.path());
    kernel
        .vfs
        .mount_save_dir(r"\Program Files\Game", saves.path());
    kernel.vfs.set_default_dir(r"\Work");
    let mut cpu = StubCpu::new();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for name in ["profile.sav", "missing/profile.sav"] {
        for mode in ["wb", "ab", "r+b", "w+b", "a+b"] {
            assert_eq!(open_cstr_path(&mut ctx, name, mode), 0, "{name} {mode}");
            assert_eq!(std::fs::read(&other).unwrap(), b"preserve");
        }
    }
}

#[test]
fn fscanf_distinguishes_eof_lookahead_from_exact_width_and_mismatch() {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::vfs::Access;
    let dir = tempfile::tempdir().unwrap();
    let (mut cpu, mut k, mut d) = setup();
    k.vfs.mount(r"\Data\", dir.path());
    for (index, (input, format, fields, eof)) in [
        ("key value\n", "%s %[^\n]\n", 2, 1),
        ("key value\nnext", "%s %[^\n]\n", 2, 0),
        ("42", "%d", 1, 1),
        ("42", "%2d", 1, 0),
        ("42", "%2c", 1, 0),
        ("42", "%2s", 1, 0),
        ("42", "%s", 1, 1),
        ("42", "%d%d", 1, 1),
        ("x", "z", 0, 0),
        ("", "%s", u32::MAX, 1),
    ].into_iter().enumerate() {
        let file = format!("case{index}.txt");
        std::fs::write(dir.path().join(&file), input).unwrap();
        let h = k.vfs.open(&format!(r"\Data\{file}"), Access::Read, false).unwrap();
        cpu.write_mem(0x1800, format!("{format}\0").as_bytes()).unwrap();
        assert_eq!(call(&mut cpu,&mut k,&mut d,"coredll.dll","fscanf",&[h,0x1800,0x2000,0x2100]),DispatchOutcome::ReturnedR0(fields),"{format:?}");
        assert_eq!(call(&mut cpu,&mut k,&mut d,"coredll.dll","feof",&[h]),DispatchOutcome::ReturnedR0(eof),"{format:?}");
    }
}
