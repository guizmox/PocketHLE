//! One-time, private image application registrations. Existing imported or
//! user-edited values always win; no host registry or native DLL is executed.
use super::ce_image::{read, WindowsCeImage};
use anyhow::{Context, Result};
use pocket_kernel::registry::Registry;
impl WindowsCeImage {
    pub(crate) fn complete_application_defaults(&self, registry: &mut Registry) -> Result<bool> {
        use pocket_kernel::registry::RegistryValue;
        const MARKER: &str = r"HKLM\Software\PocketHLE\ImageDefaults";
        const WORD: &str = r"HKLM\Software\Microsoft\Pocket Word\Directories";
        let word_done =
            registry.value(MARKER, "BuiltInApplications") == Some(RegistryValue::Dword(1));
        let com_done =
            registry.value(MARKER, "ApplicationComClasses") == Some(RegistryValue::Dword(1));
        let language_done =
            registry.value(MARKER, "LanguageComClasses") == Some(RegistryValue::Dword(1));
        let types_done =
            registry.value(MARKER, "EmbeddedTypeLibraries") == Some(RegistryValue::Dword(1));
        let media_done =
            registry.value(MARKER, "MediaTransportClasses") == Some(RegistryValue::Dword(1));
        let word_link_done =
            registry.value(MARKER, "WordPadAssociation") == Some(RegistryValue::Dword(1));
        let help_done =
            registry.value(MARKER, "HelpProtocolAssociation") == Some(RegistryValue::Dword(1));
        let file_done =
            registry.value(MARKER, "FileProtocolAssociation") == Some(RegistryValue::Dword(1));
        let web_done =
            registry.value(MARKER, "WebProtocolAssociations") == Some(RegistryValue::Dword(1));
        let html_done = registry.value(MARKER, "HtmlContentTypes") == Some(RegistryValue::Dword(1));
        let zones_done =
            registry.value(MARKER, "BrowserZoneDefaults") == Some(RegistryValue::Dword(1));
        let compatibility_done =
            registry.value(MARKER, "BrowserCompatibilityDefaults") == Some(RegistryValue::Dword(1));
        if compatibility_done
            && word_done
            && com_done
            && language_done
            && types_done
            && media_done
            && word_link_done
            && help_done
            && file_done
            && web_done
            && html_done
            && zones_done
        {
            return Ok(false);
        }
        let files = std::fs::read_dir(&self.windows)?
            .map(|e| e.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        anyhow::ensure!(
            files.len() <= 4096,
            "Too many CE application metadata files"
        );
        let system_file = |name: &str| {
            files.iter().find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
                    && p.is_file()
            })
        };
        let baseline = registry.isolated_copy();
        let mut staged = baseline.isolated_copy();
        if !compatibility_done {
            if system_file("mshtml.dll").is_some() {
                // MSHTML treats an absent compatibility root as failure even
                // for its built-in script engines. An empty root permits the
                // ordinary per-class lookup without setting compatibility flags.
                anyhow::ensure!(
                    staged.create_key(
                        r"HKLM\Software\Microsoft\Internet Explorer\ActiveX Compatibility"
                    ),
                    "CE browser compatibility key allocation failed"
                );
            }
            anyhow::ensure!(
                staged.set_value(
                    MARKER,
                    "BrowserCompatibilityDefaults",
                    RegistryValue::Dword(1)
                ),
                "CE browser compatibility marker allocation failed"
            );
        }
        if !zones_done {
            if system_file("urlmon.dll").is_some() && system_file("mshtml.dll").is_some() {
                complete_browser_zones(&mut staged)?;
            }
            anyhow::ensure!(
                staged.set_value(MARKER, "BrowserZoneDefaults", RegistryValue::Dword(1)),
                "CE browser zone marker allocation failed"
            );
        }
        if !html_done {
            if system_file("mshtml.dll").is_some() && system_file("shdocvw.dll").is_some() {
                for extension in [".htm", ".html"] {
                    let key = format!(r"HKCR\{extension}");
                    if staged.value(&key, "Content Type").is_none() {
                        anyhow::ensure!(
                            staged.set_value(
                                &key,
                                "Content Type",
                                RegistryValue::Sz("text/html".into())
                            ),
                            "CE HTML content-type allocation failed"
                        );
                    }
                }
            }
            anyhow::ensure!(
                staged.set_value(MARKER, "HtmlContentTypes", RegistryValue::Dword(1)),
                "CE HTML content-type marker failed"
            );
        }
        let has_document_host = ["mshtml.dll", "shdocvw.dll"]
            .iter()
            .all(|name| system_file(name).is_some());
        // The shell looks up a document view before URLMON can open the URL.
        // Keep imported and user-defined associations, including empty values.
        for (done, marker, schemes, available) in [
            (
                file_done,
                "FileProtocolAssociation",
                &["file"][..],
                has_document_host,
            ),
            (
                help_done,
                "HelpProtocolAssociation",
                &["help"][..],
                has_document_host && system_file("peghelp.exe").is_some(),
            ),
            (
                web_done,
                "WebProtocolAssociations",
                &["http", "https"][..],
                has_document_host && system_file("urlmon.dll").is_some(),
            ),
        ] {
            if done {
                continue;
            }
            if available {
                for scheme in schemes {
                    let key = format!(r"HKCR\{scheme}");
                    if staged.value(&key, "ShellFolder").is_none() {
                        anyhow::ensure!(
                            staged.set_value(
                                &key,
                                "ShellFolder",
                                RegistryValue::Sz("{E7E4BC40-E76A-11CE-A9BB-00AA004AE837}".into())
                            ),
                            "CE {scheme} document-view association allocation failed"
                        );
                    }
                }
            }
            anyhow::ensure!(
                staged.set_value(MARKER, marker, RegistryValue::Dword(1)),
                "CE {marker} defaults marker allocation failed"
            );
        }
        // This CE6 filesystem carries letter.pwt/meetnote.pwt in Windows,
        // but omits WordPad's required Templates registry value. Supply its
        // directory in the private profile, preserving imported/saved choices.
        if !word_done
            && system_file("pword.exe").is_some()
            && staged.value(WORD, "Templates").is_none()
        {
            anyhow::ensure!(
                staged.set_value(WORD, "Templates", RegistryValue::Sz(r"\Windows".into())),
                "CE application defaults allocation failed"
            );
        }
        anyhow::ensure!(
            staged.set_value(MARKER, "BuiltInApplications", RegistryValue::Dword(1)),
            "CE application defaults allocation failed"
        );
        if !word_link_done {
            // PWORD's native format is .pwd (also described by its supplied
            // help). Some extracted hives omit the association entirely. Seed
            // a private ProgID only when the image actually supplies PWORD;
            // do not claim support for formats requiring absent converters.
            let extension = r"HKCR\.pwd";
            if system_file("pword.exe").is_some()
                && staged.value(extension, "").is_none()
                && staged.value(extension, "default").is_none()
            {
                for (key, value) in [
                    (
                        r"HKCR\PocketHLE.WordPad\shell\open\command",
                        r#""\Windows\pword.exe" "%1""#,
                    ),
                    (extension, "PocketHLE.WordPad"),
                ] {
                    if staged.value(key, "").is_none() && staged.value(key, "default").is_none() {
                        anyhow::ensure!(
                            staged.set_value(key, "default", RegistryValue::Sz(value.into())),
                            "CE WordPad association allocation failed"
                        );
                    }
                }
            }
            anyhow::ensure!(
                staged.set_value(MARKER, "WordPadAssociation", RegistryValue::Dword(1)),
                "CE WordPad association marker failed"
            );
        }
        if !com_done {
            // The extracted CE6 hive names HTMLDocument in file associations
            // but omits its server registration. The SDK class IDs select
            // the original application DLLs; no dummy browser/player is used.
            for (file, clsid) in [
                ("mshtml.dll", "{25336920-03F9-11CF-8FD0-00AA00686F13}"),
                ("mshtml.dll", "{25336921-03F9-11CF-8FD0-00AA00686F13}"),
                ("msdxm.dll", "{22D6F312-B0F6-11D0-94AB-0080C74C7E95}"),
            ] {
                let key = format!(r"HKCR\CLSID\{clsid}\InprocServer32");
                if system_file(file).is_some()
                    && staged.value(&key, "").is_none()
                    && staged.value(&key, "default").is_none()
                {
                    anyhow::ensure!(
                        staged.set_value(&key, "default", RegistryValue::Sz(file.into())),
                        "CE COM defaults allocation failed"
                    );
                }
            }
            anyhow::ensure!(
                staged.set_value(MARKER, "ApplicationComClasses", RegistryValue::Dword(1)),
                "CE COM defaults marker failed"
            );
        }
        if !language_done {
            // MSHTML uses the image's MultiLanguage server to encode form data.
            const KEY: &str = r"HKCR\CLSID\{275C23E2-3747-11D0-9FEA-00AA003F8646}\InprocServer32";
            if system_file("mlang.dll").is_some()
                && staged.value(KEY, "").is_none()
                && staged.value(KEY, "default").is_none()
            {
                anyhow::ensure!(
                    staged.set_value(KEY, "default", RegistryValue::Sz("mlang.dll".into())),
                    "CE MultiLanguage class registration failed"
                );
            }
            anyhow::ensure!(
                staged.set_value(MARKER, "LanguageComClasses", RegistryValue::Dword(1)),
                "CE language class marker failed"
            );
        }
        if !media_done {
            // Native MSDXM's transport and event classes are in its class-factory
            // table but absent from some extracted hives. Keep these registrations
            // private to images that actually supply the original server.
            if system_file("msdxm.dll").is_some() {
                for clsid in [
                    "{0368BFF0-9870-11D0-94AB-0080C74C7E95}",
                    "{8A3F59E1-4994-11D1-A40D-00600831F336}",
                ] {
                    let key = format!(r"HKCR\CLSID\{clsid}\InprocServer32");
                    if staged.value(&key, "").is_none() && staged.value(&key, "default").is_none() {
                        anyhow::ensure!(
                            staged.set_value(
                                &key,
                                "default",
                                RegistryValue::Sz("msdxm.dll".into())
                            ),
                            "CE media class registration failed"
                        );
                    }
                }
            }
            anyhow::ensure!(
                staged.set_value(MARKER, "MediaTransportClasses", RegistryValue::Dword(1)),
                "CE media class marker failed"
            );
        }
        if !types_done {
            // The CE6 image omits installed TypeLib keys. Messenger loads /1
            // and /3 directly, but requests /2 by its registered GUID. Derive
            // registrations from actual resources, once per private profile;
            // never replace an imported path or resurrect a user deletion.
            let mut files = files;
            files.sort();
            let mut scanned = 0u64;
            anyhow::ensure!(
                files.len() <= 4096,
                "Too many CE application metadata files"
            );
            for file in files {
                let extension = file
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase());
                if !extension.is_some_and(|e| matches!(e.as_str(), "exe" | "dll" | "ocx" | "cpl")) {
                    continue;
                }
                anyhow::ensure!(
                    pocket_cab::plain_path_below(&self.filesystem, &file, false),
                    "CE application metadata path cannot be a link"
                );
                let size = std::fs::metadata(&file)?.len();
                scanned = scanned
                    .checked_add(size)
                    .context("CE application metadata scan overflow")?;
                anyhow::ensure!(
                    scanned <= 256 * 1024 * 1024,
                    "CE application metadata scan exceeds 256 MiB"
                );
                let bytes = read(&file)?;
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
            anyhow::ensure!(
                staged.set_value(MARKER, "EmbeddedTypeLibraries", RegistryValue::Dword(1)),
                "CE TypeLib defaults marker failed"
            );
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
    use pocket_kernel::registry::RegistryValue;
    let guid = pocket_pe::typelib::guid_string(&library.guid);
    let version = format!(
        r"HKCR\TypeLib\{guid}\{:x}.{:x}",
        library.version.0, library.version.1
    );
    let key = format!(r"{version}\{:x}\win32", library.lcid);
    for (key, value) in [(version, library.name.clone()), (key, path.to_owned())] {
        if registry.value(&key, "").is_none() && registry.value(&key, "default").is_none() {
            anyhow::ensure!(
                registry.set_value(&key, "default", RegistryValue::Sz(value)),
                "CE TypeLib defaults allocation failed"
            );
        }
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
