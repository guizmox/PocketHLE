// Both runners supply their own mounted card and launch context.
fn request(executable: PathBuf, concurrent: bool) -> pocket_core::kernel::ProcessLaunch {
    pocket_core::kernel::ProcessLaunch {
        executable,
        guest_path: "\\SD Card\\autorun.exe".into(),
        process_handle: 1,
        thread_handle: 2,
        concurrent,
        command_line: String::new(),
        creation_flags: 0,
        call_key: Some((0, 0, 0)),
    }
}

#[test]
fn shell_launches_card_executable_outside_its_installation() {
    with_shell_and_card(|context| {
        let executable = context.card_root.join("autorun.exe");
        assert!(!executable.starts_with(context.parent_game().extracted_dir(&context.library_root)));
        for concurrent in [false, true] {
            let child = context
                .child_game(&request(executable.clone(), concurrent))
                .unwrap();
            assert!(child.executable.is_absolute());
            assert_eq!(
                std::fs::read(child.executable_path(&context.library_root)).unwrap(),
                b"card game"
            );
        }
        assert_eq!(
            context
                .parent_game()
                .gizmondo_guest_exe_path(&context.library_root)
                .as_deref(),
            Some("\\Flash Disk2\\GTShell.exe")
        );
    });
}

#[test]
fn foreground_launch_rejects_sibling_card_and_parent_directory_escape() {
    with_shell_and_card(|context| {
        let sibling = context.card_root.with_file_name("sd-card-copy");
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(sibling.join("outside.exe"), b"outside").unwrap();
        for executable in [
            sibling.join("outside.exe"),
            context.card_root.join("../sd-card-copy/outside.exe"),
        ] {
            assert!(context
                .child_game(&request(executable, false))
                .err()
                .expect("sibling card must be rejected")
                .contains("outside the mounted SD Card"));
        }
    });
}

#[test]
fn internal_child_keeps_installation_and_save_paths() {
    with_shell_and_card(|context| {
        let child = context
            .child_game(&request(
                context
                    .parent_game()
                    .extracted_dir(&context.library_root)
                    .join("Flash Disk2/worker.exe"),
                true,
            ))
            .unwrap();
        assert_eq!(
            child.executable,
            PathBuf::from("extracted/Flash Disk2/worker.exe")
        );
        assert_eq!(
            child
                .gizmondo_guest_exe_path(&context.library_root)
                .as_deref(),
            Some("\\Flash Disk2\\worker.exe")
        );
        assert_eq!(
            child.save_dir(&context.library_root),
            context.parent_game().save_dir(&context.library_root)
        );
    });
}
#[test]
fn missing_executable_leaves_parent_unchanged() {
    with_shell_and_card(|context| {
        let original = context.parent_game().executable.clone();
        for concurrent in [false, true] {
            let missing = context.card_root.join("missing.exe");
            assert!(context.child_game(&request(missing, concurrent)).is_err());
            assert_eq!(context.parent_game().executable, original);
        }
    });
}
