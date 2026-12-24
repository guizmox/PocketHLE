//! Conservative fallbacks for incomplete CAB manifests, shared by all launchers.
use pocket_cab::{CabFile, SetupRegistryValue};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Only associate a directory with a single installer-owned application key.
/// Conflicting metadata is less trustworthy than leaving the value unset.
fn application(values: &[SetupRegistryValue]) -> Option<(&str, &str)> {
    let mut result: Option<(&str, &str)> = None;
    for v in values {
        if !(v.name.eq_ignore_ascii_case("InstallDir") || v.name.eq_ignore_ascii_case("InstlDir")) {
            continue;
        }
        let mut parts = v.key.split('\\');
        if !["HKLM", "Software", "Apps"].iter().all(|expected| {
            parts
                .next()
                .is_some_and(|p| p.eq_ignore_ascii_case(expected))
        }) {
            continue;
        }
        if parts.next()?.trim().is_empty() || parts.next().is_some() {
            return None;
        }
        let dir = v.string.as_deref()?;
        if dir.contains(['%', '\0']) || !super::resource_install_dir_matches(dir, dir) {
            return None;
        }
        if let Some((key, previous)) = result {
            if !key.eq_ignore_ascii_case(&v.key)
                || !previous
                    .trim_end_matches('\\')
                    .eq_ignore_ascii_case(dir.trim_end_matches('\\'))
            {
                return None;
            }
        } else {
            result = Some((&v.key, dir));
        }
    }
    result
}

pub fn install_dir(values: &[SetupRegistryValue]) -> Option<String> {
    application(values).map(|(_, dir)| format!("{}\\", dir.trim_end_matches('\\')))
}

/// The caller must also preserve a SaveDir already present in the device registry.
pub fn missing_save_dir(values: &[SetupRegistryValue]) -> Option<(&str, &str)> {
    let (key, dir) = application(values)?;
    if values
        .iter()
        .any(|v| v.name.eq_ignore_ascii_case("SaveDir"))
    {
        return None;
    }
    Some((key, dir))
}

/// A system directory or common shell folder is never an application overlay.
pub(crate) fn private_windows_dir(dir: &str) -> bool {
    let Some(path) = dir.strip_prefix('\\') else {
        return false;
    };
    let mut parts = path.trim_end_matches('\\').split('\\');
    let (Some(root), Some(vendor), Some(app), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    root.eq_ignore_ascii_case("Windows")
        && ![
            "Start Menu",
            "StartUp",
            "Desktop",
            "Fonts",
            "Recent",
            "Favorites",
            "AppMgr",
            "Help",
            "Programs",
        ]
        .iter()
        .any(|s| vendor.eq_ignore_ascii_case(s))
        && [vendor, app].iter().all(|p| {
            !p.is_empty()
                && p.trim() == *p
                && !p.ends_with('.')
                && !p.contains(['/', ':', '%', '\0'])
        })
}

/// Trust only an exact shortcut backed by a flat set of explicit extract
/// records. A shared Windows folder, mixed payload or helper EXE is ambiguous.
pub fn payload_dir(script: &pocket_cab::WinCeSetupScript, exe: &str) -> Option<String> {
    let target = script.shortcut_target.as_deref()?;
    let (parent, leaf) = target.rsplit_once('\\')?;
    if !leaf.eq_ignore_ascii_case(exe)
        || !leaf.to_ascii_lowercase().ends_with(".exe")
        || !private_windows_dir(parent)
    {
        return None;
    }
    let prefix = format!("{parent}\\");
    if !script
        .install_dirs
        .iter()
        .any(|p| p.eq_ignore_ascii_case(&prefix))
    {
        return None;
    }
    let declared = script.install_dir.as_deref()?.trim_end_matches('\\');
    if !declared
        .to_ascii_lowercase()
        .starts_with("\\program files\\")
        || !declared
            .rsplit('\\')
            .next()?
            .eq_ignore_ascii_case(parent.rsplit('\\').next()?)
    {
        return None;
    }
    let mut found = false;
    for (_, dest) in &script.renames {
        let (dir, file) = dest.rsplit_once('\\')?;
        if !dir.eq_ignore_ascii_case(parent)
            || file.is_empty()
            || file.contains(['/', ':', '\0'])
            || matches!(file, "." | "..")
        {
            return None;
        }
        if file.to_ascii_lowercase().ends_with(".exe") {
            if found || !file.eq_ignore_ascii_case(exe) {
                return None;
            }
            found = true;
        }
    }
    found.then_some(prefix)
}

pub(crate) fn installed_payload_dir(root: &Path, module: &str, dirs: &[String]) -> Option<String> {
    let xml = root.join("_setup.xml");
    if !pocket_cab::plain_path_below(root, &xml, false)
        || fs::metadata(&xml).ok()?.len() > 8 * 1024 * 1024
    {
        return None;
    }
    let script = pocket_cab::WinCeSetupScript::parse_bytes(&fs::read(xml).ok()?);
    let (directory, exe) = module.rsplit_once('\\')?;
    if !directory.eq_ignore_ascii_case(script.install_dir.as_deref()?.trim_end_matches('\\')) {
        return None;
    }
    let prefix = payload_dir(&script, exe)?;
    dirs.iter()
        .any(|s| s.eq_ignore_ascii_case(&prefix))
        .then_some(prefix)
}

#[test]
fn private_payload_requires_concordant_paths() {
    let mut s = pocket_cab::WinCeSetupScript {
        install_dir: Some(r"\Program Files\Example\".into()),
        install_dirs: vec![r"\Windows\Studio\Example\".into()],
        shortcut_target: Some(r"\Windows\Studio\Example\run.exe".into()),
        renames: vec![("a.001".into(), r"\Windows\Studio\Example\run.exe".into())],
        ..Default::default()
    };
    assert_eq!(
        payload_dir(&s, "RUN.exe").as_deref(),
        Some(r"\Windows\Studio\Example\")
    );
    assert_eq!(payload_dir(&s, "helper.exe"), None);
    s.renames
        .push(("b.002".into(), r"\Windows\file.dll".into()));
    assert_eq!(payload_dir(&s, "run.exe"), None);
    for unsafe_dir in [
        r"\Windows\Start Menu\Example",
        r"\Windows\..\Example",
        r"\Windows\Studio",
        r"\Windows\Studio\Example\sub",
    ] {
        assert!(!private_windows_dir(unsafe_dir));
    }
}

fn alias(source: &Path, destination: &Path) -> io::Result<()> {
    let mut input = fs::File::open(source)?;
    let mut output = match fs::File::create_new(destination) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e),
    };
    let copied = io::copy(&mut input, &mut output).and_then(|_| output.flush());
    if copied.is_err() {
        drop(output);
        let _ = fs::remove_file(destination);
    }
    copied
}

/// Last resort for old cabinets without usable file mappings. Never overwrite
/// an installed name, promote a DLL to an EXE or guess between multiple files.
pub fn legacy_assets(root: &Path, files: &[CabFile], app_name: Option<&str>) -> io::Result<()> {
    let stem: String = app_name
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            upper.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        );
    if reserved || stem.is_empty() || stem.len() > 240 {
        return Ok(());
    }
    let mut exe = None;
    let mut data = None;
    let mut ambiguous = false;
    for file in files {
        let path = &file.extracted_path;
        if file.short_name.to_ascii_lowercase().ends_with(".000")
            || file.short_name.eq_ignore_ascii_case("_setup.xml")
        {
            continue;
        }
        match super::sniff_pe(path)? {
            Some(pe) if pe.is_supported_guest() && !pe.is_dll() => {
                if exe.replace(path).is_some() {
                    return Ok(());
                }
            }
            Some(_) => continue,
            None => {
                if data.replace(path).is_some() {
                    ambiguous = true;
                }
            }
        }
    }
    let Some(exe) = exe else { return Ok(()) };
    alias(exe, &root.join(format!("{stem}.exe")))?;
    if !ambiguous {
        if let Some(data) = data {
            alias(data, &root.join(format!("{stem}.pak")))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(app: &str, dir: &str) -> SetupRegistryValue {
        SetupRegistryValue {
            key: format!(r"HKLM\Software\Apps\{app}"),
            name: "InstallDir".into(),
            string: Some(dir.into()),
            dword: None,
        }
    }
    #[test]
    fn fallback_requires_one_unambiguous_application() {
        let value = entry("Example", r"\Program Files\Example");
        assert_eq!(
            missing_save_dir(std::slice::from_ref(&value)),
            Some((value.key.as_str(), r"\Program Files\Example"))
        );
        assert_eq!(
            install_dir(std::slice::from_ref(&value)).as_deref(),
            Some(r"\Program Files\Example\")
        );
        let mut save = value.clone();
        save.name = "savedir".into();
        assert!(missing_save_dir(&[value.clone(), save]).is_none());
        for other in [
            entry("Other", r"\Other"),
            entry("Example", r"\Other"),
            entry("Example", r"\Bad\..\path"),
        ] {
            assert!(missing_save_dir(&[value.clone(), other]).is_none());
        }
        assert!(missing_save_dir(&[]).is_none());
    }
    #[test]
    fn legacy_names_require_a_unique_executable_and_preserve_installed_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let make = |n: &str, b: &[u8]| {
            let p = root.join(n);
            fs::write(&p, b).unwrap();
            CabFile {
                short_name: n.into(),
                extracted_path: p,
                size: b.len() as u64,
            }
        };
        let data = make("ATOMIC~1.002", b"data");
        legacy_assets(root, std::slice::from_ref(&data), Some("Other")).unwrap();
        assert!(!root.join("AtomicDreams.pak").exists());
        assert!(!root.join("Other.pak").exists());
        let mut pe = [0u8; 88];
        pe[..2].copy_from_slice(b"MZ");
        pe[60] = 64;
        pe[64..68].copy_from_slice(b"PE\0\0");
        pe[68..70].copy_from_slice(&0x01c0u16.to_le_bytes());
        let exe = make("APP~1.001", &pe);
        pe[87] = 0x20;
        let dll = make("LIB~1.004", &pe);
        let files = [exe, data, dll];
        legacy_assets(root, &files, Some("Any App")).unwrap();
        assert_eq!(fs::read(root.join("AnyApp.pak")).unwrap(), b"data");
        assert_eq!(fs::read(root.join("AnyApp.exe")).unwrap()[87], 0);
        fs::write(root.join("AnyApp.pak"), b"existing").unwrap();
        legacy_assets(root, &files, Some("Any App")).unwrap();
        assert_eq!(fs::read(root.join("AnyApp.pak")).unwrap(), b"existing");
    }
}

/// Library imports retain the manifest layout. A direct run also exposes
/// flat aliases to guests that open data relative to the mounted root.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LegacyLayout {
    Library,
    DirectRun,
}

fn legacy_source<'a>(
    files: &'a [CabFile],
    source: &str,
    layout: LegacyLayout,
) -> Option<&'a CabFile> {
    let id = source.rsplit('.').next()?;
    let find = |trim: bool| {
        files.iter().find(|file| {
            let suffix = file.short_name.rsplit('.').next().unwrap_or_default();
            if trim {
                suffix
                    .trim_start_matches('0')
                    .eq_ignore_ascii_case(id.trim_start_matches('0'))
            } else {
                suffix.eq_ignore_ascii_case(id)
            }
        })
    };
    // Exact IDs always beat a zero-padded match, even later in the archive.
    find(false).or_else(|| {
        if layout == LegacyLayout::DirectRun {
            find(true)
        } else {
            None
        }
    })
}

fn legacy_destination(
    root: &Path,
    dir: &str,
    destination: &str,
    layout: LegacyLayout,
) -> Option<std::path::PathBuf> {
    let relative = if destination
        .get(..dir.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(dir))
    {
        &destination[dir.len()..]
    } else {
        destination
    };
    let expanded;
    let relative = if layout == LegacyLayout::DirectRun {
        expanded = relative.replace("%CE14%", "").replace("%CE8%", "");
        expanded.as_str()
    } else {
        relative
    };
    let relative = relative.trim_start_matches(['\\', '/']);
    if relative.is_empty() {
        return None;
    }
    match layout {
        LegacyLayout::DirectRun => (!relative.contains(".."))
            .then(|| root.join(relative.replace(['\\', '/'], std::path::MAIN_SEPARATOR_STR))),
        LegacyLayout::Library => relative
            .split(['\\', '/'])
            .filter(|p| !p.is_empty())
            .try_fold(root.to_path_buf(), |path, part| {
                (part != "..").then(|| path.join(part))
            }),
    }
}

pub fn install_legacy(
    root: &Path,
    files: &[CabFile],
    header: Option<&pocket_cab::WinCeInstallHeader>,
    layout: LegacyLayout,
) -> Result<(), pocket_cab::CabError> {
    let Some(header) = header else { return Ok(()) };
    let dir = header.install_dir.as_deref().unwrap_or("");
    for entry in &header.files {
        let Some(src) = legacy_source(files, &entry.source, layout) else {
            continue;
        };
        let Some(dest) = legacy_destination(root, dir, &entry.destination, layout) else {
            continue;
        };
        if dest != src.extracted_path {
            pocket_cab::copy_install_file(root, &src.extracted_path, &dest)?;
        }
        if layout == LegacyLayout::DirectRun {
            if let Some(name) = dest.file_name() {
                let alias = root.join(name);
                if alias != dest && alias != src.extracted_path {
                    pocket_cab::copy_install_file(root, &src.extracted_path, &alias)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod legacy_layout_tests {
    use super::*;

    #[test]
    fn exact_source_beats_padded_fallback_only_direct_runs_accept() {
        let file = |name: &str| CabFile {
            short_name: name.into(),
            extracted_path: name.into(),
            size: 0,
        };
        let files = [file("a.1"), file("b.001")];
        for layout in [LegacyLayout::DirectRun, LegacyLayout::Library] {
            assert_eq!(
                legacy_source(&files, "z.001", layout).unwrap().short_name,
                "b.001"
            );
        }
        assert_eq!(
            legacy_source(&files, "z.01", LegacyLayout::DirectRun)
                .unwrap()
                .short_name,
            "a.1"
        );
        assert!(legacy_source(&files, "z.01", LegacyLayout::Library).is_none());
    }
    #[test]
    fn legacy_paths_keep_launcher_specific_aliases_and_parent_rules() {
        let root = Path::new("root");
        for layout in [LegacyLayout::Library, LegacyLayout::DirectRun] {
            assert!(legacy_destination(root, "Game", r"GAME\..\bad", layout).is_none());
            assert_eq!(
                legacy_destination(root, "Game", r"game\bin/a", layout),
                Some(root.join("bin").join("a"))
            );
        }
        assert_eq!(
            legacy_destination(root, "", r"%CE14%\a", LegacyLayout::DirectRun),
            Some(root.join("a"))
        );
        assert_eq!(
            legacy_destination(root, "", r"%CE14%\a", LegacyLayout::Library),
            Some(root.join("%CE14%").join("a"))
        );
        assert!(legacy_destination(root, "", "a..b", LegacyLayout::DirectRun).is_none());
        assert!(legacy_destination(root, "", "a..b", LegacyLayout::Library).is_some());
    }
}
