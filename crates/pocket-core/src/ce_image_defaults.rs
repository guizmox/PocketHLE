//! One-time, private image application registrations. Existing imported or
//! user-edited values always win; no host registry or native DLL is executed.
use super::ce_image::{read_limited, WindowsCeImage};
use anyhow::Result;
use pocket_kernel::registry::{Registry, RegistryValue};

const MARKER: &str = r"HKLM\Software\PocketHLE\ImageDefaults";

fn set_missing(registry: &mut Registry, key: &str, name: &str, value: &str) -> Result<()> {
    if registry.value(key, name).is_none()
        && (!matches!(name, "" | "default")
            || registry
                .value(key, if name.is_empty() { "default" } else { "" })
                .is_none())
    {
        anyhow::ensure!(
            registry.set_value(key, name, RegistryValue::Sz(value.into())),
            "Cannot initialize CE registry value {key} ({name})"
        );
    }
    Ok(())
}

fn register_class(registry: &mut Registry, clsid: &str, file: &str, name: &str) -> Result<()> {
    set_missing(
        registry,
        &format!(r"HKCR\CLSID\{clsid}\InprocServer32"),
        name,
        file,
    )
}

impl WindowsCeImage {
    pub(crate) fn complete_application_defaults(&self, registry: &mut Registry) -> Result<bool> {
        const WORD: &str = r"HKLM\Software\Microsoft\Pocket Word\Directories";
        let done = |name| registry.value(MARKER, name) == Some(RegistryValue::Dword(1));
        let ce211 = matches!(self.version, (2, 11, _));
        let ie_marker = registry.value(MARKER, "PocketIE");
        let init_ie = ce211 && !done("PocketIE");
        const GROUPS: &[&str] = &[
            "BuiltInApplications",
            "ApplicationComClasses",
            "LanguageComClasses",
            "EmbeddedTypeLibraries",
            "MediaTransportClasses",
            "WordPadAssociation",
            "HelpProtocolAssociation",
            "FileProtocolAssociation",
            "WebProtocolAssociations",
            "HtmlContentTypes",
            "BrowserZoneDefaults",
            "BrowserCompatibilityDefaults",
        ];
        if !init_ie && GROUPS.iter().all(|name| done(*name)) {
            return Ok(false);
        }
        let files = std::fs::read_dir(&self.windows)?
            .map(|e| e.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        let has = |name: &str| {
            files.iter().any(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
                    && p.is_file()
            })
        };
        let baseline = registry.isolated_copy();
        let mut staged = baseline.isolated_copy();
        // A pre-marker device with the complete original browser was seeded
        // at import. Do not revive values its owner may since have deleted.
        let browser = has("iexplore.exe") && has("asform.dll") && has("webview.dll");
        let imported_ie = ie_marker.is_none() && done("BuiltInApplications") && has("blank.htm");
        if init_ie && browser && !imported_ie {
            if has("blank.htm") {
                set_missing(
                    &mut staged,
                    r"HKCU\Software\Apps\PocketIE",
                    "StartPage",
                    "file:///windows/blank.htm",
                )?;
            }
            register_class(
                &mut staged,
                "{2ECBC943-FF44-11CF-B8A5-A8AE00C10000}",
                "asform.dll",
                "",
            )?;
            register_class(
                &mut staged,
                "{698E3FCA-70C3-11D0-81E8-00A0C90AD20A}",
                "webview.dll",
                "",
            )?;
            set_missing(&mut staged, r"HKCR\.htm", "", "htmlfile")?;
            set_missing(
                &mut staged,
                r"HKCR\htmlfile\shell\open\command",
                "",
                "iexplore.exe file:%1",
            )?;
        }
        // Zero records that a new device has not yet used the 2.11 profile.
        if init_ie || ie_marker.is_none() {
            anyhow::ensure!(
                staged.set_value(MARKER, "PocketIE", RegistryValue::Dword(ce211.into())),
                "CE Pocket IE marker failed"
            );
        }
        if !done("BrowserCompatibilityDefaults") && has("mshtml.dll") {
            // An empty root allows normal class lookup without setting compatibility flags.
            anyhow::ensure!(
                staged
                    .create_key(r"HKLM\Software\Microsoft\Internet Explorer\ActiveX Compatibility"),
                "CE browser compatibility key allocation failed"
            );
        }
        if !done("BrowserZoneDefaults") && has("urlmon.dll") && has("mshtml.dll") {
            complete_browser_zones(&mut staged)?;
        }
        let has_document_host = has("mshtml.dll") && has("shdocvw.dll");
        if !done("HtmlContentTypes") && has_document_host {
            for extension in [".htm", ".html"] {
                set_missing(
                    &mut staged,
                    &format!(r"HKCR\{extension}"),
                    "Content Type",
                    "text/html",
                )?;
            }
        }
        // The shell looks up a document view before URLMON can open the URL.
        // Keep imported and user-defined associations, including empty values.
        for (marker, schemes, available) in [
            ("FileProtocolAssociation", &["file"][..], true),
            ("HelpProtocolAssociation", &["help"][..], has("peghelp.exe")),
            (
                "WebProtocolAssociations",
                &["http", "https"][..],
                has("urlmon.dll"),
            ),
        ] {
            if has_document_host && available && !done(marker) {
                for scheme in schemes {
                    set_missing(
                        &mut staged,
                        &format!(r"HKCR\{scheme}"),
                        "ShellFolder",
                        "{E7E4BC40-E76A-11CE-A9BB-00AA004AE837}",
                    )?;
                }
            }
        }
        if has("pword.exe") {
            if !done("BuiltInApplications") {
                set_missing(&mut staged, WORD, "Templates", r"\Windows")?;
            }
            let extension = r"HKCR\.pwd";
            if !done("WordPadAssociation")
                && staged.value(extension, "").is_none()
                && staged.value(extension, "default").is_none()
            {
                set_missing(
                    &mut staged,
                    r"HKCR\PocketHLE.WordPad\shell\open\command",
                    "default",
                    r#""\Windows\pword.exe" "%1""#,
                )?;
                set_missing(&mut staged, extension, "default", "PocketHLE.WordPad")?;
            }
        }
        // Keep independent upgrade markers for the native COM servers.
        for (marker, file, classes) in [
            (
                "ApplicationComClasses",
                "mshtml.dll",
                &[
                    "{25336920-03F9-11CF-8FD0-00AA00686F13}",
                    "{25336921-03F9-11CF-8FD0-00AA00686F13}",
                ][..],
            ),
            (
                "ApplicationComClasses",
                "msdxm.dll",
                &["{22D6F312-B0F6-11D0-94AB-0080C74C7E95}"][..],
            ),
            (
                "LanguageComClasses",
                "mlang.dll",
                &["{275C23E2-3747-11D0-9FEA-00AA003F8646}"][..],
            ),
            (
                "MediaTransportClasses",
                "msdxm.dll",
                &[
                    "{0368BFF0-9870-11D0-94AB-0080C74C7E95}",
                    "{8A3F59E1-4994-11D1-A40D-00600831F336}",
                ][..],
            ),
        ] {
            if !done(marker) && has(file) {
                for clsid in classes {
                    register_class(&mut staged, clsid, file, "default")?;
                }
            }
        }
        if !done("EmbeddedTypeLibraries") {
            // The CE6 image omits installed TypeLib keys. Messenger loads /1
            // and /3 directly, but requests /2 by its registered GUID. Derive
            // registrations from actual resources, once per private profile;
            // never replace an imported path or resurrect a user deletion.
            let mut files = files;
            files.retain(|file| {
                file.extension().is_some_and(|ext| {
                    ["exe", "dll", "ocx", "cpl"]
                        .iter()
                        .any(|e| ext.eq_ignore_ascii_case(e))
                }) && !file.is_dir()
            });
            files.sort();
            if files.len() > 4096 {
                log::warn!(
                    "CE TypeLib scan limited to 4096 of {} candidates",
                    files.len()
                );
                files.truncate(4096);
            }
            let mut remaining = 256 * 1024 * 1024;
            for file in files {
                anyhow::ensure!(
                    pocket_cab::plain_path_below(&self.filesystem, &file, false),
                    "CE application metadata path cannot be a link"
                );
                if remaining == 0 {
                    log::warn!("CE TypeLib scan reached 256 MiB at {}", file.display());
                    break;
                }
                let bytes = match read_limited(&file, remaining) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        log::warn!("Skipping CE TypeLib scan of {}: {error}", file.display());
                        continue;
                    }
                };
                remaining -= bytes.len() as u64;
                let Ok(resources) = pocket_pe::file_resources(
                    &bytes,
                    &pocket_pe::ResourceKey::Name("TYPELIB".into()),
                ) else {
                    continue;
                };
                for (resource, bytes) in resources {
                    let pocket_pe::ResourceKey::Id(id) = resource else {
                        continue;
                    };
                    let Ok(library) = pocket_pe::typelib::parse(bytes) else {
                        continue;
                    };
                    let path = format!(
                        r"\Windows\{}\{id}",
                        file.file_name().unwrap().to_string_lossy()
                    );
                    seed_library_registration(&mut staged, &library, &path)?;
                }
            }
        }
        for &marker in GROUPS {
            if !done(marker) {
                anyhow::ensure!(
                    staged.set_value(MARKER, marker, RegistryValue::Dword(1)),
                    "CE {marker} marker failed"
                );
            }
        }
        anyhow::ensure!(
            registry.commit_isolated(&baseline, &staged),
            "CE application defaults commit failed"
        );
        Ok(true)
    }
}
fn seed_library_registration(
    registry: &mut Registry,
    library: &pocket_pe::typelib::Library,
    path: &str,
) -> Result<()> {
    let guid = pocket_pe::typelib::guid_string(&library.guid);
    let version = format!(
        r"HKCR\TypeLib\{guid}\{:x}.{:x}",
        library.version.0, library.version.1
    );
    let key = format!(r"{version}\{:x}\win32", library.lcid);
    for (key, value) in [(version, library.name.clone()), (key, path.to_owned())] {
        set_missing(registry, &key, "default", &value)?;
    }
    Ok(())
}

/// A partial ROM extraction may omit the entire zone registry. URLMON
/// requires a zone record before it can apply any policy to a local document.
/// Populate a private baseline only when neither the image nor the user has
/// configured zones. Keep remote scripting and unsafe controls disabled.
fn complete_browser_zones(registry: &mut Registry) -> Result<()> {
    use pocket_kernel::registry::RegistryValue::{Dword, Sz};
    const ZONES: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Zones";
    for root in ["HKLM", "HKCU"] {
        if [
            format!(r"{root}\{ZONES}"),
            format!(
                r"{root}\Software\Policies\Microsoft\Windows\CurrentVersion\Internet Settings\Zones"
            ),
        ]
        .iter()
        .any(|key| registry.contains_key(key))
        {
            return Ok(());
        }
    }
    for (zone, name, flags) in [
        (0, "My Computer", 33),
        (1, "Local intranet", 219),
        (2, "Trusted sites", 71),
        (3, "Internet", 1),
        (4, "Restricted sites", 3),
    ] {
        let key = format!(r"HKLM\{ZONES}\{zone}");
        for (name, value) in [
            ("DisplayName", Sz(name.into())),
            ("Flags", Dword(flags)),
            ("1400", Dword(if zone <= 1 { 0 } else { 3 })),
            ("1201", Dword(3)),
        ] {
            anyhow::ensure!(
                registry.set_value(&key, name, value),
                "CE browser zone allocation failed"
            );
        }
    }
    Ok(())
}
