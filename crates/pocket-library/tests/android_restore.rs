//! Run with tools/tests/check_android_restore.py. No commercial data or device required.
use pocket_library::backup::{restore, save, RestoreMode};
use pocket_library::{save_data, Library};
use std::fs;
use std::path::PathBuf;

#[test]
#[ignore = "requires exports from the simulated Android device"]
fn restore_android_exports() -> Result<(), Box<dyn std::error::Error>> {
    let fixtures = PathBuf::from(std::env::var_os("POCKETHLE_ADB_FIXTURES").unwrap());
    #[cfg(windows)]
    let producers = ["windows"];
    #[cfg(not(windows))]
    let producers = ["python", "bash"];

    for producer in producers {
        let archive = fixtures.join(format!("{producer}.zip"));
        for mode in [
            RestoreMode::Replace,
            RestoreMode::MergeOverwrite,
            RestoreMode::MergeNoOverwrite,
        ] {
            let temp = tempfile::tempdir()?;
            let root = temp.path().join("library");
            drop(Library::open(&root)?);
            fs::create_dir_all(root.join("flash"))?;
            fs::write(root.join("flash/slot 1.sav"), b"local")?;
            fs::write(root.join("flash/local.sav"), b"keep")?;

            let before = fs::read(root.join("library.json"))?;
            let invalid = fixtures.join(format!("{producer}-bad.zip"));
            let error = restore(&root, &invalid, mode).unwrap_err();
            assert!(format!("{error:#}").contains("duplicate game ID"));
            assert_eq!(fs::read(root.join("library.json"))?, before);
            assert_eq!(fs::read(root.join("flash/slot 1.sav"))?, b"local");
            assert!(!root.join("games/GZGA700999").exists());

            restore(&root, &archive, mode)?;
            let library = Library::open(&root)?;
            let standard = library.get("GZGA200999").unwrap();
            let alternate = library.get("GZGA700999").unwrap();
            for entry in [standard, alternate] {
                assert_eq!(
                    fs::read(entry.executable_path(&root))?,
                    b"synthetic fixture"
                );
                assert!(entry.gizmondo_flash_dir(&root).join("empty").is_dir());
            }
            let expected = if mode == RestoreMode::MergeNoOverwrite {
                "local"
            } else {
                "GZGA200999"
            };
            let flash = standard.gizmondo_flash_dir(&root);
            assert_eq!(fs::read_to_string(flash.join("slot 1.sav"))?, expected);
            assert_eq!(
                flash.join("local.sav").exists(),
                mode != RestoreMode::Replace
            );
            let slot = alternate.gizmondo_flash_dir(&root).join("slot 1.sav");
            assert_eq!(fs::read(slot)?, b"GZGA700999");
            let legacy = alternate.save_dir(&root).join("save.dat");
            assert_eq!(save_data::load_bytes(&legacy)?.unwrap(), b"legacy\0save");
            assert!(!root.join("__pockethle_backup__.json").exists());

            // A rescued library must remain portable through the native exporter.
            let native = temp.path().join("native.zip");
            save(&root, &native)?;
            let fresh = temp.path().join("fresh");
            fs::create_dir(&fresh)?;
            restore(&fresh, &native, RestoreMode::Replace)?;
            let reopened = Library::open(&fresh)?;
            assert_eq!(reopened.games().len(), 2);
            let restored = reopened.get("GZGA700999").unwrap();
            let copy = restored.save_dir(&fresh).join("save.dat");
            assert_eq!(fs::read(copy)?, fs::read(legacy)?);
            assert_eq!(
                fs::read_to_string(fresh.join("flash/slot 1.sav"))?,
                expected
            );
        }
    }
    Ok(())
}
