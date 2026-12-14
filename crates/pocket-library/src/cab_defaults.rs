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
