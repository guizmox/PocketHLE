//! Read-only CE system metadata and a private writable device, shared by hosts.
use anyhow::{Context, Result};
use pocket_kernel::{ce_hive, ce_hive::Hive, KernelState};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
};

pub struct WindowsCeImage {
    pub filesystem: PathBuf,
    pub(crate) windows: PathBuf,
    pub version: (u32, u32, u32),
    pub ordinals: std::sync::Arc<HashMap<String, HashMap<u16, String>>>,
    pub(crate) rom_data_start: Option<u32>,
    hives: Vec<Hive>,
    fonts: Vec<(PathBuf, Vec<pocket_kernel::text::InstalledFont>, usize)>,
}
const MAX_METADATA: u64 = 64 * 1024 * 1024;

fn read(path: &Path) -> Result<Vec<u8>> {
    read_limited(path, MAX_METADATA)
}

pub(super) fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let limit = limit.min(MAX_METADATA);
    let mut bytes = Vec::new();
    if file.metadata()?.len() <= limit {
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 <= limit {
            return Ok(bytes);
        }
    }
    anyhow::bail!("CE metadata exceeds {limit} bytes: {}", path.display())
}

fn load_font(
    path: &Path,
    remaining: usize,
) -> Result<(Vec<pocket_kernel::text::InstalledFont>, usize)> {
    let bytes = read_limited(path, remaining.min(8 * 1024 * 1024) as u64)?;
    let len = bytes.len();
    let faces = pocket_kernel::text::parse_resources(bytes).context("invalid font")?;
    let size = len
        .checked_mul(faces.len())
        .filter(|size| *size <= remaining)
        .context("font collection exceeds remaining budget")?;
    Ok((faces, size))
}

/// Resolve existing ancestors before creating a directory. In particular a
/// missing leaf below a Windows junction must not bypass the image boundary.
fn resolve_pending_path(path: &Path) -> Result<PathBuf> {
    let mut ancestor = std::path::absolute(path)?;
    let mut missing = Vec::new();
    loop {
        match ancestor.canonicalize() {
            Ok(mut resolved) => {
                for component in missing.into_iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A dangling link is still an existing path, not a directory
                // which this launcher may replace or descend through.
                anyhow::ensure!(
                    ancestor.symlink_metadata().is_err(),
                    "Cannot resolve {}",
                    ancestor.display()
                );
                missing.push(
                    ancestor
                        .file_name()
                        .context("path has no existing ancestor")?
                        .to_os_string(),
                );
                anyhow::ensure!(ancestor.pop(), "path has no existing ancestor");
            }
            Err(error) => {
                return Err(error).with_context(|| format!("resolving {}", ancestor.display()))
            }
        }
    }
}

fn path_contains(parent: &Path, child: &Path) -> bool {
    #[cfg(windows)]
    fn key(path: &Path) -> String {
        let text = path.to_string_lossy().replace('/', "\\");
        let text = if let Some(unc) = text.strip_prefix("\\\\?\\UNC\\") {
            format!("\\\\{unc}")
        } else {
            text.strip_prefix("\\\\?\\").unwrap_or(&text).to_owned()
        };
        text.trim_end_matches('\\').to_lowercase()
    }
    #[cfg(windows)]
    {
        let parent = key(parent);
        let child = key(child);
        child == parent || child.starts_with(&format!("{parent}\\"))
    }
    #[cfg(not(windows))]
    {
        child.starts_with(parent)
    }
}

fn prepare_device_directory(image: Option<&Path>, data: &Path) -> Result<PathBuf> {
    let data = resolve_pending_path(data)?;
    let filesystem = resolve_pending_path(&data.join("fs"))?;
    let directories: Vec<_> = ["Windows", "Temp", "My Documents", "Program Files"]
        .into_iter()
        .map(|name| resolve_pending_path(&filesystem.join(name)))
        .collect::<Result<_>>()?;
    let registry = resolve_pending_path(&data.join("registry.json"))?;
    anyhow::ensure!(
        path_contains(&data, &filesystem) && path_contains(&data, &registry),
        "CE device data escapes its selected folder"
    );
    for directory in &directories {
        anyhow::ensure!(
            path_contains(&filesystem, directory),
            "CE writable directory escapes the device filesystem"
        );
    }
    if let Some(image) = image {
        let image = image.canonicalize()?;
        for path in [&data, &filesystem, &registry]
            .into_iter()
            .chain(directories.iter())
        {
            anyhow::ensure!(
                !path_contains(&image, path),
                "CE writable data must be outside the original image: {}",
                path.display()
            );
        }
        anyhow::ensure!(
            !path_contains(&filesystem, &image),
            "CE writable filesystem must not contain the original image"
        );
    }
    // Validate the complete layout first. No rejected configuration should
    // leave newly created directories in the supplied CE image.
    std::fs::create_dir_all(&data)?;
    for directory in directories {
        std::fs::create_dir_all(directory)?;
    }
    Ok(data)
}

/// Keep the ROM writable section range outside both the arena and the
/// thread stacks. The module loader can then map each section on demand
/// without reserving or charging guest RAM for unused DLLs.
pub fn rom_data_start_in(path: &Path, legacy_slot: bool) -> Option<u32> {
    let bytes = read(path).ok()?;
    let mut image = pocket_pe::load_bytes(&bytes).ok()?;
    if pocket_pe::runtime_module_has_relocations(&image, &bytes).ok()? {
        return None;
    }
    let rom_metadata = image
        .sections
        .iter()
        .any(|section| section.name == ".cerom" && section.data.starts_with(b"CER1"));
    // A fixed DLL with ROM metadata can occupy this slot even on CE 4 and
    // later. Treating it as ordinary application code leaves the range free
    // for thread stacks, which can prevent the DLL from loading later.
    if image.image_base < 0x0200_0000 && !legacy_slot && !rom_metadata {
        return None;
    }
    if rom_metadata {
        let base = image.image_base;
        pocket_pe::prepare_runtime_module(&mut image, &bytes, base).ok()?;
    }
    image
        .section_mappings_at(image.image_base, true)
        .ok()?
        .into_iter()
        .filter(|&(base, size)| base < 0x0200_0000 && size != 0)
        .map(|(base, _)| base)
        .min()
}

impl WindowsCeImage {
    pub fn load(filesystem: &Path, version: (u32, u32, u32)) -> Result<Self> {
        anyhow::ensure!(
            pocket_kernel::ce_services::ApiSetAbi::for_image_version(version).is_some(),
            "Choose a Windows CE 2.11, 3, 4, 5 or 6 profile"
        );
        let filesystem = filesystem.canonicalize()?;
        let mut windows = std::fs::read_dir(&filesystem)?
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .filter(|entry| entry.file_name().eq_ignore_ascii_case("Windows"));
        let windows_dir = windows.next().context("Image has no Windows directory")?;
        anyhow::ensure!(
            windows.next().is_none(),
            "Image has ambiguous Windows directories"
        );
        let windows = windows_dir.path();
        anyhow::ensure!(
            pocket_cab::plain_path_below(&filesystem, &windows, true),
            "CE Windows directory cannot be a link"
        );
        let mut entries = std::fs::read_dir(&windows)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name().to_ascii_lowercase());
        let mut ordinals = HashMap::new();
        let mut rom_data_start = None;
        let mut fonts = Vec::new();
        let mut font_bytes = 0usize;
        let mut font_limit_reported = false;
        for entry in &entries {
            anyhow::ensure!(
                pocket_cab::plain_path_below(
                    &filesystem,
                    &entry.path(),
                    entry.file_type()?.is_dir()
                ),
                "CE system files cannot be links"
            );
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let path = entry.path();
            if name.ends_with(".dll") {
                if let Some(start) =
                    rom_data_start_in(&path, pocket_kernel::ce_runtime::legacy_rom(version))
                {
                    rom_data_start = Some(rom_data_start.map_or(start, |old: u32| old.min(start)));
                }
            }
            if matches!(name.as_str(), "ws2.dll" | "btd.dll") {
                // Optional drivers must not prevent boot. Never fill gaps in a
                // shifted table with unrelated ordinals from another SDK.
                match read(&path)
                    .and_then(|bytes| pocket_pe::export_ordinals(&bytes).map_err(Into::into))
                {
                    Ok(names) => {
                        if !names.is_empty()
                            && !pocket_winceapi::ordinals::matches_bundled(&name, &names)
                        {
                            ordinals.insert(name, names);
                        }
                    }
                    Err(error) => log::warn!("Skipping CE exports {}: {error}", path.display()),
                }
            } else if [
                "coredll.dll",
                "commctrl.dll",
                "aygshell.dll",
                "commdlg.dll",
                "toolhelp.dll",
                "gx.dll",
                "ddraw.dll",
                "ole32.dll",
                "oleaut32.dll",
            ]
            .contains(&name.as_str())
            {
                let bytes = read(&path)?;
                let mut names = pocket_pe::export_ordinals(&bytes)
                    .with_context(|| format!("Reading CE exports: {}", path.display()))?;
                if name == "coredll.dll"
                    && matches!(
                        pocket_pe::file_machine(&bytes)?,
                        pocket_pe::machine::ARM | pocket_pe::machine::THUMB
                    )
                {
                    for (ordinal, name) in pocket_winceapi::ordinals::ARM_CE_FIBERS {
                        names.entry(ordinal).or_insert_with(|| name.into());
                    }
                }
                ordinals.insert(name, names);
            } else if name.ends_with(".ttf") {
                if fonts.len() >= 128 || font_bytes >= 32 * 1024 * 1024 {
                    if !font_limit_reported {
                        log::warn!("CE system font budget reached at {}", path.display());
                        font_limit_reported = true;
                    }
                    continue;
                }
                let remaining = 32 * 1024 * 1024 - font_bytes;
                match load_font(&path, remaining) {
                    Ok((faces, outlines)) => {
                        font_bytes += outlines;
                        fonts.push((PathBuf::from(format!("/windows/{name}")), faces, outlines));
                    }
                    Err(error) => log::warn!("Skipping CE font {}: {error}", path.display()),
                }
            }
        }
        anyhow::ensure!(
            ordinals.contains_key("coredll.dll"),
            "Image has no coredll.dll metadata"
        );
        let hives = ce_hive::image::load(&entries)?;
        Ok(Self {
            filesystem,
            windows,
            version,
            ordinals: std::sync::Arc::new(ordinals),
            rom_data_start,
            hives,
            fonts,
        })
    }
    pub fn configure_process(&self, state: &mut KernelState) -> Result<()> {
        state.ce_version = Some(self.version);
        state
            .object_handles
            .services
            .configure_api_set_abi(
                pocket_kernel::ce_services::ApiSetAbi::for_image_version(self.version)
                    .context("Unsupported CE image profile")?,
            )
            .map_err(|e| anyhow::anyhow!("Cannot configure CE ABI: {e}"))?;
        state.set_classic_windows(true);
        state.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
        state.device_settings.enabled = true;
        for (path, fonts, bytes) in &self.fonts {
            state.gdi.install_fonts(path.clone(), fonts.clone(), *bytes);
        }
        Ok(())
    }
    /// Root-only initialization. Children inherit the already-live registry/VFS.
    pub fn configure_device(&self, state: &mut KernelState, data: &Path) -> Result<()> {
        let data = prepare_device_directory(Some(&self.filesystem), data)?;
        let registry_path = data.join("registry.json");
        if !registry_path.exists() {
            ce_hive::image::seed(&mut state.registry, &self.hives)?;
        }
        state.cedb.path = Some(data.join("cedb-contacts.json"));
        state.registry.configure_persistence(&registry_path)?;
        self.complete_application_defaults(&mut state.registry)?;
        state.vfs.mount_read_only_filesystem("\\", &self.filesystem);
        state.vfs.mount_filesystem("\\", data.join("fs"));
        if pocket_kernel::ce_runtime::legacy_rom(self.version) {
            seed_legacy_programs(state, &data)?;
        }
        state.registry.flush()?;
        state.system_sounds.startup_pending = true;
        Ok(())
    }
}

/// Some legacy ROM exports leave their application shortcuts at the root of
/// Windows. Publish the installed shortcuts together in the private overlay.
fn seed_legacy_programs(state: &mut KernelState, data: &Path) -> Result<()> {
    use pocket_kernel::registry::RegistryValue;
    const WINDOWS: &str = r"\Windows";
    use pocket_kernel::ce_runtime::LEGACY_PROGRAMS as PROGRAMS;
    const DEFAULTS: &str = r"HKLM\Software\PocketHLE\ImageDefaults";
    const INITIALIZED: &str = "LegacyPrograms";

    if state.registry.value(DEFAULTS, INITIALIZED).is_some()
        || !state.legacy_programs_path().eq_ignore_ascii_case(PROGRAMS)
    {
        return Ok(());
    }
    match state.vfs.attributes(PROGRAMS) {
        Ok(_) => return Ok(()),
        Err(2 | 3) => (),
        Err(code) => anyhow::bail!("Cannot check CE Programs folder (error {code})"),
    }
    let entries = state
        .vfs
        .list_dir(WINDOWS)
        .context("Listing CE system files")?;
    let mut shortcuts = Vec::new();
    for (name, _, directory) in entries {
        if directory || !has_extension(&name, "lnk") {
            continue;
        }
        let source = format!(r"{WINDOWS}\{name}");
        if pocket_winceapi::resolve_ce_shortcut(state, &source).is_some_and(|target| {
            has_extension(&target, "exe")
                && state
                    .vfs
                    .attributes(&target)
                    .is_ok_and(|flags| flags & 0x10 == 0)
        }) {
            shortcuts.push((name, source));
        }
    }
    if shortcuts.is_empty() {
        return Ok(());
    }
    let stage = tempfile::Builder::new()
        .prefix(".pockethle-programs-")
        .tempdir_in(data.join("fs").join("Windows"))
        .context("Preparing CE Programs folder")?;
    let name = stage
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid CE Programs staging path")?;
    let staging = format!(r"{WINDOWS}\{name}");
    for (name, source) in shortcuts {
        // Seed the shortcut contents only. CopyFile would bind timestamp
        // overrides to the temporary path, breaking first-boot snapshots.
        state
            .vfs
            .read_file_bytes(&source, 32 * 1024)
            .and_then(|bytes| {
                state
                    .vfs
                    .write_file_atomic(&format!(r"{staging}\{name}"), &bytes, true)
            })
            .map_err(|code| anyhow::anyhow!("Copying CE shortcut {source} (error {code})"))?;
    }
    match state.vfs.rename(&staging, PROGRAMS) {
        Ok(()) | Err(183) => (),
        Err(code) => anyhow::bail!("Publishing CE Programs folder (error {code})"),
    }
    anyhow::ensure!(
        state
            .registry
            .set_value(DEFAULTS, INITIALIZED, RegistryValue::Dword(1)),
        "CE Programs initialization marker allocation failed"
    );
    Ok(())
}

fn has_extension(path: &str, extension: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(extension))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> KernelState {
        let mut cpu = pocket_cpu::stub::StubCpu::new();
        let loaded = pocket_pe::LoadedImage {
            source_path: "control-fixture.exe".into(),
            machine: pocket_pe::machine::ARM,
            ce_entry_thumb: None,
            subsystem: pocket_pe::subsystem::WINDOWS_CE_GUI,
            subsystem_version: (4, 0),
            image_base: 0x10000,
            size_of_image: 0x2000,
            stack_reserve: 0x4000,
            entry_point: 0x1000,
            sections: vec![pocket_pe::LoadedSection {
                name: ".text".into(),
                virtual_address: 0x1000,
                virtual_size: 0x1000,
                characteristics: 0x60000020,
                data: 0xe12fff1eu32.to_le_bytes().to_vec(),
            }],
            imports: Vec::new(),
            exports: Default::default(),
            resources: Vec::new(),
            managed_runtime: None,
        };
        let dispatcher = pocket_winceapi::WinCeDispatcher::new();
        let process = pocket_kernel::Process::map_into(
            loaded,
            &mut cpu,
            &pocket_winceapi::resolve_ordinal,
            &dispatcher,
        )
        .unwrap();
        process.state
    }

    fn test_image(windows: PathBuf) -> WindowsCeImage {
        WindowsCeImage {
            filesystem: windows.parent().unwrap().to_owned(),
            windows,
            version: (6, 0, 0),
            ordinals: Default::default(),
            rom_data_start: None,
            hives: vec![],
            fonts: vec![],
        }
    }

    #[test]
    fn legacy_programs_respect_localization_and_existing_trees() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let windows = root.path().join("Windows");
        std::fs::create_dir_all(windows.join("Start Menu/Programs")).unwrap();
        std::fs::write(windows.join("Calc.exe"), []).unwrap();
        std::fs::write(windows.join("Calculator.lnk"), br"17#\Windows\calc.exe").unwrap();
        let mut state = state();
        state.vfs.mount_read_only_filesystem("\\", root.path());
        state.vfs.mount_filesystem("\\", data.path());
        assert_eq!(
            state.legacy_programs_path(),
            r"\Windows\Start Menu\Programs"
        );
        seed_legacy_programs(&mut state, data.path()).unwrap();
        assert!(state.vfs.attributes(r"\Windows\Programs").is_err());
        state.vfs.create_directory(r"\Windows\Programs").unwrap();
        assert_eq!(state.legacy_programs_path(), r"\Windows\Programs");
        state.registry.set_value(
            r"HKLM\System\Explorer\Shell Folders",
            "Programs",
            pocket_kernel::registry::RegistryValue::Sz(r"\Windows\Programmes".into()),
        );
        assert_eq!(state.legacy_programs_path(), r"\Windows\Programmes");
    }

    #[test]
    fn pocket_ie_follows_profile_once_and_blank_only_controls_start_page() {
        use pocket_kernel::registry::{Registry, RegistryValue};
        let root = tempfile::tempdir().unwrap();
        let windows = root.path().join("Windows");
        std::fs::create_dir(&windows).unwrap();
        for name in ["IEXPLORE.EXE", "asform.dll"] {
            std::fs::write(windows.join(name), []).unwrap();
        }
        let mut image = test_image(windows);
        let ce211 = (2, 11, 0);
        image.version = ce211;
        let home = r"HKCU\Software\Apps\PocketIE";
        let server = r"HKCR\CLSID\{698E3FCA-70C3-11D0-81E8-00A0C90AD20A}\InprocServer32";
        let mut incomplete = Registry::new();
        image
            .complete_application_defaults(&mut incomplete)
            .unwrap();
        assert!(incomplete.value(r"HKCR\.htm", "").is_none());
        std::fs::write(image.windows.join("WEBVIEW.DLL"), []).unwrap();
        let mut registry = Registry::new();
        image.version = (3, 0, 0);
        image.complete_application_defaults(&mut registry).unwrap();
        assert!(registry.value(server, "").is_none());
        image.version = ce211;
        image.complete_application_defaults(&mut registry).unwrap();
        assert_eq!(
            registry.value(server, ""),
            Some(RegistryValue::Sz("webview.dll".into()))
        );
        assert_eq!(
            registry.value(r"HKCR\.htm", ""),
            Some(RegistryValue::Sz("htmlfile".into()))
        );
        assert!(registry.value(home, "StartPage").is_none());
        assert!(registry.delete_value(server, ""));
        image.version = (3, 0, 0);
        image.complete_application_defaults(&mut registry).unwrap();
        image.version = ce211;
        assert!(!image.complete_application_defaults(&mut registry).unwrap());
        assert!(registry.value(server, "").is_none());

        std::fs::write(image.windows.join("BLANK.HTM"), []).unwrap();
        let mut custom = Registry::new();
        custom.set_value(
            home,
            "StartPage",
            RegistryValue::Sz("file:///windows/custom.htm".into()),
        );
        custom.set_value(server, "default", RegistryValue::Sz(String::new()));
        image.complete_application_defaults(&mut custom).unwrap();
        assert_eq!(
            custom.value(home, "StartPage"),
            Some(RegistryValue::Sz("file:///windows/custom.htm".into()))
        );
        assert!(custom.value(server, "").is_none());
        let mut old = Registry::new();
        image.complete_application_defaults(&mut old).unwrap();
        assert_eq!(
            old.value(home, "StartPage"),
            Some(RegistryValue::Sz("file:///windows/blank.htm".into()))
        );
        assert!(old.delete_value(r"HKLM\Software\PocketHLE\ImageDefaults", "PocketIE"));
        assert!(old.delete_value(home, "StartPage"));
        image.complete_application_defaults(&mut old).unwrap();
        assert!(old.value(home, "StartPage").is_none());
    }

    #[test]
    fn damaged_optional_drivers_do_not_block_image_loading() {
        let root = tempfile::tempdir().unwrap();
        let windows = root.path().join("Windows");
        std::fs::create_dir(&windows).unwrap();
        let pe = include_bytes!("../../pocket-winceapi/tests/data/gles-export-metadata.pe");
        std::fs::write(windows.join("coredll.dll"), pe).unwrap();
        std::fs::write(windows.join("Ws2.DLL"), b"broken").unwrap();
        std::fs::File::create(windows.join("btd.dll"))
            .unwrap()
            .set_len(MAX_METADATA + 1)
            .unwrap();
        let image = WindowsCeImage::load(root.path(), (6, 0, 0)).unwrap();
        assert_eq!(image.ordinals.len(), 1);
        assert!(image.ordinals.contains_key("coredll.dll"));
    }

    #[test]
    fn optional_metadata_is_bounded_and_does_not_block_other_defaults() {
        let root = tempfile::tempdir().unwrap();
        let windows = root.path().join("Windows");
        std::fs::create_dir(&windows).unwrap();
        let font = windows.join("font.ttf");
        std::fs::write(&font, b"broken").unwrap();
        assert!(load_font(&font, 32 * 1024 * 1024).is_err());
        let bytes = include_bytes!("../../pocket-kernel/assets/fonts/WineTahoma.ttf");
        std::fs::write(&font, bytes).unwrap();
        assert!(load_font(&font, bytes.len() - 1).is_err());
        assert_eq!(load_font(&font, bytes.len()).unwrap().1, bytes.len());
        std::fs::File::create(windows.join("huge.ocx"))
            .unwrap()
            .set_len(MAX_METADATA + 1)
            .unwrap();
        std::fs::create_dir(windows.join("folder.dll")).unwrap();
        std::fs::write(windows.join("pword.exe"), []).unwrap();
        let mut registry = pocket_kernel::registry::Registry::new();
        let image = test_image(windows);
        assert!(image.complete_application_defaults(&mut registry).unwrap());
        assert!(registry.value(r"HKCR\.pwd", "default").is_some());
        assert!(!image.complete_application_defaults(&mut registry).unwrap());
    }

    #[test]
    fn legacy_programs_seed_resolvable_rom_shortcuts_once() {
        let image = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let windows = image.path().join("Windows");
        std::fs::create_dir(&windows).unwrap();
        std::fs::write(windows.join("Calc.exe"), []).unwrap();
        std::fs::write(windows.join("Calculator.lnk"), br"17#\Windows\calc.exe").unwrap();
        std::fs::write(windows.join("Missing.lnk"), br"20#\Windows\missing.exe").unwrap();
        let data = prepare_device_directory(Some(image.path()), data.path()).unwrap();

        let mut state = state();
        state.vfs.mount_read_only_filesystem("\\", image.path());
        state.vfs.mount_filesystem("\\", data.join("fs"));
        seed_legacy_programs(&mut state, &data).unwrap();
        let programs = r"\Windows\Programs";
        assert_eq!(state.legacy_programs_path(), programs);
        let calculator = r"\Windows\Programs\Calculator.lnk";
        assert_eq!(
            state.vfs.read_file_bytes(calculator, 1024).unwrap(),
            br"17#\Windows\calc.exe"
        );
        assert!(state
            .vfs
            .attributes(r"\Windows\Programs\Missing.lnk")
            .is_err());
        assert!(!windows.join("Programs").exists());
        // A first-boot checkpoint must not refer to the renamed staging directory.
        let saved = state.capture_snapshot().unwrap();
        saved.restore(&mut state).unwrap();
        state.vfs.delete(calculator).unwrap();
        state.vfs.remove_directory(programs).unwrap();
        seed_legacy_programs(&mut state, &data).unwrap();
        assert!(state.vfs.attributes(programs).is_err());
    }

    #[test]
    fn navigation_title_covers_the_desktop_and_releases_its_layer_when_hidden() {
        use crate::ce_desktop::{Desktop, ProcessFrame};
        let mut root = state();
        root.set_classic_windows(true);
        let hwnd = 0xdead0001;
        let (w, h) = (
            root.framebuffer.width as i32,
            root.framebuffer.height as i32,
        );
        root.window_rects.insert(hwnd, (0, 0, w, h));
        root.window_styles.insert(hwnd, (0x10000000, 0));
        root.window_visibility.insert(hwnd, true);
        root.shell_registration.desktop = Some(hwnd);
        root.framebuffer.fill(0x001f);
        let root_frame = ProcessFrame::capture(&mut root).unwrap();
        let desktop_pixel = root_frame.rgba[..4].to_vec();
        let mut child = state();
        child.set_classic_windows(true);
        child.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
        let top = pocket_kernel::shell_menu::HEIGHT;
        child.window_rects.insert(hwnd, (0, top, w, h - top));
        child.window_styles.insert(hwnd, (0x12800000, 0));
        child.window_visibility.insert(hwnd, true);
        child.window_titles.insert(hwnd, "Document".into());
        child.active_window = hwnd;
        child.framebuffer.fill(0x07e0);
        child.composite_controls();
        let guest_pixels = child.framebuffer.resident_cpu().unwrap().pixels.clone();
        let child_frame = ProcessFrame::capture(&mut child).unwrap();
        let title_pixel = child_frame.rgba[..4].to_vec();
        assert_ne!(title_pixel, desktop_pixel);
        assert_ne!(
            title_pixel,
            [0, 255, 0, 255],
            "title strip contains the game background"
        );
        assert_eq!(
            child.framebuffer.resident_cpu().unwrap().pixels,
            guest_pixels
        );
        let mut desktop = Desktop::default();
        desktop.publish(1, root_frame).unwrap();
        desktop.publish(2, child_frame).unwrap();
        desktop.activate(2);
        assert_eq!(&desktop.compose().unwrap().unwrap().rgba[..4], title_pixel);
        assert_eq!(
            desktop.queue(pocket_kernel::InputEvent::PointerDown { x: 10, y: 10 }, 2),
            2
        );
        child.gdi.shell_menus.taskbar_visibility =
            pocket_kernel::shell_menu::TaskbarVisibility::Hidden;
        desktop
            .publish(2, ProcessFrame::capture(&mut child).unwrap())
            .unwrap();
        assert_eq!(
            &desktop.compose().unwrap().unwrap().rgba[..4],
            desktop_pixel
        );
        desktop.remove(2, 1);
        assert_eq!(
            &desktop.compose().unwrap().unwrap().rgba[..4],
            desktop_pixel
        );
    }

    #[test]
    fn checkpoint_rejects_mismatched_ce_api_set_abi_before_serialization() {
        let mut kernel = state();
        kernel.ce_version = Some((6, 0, 0));
        assert!(matches!(kernel.capture_snapshot(),Err(error) if error.contains("API-set ABI")));
        kernel
            .object_handles
            .services
            .configure_api_set_abi(pocket_kernel::ce_services::ApiSetAbi::Ce6)
            .unwrap();
        assert!(kernel.capture_snapshot().is_ok());
    }

    #[test]
    fn private_devices_share_only_with_their_own_children() {
        use pocket_kernel::{registry::RegistryValue, vfs::Access};
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir(source.path().join("Windows")).unwrap();
        std::fs::write(source.path().join("Windows/source.dat"), b"original").unwrap();
        let image = WindowsCeImage {
            filesystem: source.path().canonicalize().unwrap(),
            windows: source.path().canonicalize().unwrap(),
            version: (6, 0, 0),
            ordinals: Default::default(),
            rom_data_start: None,
            hives: vec![Hive {
                keys: vec!["HKCU\\Private".into()],
                values: vec![(
                    "HKCU\\Private".into(),
                    "value".into(),
                    RegistryValue::Dword(1),
                )],
            }],
            fonts: vec![],
        };
        let devices = tempfile::tempdir().unwrap();
        let first_data = devices.path().join("first/saves");
        let second_data = devices.path().join("second/saves");
        let mut first = state();
        let mut second = state();
        image.configure_device(&mut first, &first_data).unwrap();
        image.configure_device(&mut second, &second_data).unwrap();
        let handle = first
            .vfs
            .open("\\Windows\\source.dat", Access::Write, false)
            .unwrap();
        assert_eq!(first.vfs.write(handle, b"modified"), Some(8));
        assert!(first.vfs.close(handle));
        assert!(first
            .registry
            .set_value("HKCU\\Private", "value", RegistryValue::Dword(42)));
        first.registry.flush().unwrap();
        assert_eq!(
            second.registry.value("HKCU\\Private", "value"),
            Some(RegistryValue::Dword(1))
        );
        assert_eq!(
            second
                .vfs
                .read_file_bytes("\\Windows\\source.dat", 32)
                .unwrap(),
            b"original"
        );
        assert_eq!(
            std::fs::read(source.path().join("Windows/source.dat")).unwrap(),
            b"original"
        );
        assert!(!second_data.join("fs/Windows/source.dat").exists());
        let mut child = pocket_kernel::vfs::Vfs::new();
        child.inherit_namespace(&first.vfs.namespace_snapshot());
        assert_eq!(
            child.read_file_bytes("\\Windows\\source.dat", 32).unwrap(),
            b"modified"
        );
        assert!(child.delete_file("\\Windows\\source.dat"));
        assert!(first
            .vfs
            .read_file_bytes("\\Windows\\source.dat", 32)
            .is_err());
        assert_eq!(
            second
                .vfs
                .read_file_bytes("\\Windows\\source.dat", 32)
                .unwrap(),
            b"original"
        );
        assert!(first
            .vfs
            .open("\\..\\second\\saves\\registry.json", Access::Read, false)
            .is_none());
        let mut reopened = state();
        image.configure_device(&mut reopened, &first_data).unwrap();
        assert_eq!(
            reopened.registry.value("HKCU\\Private", "value"),
            Some(RegistryValue::Dword(42))
        );
        assert!(reopened
            .vfs
            .read_file_bytes("\\Windows\\source.dat", 32)
            .is_err());
    }

    #[test]
    fn rejected_device_paths_do_not_create_directories_in_the_image() {
        let image = tempfile::tempdir().unwrap();
        let data = image.path().join("new/device");
        assert!(prepare_device_directory(Some(image.path()), &data).is_err());
        assert!(!image.path().join("new").exists());

        let container = tempfile::tempdir().unwrap();
        let filesystem = container.path().join("fs");
        std::fs::create_dir(&filesystem).unwrap();
        assert!(prepare_device_directory(Some(&filesystem), container.path()).is_err());
        assert!(!filesystem.join("Windows").exists());
    }

    #[cfg(windows)]
    #[test]
    fn missing_device_path_below_a_junction_is_checked_before_creation() {
        let image = tempfile::tempdir().unwrap();
        let links = tempfile::tempdir().unwrap();
        let junction = links.path().join("image-link");
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "New-Item -ItemType Junction -Path $env:POCKETHLE_TEST_LINK -Target $env:POCKETHLE_TEST_TARGET -ErrorAction Stop | Out-Null"])
            .env("POCKETHLE_TEST_LINK", &junction).env("POCKETHLE_TEST_TARGET", image.path())
            .output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rejected = prepare_device_directory(Some(image.path()), &junction.join("new/device"));
        std::fs::remove_dir(&junction).unwrap();
        assert!(rejected.is_err());
        assert!(!image.path().join("new").exists());
        assert!(path_contains(image.path(), &image.path().to_path_buf()));
    }
    #[cfg(unix)]
    #[test]
    fn linked_device_overlay_is_rejected_before_creating_image_directories() {
        let image = tempfile::tempdir().unwrap();
        let device = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(image.path(), device.path().join("fs")).unwrap();
        assert!(prepare_device_directory(Some(image.path()), device.path()).is_err());
        assert!(!image.path().join("Windows").exists());
        assert!(!device.path().join("registry.json").exists());
    }
    #[test]
    fn help_protocol_defaults_require_reader_components_and_preserve_private_choices() {
        use pocket_kernel::registry::{Registry, RegistryValue};
        let root = tempfile::tempdir().unwrap();
        let windows = root.path().join("Windows");
        std::fs::create_dir(&windows).unwrap();
        let image = test_image(windows);
        let key = r"HKCR\help";
        let marker = r"HKLM\Software\PocketHLE\ImageDefaults";
        for mask in 0..8 {
            for (index, name) in ["PEGHELP.EXE", "MSHTML.DLL", "SHDOCVW.DLL"]
                .into_iter()
                .enumerate()
            {
                let file = image.windows.join(name);
                if mask & (1 << index) != 0 {
                    std::fs::write(file, []).unwrap();
                } else if file.exists() {
                    std::fs::remove_file(file).unwrap();
                }
            }
            let mut registry = Registry::new();
            assert!(image.complete_application_defaults(&mut registry).unwrap());
            assert_eq!(registry.value(key, "ShellFolder").is_some(), mask == 7);
            assert_eq!(
                registry.value(r"HKCR\file", "ShellFolder").is_some(),
                mask & 6 == 6
            );
        }
        let expected = RegistryValue::Sz("{E7E4BC40-E76A-11CE-A9BB-00AA004AE837}".into());
        let mut registry = Registry::new();
        image.complete_application_defaults(&mut registry).unwrap();
        assert_eq!(registry.value(key, "ShellFolder"), Some(expected.clone()));
        assert!(registry.delete_value(key, "ShellFolder"));
        assert!(!image.complete_application_defaults(&mut registry).unwrap());
        assert!(registry.value(key, "ShellFolder").is_none());
        // An existing private profile receives this new defaults generation once.
        registry.delete_value(marker, "HelpProtocolAssociation");
        assert!(image.complete_application_defaults(&mut registry).unwrap());
        assert_eq!(registry.value(key, "ShellFolder"), Some(expected));
        for custom in [
            RegistryValue::Sz("User.DocumentHost".into()),
            RegistryValue::Sz(String::new()),
            RegistryValue::Dword(0),
        ] {
            let mut registry = Registry::new();
            registry.set_value(key, "ShellFolder", custom.clone());
            image.complete_application_defaults(&mut registry).unwrap();
            assert_eq!(registry.value(key, "ShellFolder"), Some(custom));
            assert_eq!(
                registry.value(r"HKCR\file", "ShellFolder"),
                Some(RegistryValue::Sz(
                    "{E7E4BC40-E76A-11CE-A9BB-00AA004AE837}".into()
                ))
            );
            assert!(registry.value(r"HKCR\http", "ShellFolder").is_none());
        }
        for custom in [
            RegistryValue::Sz(String::new()),
            RegistryValue::Sz("Custom.FileHost".into()),
            RegistryValue::Dword(0),
        ] {
            let mut registry = Registry::new();
            registry.set_value(r"HKCR\file", "ShellFolder", custom.clone());
            image.complete_application_defaults(&mut registry).unwrap();
            assert_eq!(registry.value(r"HKCR\file", "ShellFolder"), Some(custom));
            registry.delete_value(r"HKCR\file", "ShellFolder");
            assert!(!image.complete_application_defaults(&mut registry).unwrap());
            assert!(registry.value(r"HKCR\file", "ShellFolder").is_none());
        }
        assert_eq!(std::fs::read_dir(&image.windows).unwrap().count(), 3);
    }

    #[test]
    fn web_protocol_defaults_upgrade_existing_profiles_and_respect_private_associations() {
        use pocket_kernel::registry::{Registry, RegistryValue};
        let root = tempfile::tempdir().unwrap();
        let windows = root.path().join("Windows");
        std::fs::create_dir(&windows).unwrap();
        for dll in ["MSHTML.DLL", "SHDOCVW.DLL", "URLMON.DLL"] {
            std::fs::write(windows.join(dll), []).unwrap();
        }
        let image = test_image(windows);
        let marker = r"HKLM\Software\PocketHLE\ImageDefaults";
        let expected = RegistryValue::Sz("{E7E4BC40-E76A-11CE-A9BB-00AA004AE837}".into());
        let custom = RegistryValue::Sz(String::new());
        let mut registry = Registry::new();
        image.complete_application_defaults(&mut registry).unwrap();
        assert_eq!(
            registry.value(r"HKCR\http", "ShellFolder"),
            Some(expected.clone())
        );
        assert_eq!(
            registry.value(r"HKCR\https", "ShellFolder"),
            Some(expected.clone())
        );
        assert!(registry.set_value(r"HKCR\http", "ShellFolder", custom.clone()));
        assert!(registry.delete_value(r"HKCR\https", "ShellFolder"));
        assert!(registry.delete_value(marker, "WebProtocolAssociations"));
        assert!(image.complete_application_defaults(&mut registry).unwrap());
        assert_eq!(registry.value(r"HKCR\http", "ShellFolder"), Some(custom));
        assert_eq!(registry.value(r"HKCR\https", "ShellFolder"), Some(expected));
        assert!(registry.delete_value(r"HKCR\https", "ShellFolder"));
        assert!(!image.complete_application_defaults(&mut registry).unwrap());
        assert!(registry.value(r"HKCR\https", "ShellFolder").is_none());
    }

    #[test]
    fn application_defaults_are_private_case_insensitive_and_never_resurrect_user_deletions() {
        use pocket_kernel::registry::{Registry, RegistryValue};
        let root = tempfile::tempdir().unwrap();
        let windows = root.path().join("Windows");
        std::fs::create_dir(&windows).unwrap();
        std::fs::write(windows.join("PWORD.EXE"), []).unwrap();
        std::fs::write(windows.join("MSHTML.DLL"), []).unwrap();
        let image = test_image(windows);
        let key = r"HKLM\Software\Microsoft\Pocket Word\Directories";
        let mut a = Registry::new();
        let b = Registry::new();
        a.set_value(key, "Templates", RegistryValue::Sz(r"\My Documents".into()));
        assert!(image.complete_application_defaults(&mut a).unwrap());
        assert_eq!(
            a.value(key, "Templates"),
            Some(RegistryValue::Sz(r"\My Documents".into()))
        );
        assert!(b.value(key, "Templates").is_none());
        assert!(a.delete_value(key, "Templates"));
        assert!(!image.complete_application_defaults(&mut a).unwrap());
        assert!(a.value(key, "Templates").is_none());
        // A separate fresh device is independently seeded.
        let mut c = Registry::new();
        image.complete_application_defaults(&mut c).unwrap();
        assert_eq!(
            c.value(key, "Templates"),
            Some(RegistryValue::Sz(r"\Windows".into()))
        );
        assert!(c
            .value(
                r"HKCR\CLSID\{25336920-03F9-11CF-8FD0-00AA00686F13}\InprocServer32",
                "default"
            )
            .is_some());
        let extension = r"HKCR\.pwd";
        let command = r"HKCR\PocketHLE.WordPad\shell\open\command";
        assert_eq!(
            c.value(extension, "default"),
            Some(RegistryValue::Sz("PocketHLE.WordPad".into()))
        );
        assert_eq!(
            c.value(command, "default"),
            Some(RegistryValue::Sz(r#""\Windows\pword.exe" "%1""#.into()))
        );
        assert!(b.value(extension, "default").is_none());
        c.delete_value(extension, "default");
        c.delete_value(command, "default");
        assert!(!image.complete_application_defaults(&mut c).unwrap());
        assert!(c.value(extension, "default").is_none());
        assert!(c.value(command, "default").is_none());
        let mut custom = Registry::new();
        custom.set_value(extension, "", RegistryValue::Sz("User.Editor".into()));
        image.complete_application_defaults(&mut custom).unwrap();
        assert_eq!(
            custom.value(extension, ""),
            Some(RegistryValue::Sz("User.Editor".into()))
        );
        assert!(custom.value(command, "default").is_none());
        // Upgrading an existing private device adds the new defaults once.
        a.delete_value(
            r"HKLM\Software\PocketHLE\ImageDefaults",
            "WordPadAssociation",
        );
        a.delete_value(extension, "default");
        assert!(image.complete_application_defaults(&mut a).unwrap());
        assert!(a.value(extension, "default").is_some());

        let language = r"HKCR\CLSID\{275C23E2-3747-11D0-9FEA-00AA003F8646}\InprocServer32";
        assert!(a.value(language, "default").is_none());
        std::fs::write(image.windows.join("MLANG.DLL"), []).unwrap();
        a.delete_value(
            r"HKLM\Software\PocketHLE\ImageDefaults",
            "LanguageComClasses",
        );
        assert!(image.complete_application_defaults(&mut a).unwrap());
        assert_eq!(
            a.value(language, "default"),
            Some(RegistryValue::Sz("mlang.dll".into()))
        );
        assert!(a.delete_value(language, "default"));
        assert!(!image.complete_application_defaults(&mut a).unwrap());
        assert!(a.value(language, "default").is_none());

        std::fs::remove_file(image.windows.join("PWORD.EXE")).unwrap();
        let mut absent = Registry::new();
        image.complete_application_defaults(&mut absent).unwrap();
        assert!(absent.value(extension, "default").is_none());
    }
}
