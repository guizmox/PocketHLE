//! Shared executable metadata for desktop and Android information screens.

use crate::{is_gizmondo_game, windows_ce::PocketPcVersion, GameEntry};

#[derive(Default, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GameAnalysis {
    pub platform: String,
    pub title_id: Option<String>,
    pub identity: Vec<(String, String)>,
    pub executable: Vec<(String, String)>,
    pub graphics: Vec<(String, String)>,
    pub hardware: Vec<(String, String)>,
    pub game_data: Vec<(String, String)>,
    pub languages: Vec<(String, String)>,
    pub evidence: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<(String, String)>,
}

/// Best-effort graphics label from the selected executable and its referenced
/// local DLLs. This describes API evidence, not a live renderer.
pub fn detect_graphics_api(path: &std::path::Path) -> Option<&'static str> {
    detect_from_modules(path, false, read_graphics_module)
}

#[derive(Clone)]
pub(super) struct ModuleGraphics {
    pub(super) native_arm: bool,
    ce_target: Option<(u16, u16)>,
    options: GraphicsOptions,
    label: Option<&'static str>,
    dependencies: std::collections::BTreeSet<String>,
    /// Display selected by an automatic screen setting.
    automatic_screen: crate::ScreenPref,
    pub(super) imported_gles: Option<String>,
}

/// Independent capabilities: a game's highest-priority label can hide a second API.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct GraphicsOptions {
    pub gles: bool,
    pub gapi: bool,
}

pub(crate) fn graphics_options(path: &std::path::Path) -> GraphicsOptions {
    let mut cache = graphics_cache();
    let mut options = GraphicsOptions::default();
    detect_from_modules(path, true, |module| {
        let found = cache.get(module, read_graphics_module)?;
        options.gles |= found.options.gles;
        options.gapi |= found.options.gapi;
        Some(found)
    });
    options
}

const GLES_2: &str = "OpenGL ES 2.0 CM";
const GLES_CM: &str = "OpenGL ES 1.1 CM";
const GLES_LEGACY_CM: &str = "OpenGL ES CM";
const GLES_CL: &str = "OpenGL ES 1.0 CL";
const GLES_V1_CL: &str = "OpenGL ES 1.1 CL";
const GLES_GENERIC: &str = "OpenGL ES";

fn gles_driver_label(dll: &str) -> Option<&'static str> {
    match dll {
        "libglesv2.dll" => Some(GLES_2),
        "libgles_cm.dll" => Some(GLES_LEGACY_CM),
        "libglesv1_cm.dll" => Some(GLES_CM),
        "libgles_cl.dll" => Some(GLES_CL),
        "libglesv1_cl.dll" => Some(GLES_V1_CL),
        "gles.dll" | "libgles.dll" => Some(GLES_GENERIC),
        _ => None,
    }
}

const GRAPHICS_PRIORITY: &[&str] = &[
    GLES_2,
    GLES_CM,
    GLES_V1_CL,
    GLES_CL,
    GLES_LEGACY_CM,
    GLES_GENERIC,
    "Direct3D Mobile",
    "DirectDraw",
    "GAPI",
    "GapiDraw",
    "SDL",
    "GDI",
    "System.Drawing",
];

fn read_graphics_module(path: &std::path::Path) -> Option<ModuleGraphics> {
    let bytes = std::fs::read(path).ok()?;
    let image = pocket_pe::file_metadata(&bytes).ok()?;
    let managed = pocket_netcf::graphics_api(&bytes);
    let mut imports = image.imports;
    // Use the same bundled COREDLL ordinal maps as the runtime, not game names.
    static ARM: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    static MIPS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    let arm = ARM.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../pocket-winceapi/data/coredll-ordinals.json"
        ))
        .expect("bundled ordinals")
    });
    let mips = MIPS.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../pocket-winceapi/data/coredll-mips-ordinals.json"
        ))
        .expect("bundled MIPS ordinals")
    });
    for import in &mut imports {
        if import.dll.eq_ignore_ascii_case("coredll.dll") {
            if let pocket_pe::ImportBinding::Ordinal(ordinal) = import.binding {
                let key = ordinal.to_string();
                let name = if matches!(
                    image.machine,
                    pocket_pe::machine::MIPS_R3000 | pocket_pe::machine::MIPS_R4000
                ) {
                    mips["ordinals"][&key]
                        .as_str()
                        .or_else(|| arm["ordinals"][&key].as_str())
                } else {
                    arm["ordinals"][&key].as_str()
                };
                if let Some(name) = name {
                    import.binding = pocket_pe::ImportBinding::Name(name.into());
                }
            }
        }
    }
    let dynamic = imports.iter().any(|i| matches!(&i.binding, pocket_pe::ImportBinding::Name(name) if matches!(name.to_ascii_lowercase().as_str(), "loadlibraryw" | "loadlibrarya" | "loadlibraryexw" | "loadlibraryexa" | "getprocaddressw" | "getprocaddressa" | "getprocaddress")));
    let strings = if dynamic {
        binary_strings(&bytes)
    } else {
        Vec::new()
    };
    let imported_gles = imports
        .iter()
        .map(|i| i.dll.to_ascii_lowercase())
        .find(|dll| crate::EMULATED_GLES_DRIVERS.contains(&dll.as_str()));
    let mut dependencies: std::collections::BTreeSet<_> = imports
        .iter()
        .filter_map(|import| dll_basename(&import.dll))
        .collect();
    if imports.iter().any(|import| {
        matches!(
            &import.binding, pocket_pe::ImportBinding::Name(name)
                if matches!(name.to_ascii_lowercase().as_str(),
                    "loadlibraryw" | "loadlibrarya" | "loadlibraryexw" | "loadlibraryexa")
        )
    }) {
        dependencies.extend(strings.iter().filter_map(|name| dll_basename(name)));
    }
    let mut options = GraphicsOptions::default();
    let label = graphics_api_from_evidence(&imports, &strings, &mut options);
    let label = GRAPHICS_PRIORITY.iter().copied().find(|candidate| {
        Some(*candidate) == label
            || dependencies
                .iter()
                .any(|dll| gles_driver_label(dll) == Some(*candidate))
    });
    options.gles |= label.is_some_and(|api| api.starts_with(GLES_GENERIC));
    let label = managed.or(label);
    Some(ModuleGraphics {
        native_arm: image.native_arm,
        ce_target: image.ce_target,
        options,
        automatic_screen: crate::ScreenPref::automatic(
            image.high_resolution_aware,
            image.likely_wvga,
        ),
        imported_gles,
        label,
        dependencies,
    })
}

fn dll_basename(name: &str) -> Option<String> {
    let name = name.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let stem = name.strip_suffix(".dll")?;
    if stem.is_empty()
        || stem.len() > 128
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b' ' | b'$'))
    {
        return None;
    }
    Some(name)
}

fn detect_from_modules(
    path: &std::path::Path,
    include_secondary: bool,
    mut inspect: impl FnMut(&std::path::Path) -> Option<ModuleGraphics>,
) -> Option<&'static str> {
    let main = inspect(path)?;
    if (!include_secondary
        && main
            .label
            .is_some_and(|label| label != "GDI" && label != GLES_GENERIC))
        || main.dependencies.is_empty()
    {
        return main.label;
    }
    let Some(files) = path.parent().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return main.label;
    };
    // Cabinets may add $-separated suffixes to installed DLL filenames.
    // Prefer the exact filename and skip ambiguous aliases.
    let files: Vec<_> = files
        .flatten()
        .filter_map(|entry| {
            let name = dll_basename(entry.file_name().to_str()?)?;
            entry
                .file_type()
                .ok()?
                .is_file()
                .then(|| (name, entry.path()))
        })
        .collect();
    let mut labels = std::collections::HashSet::new();
    labels.extend(main.label);
    for dependency in main.dependencies {
        let mut exact = files.iter().filter(|(name, _)| *name == dependency);
        let candidate = if let Some(candidate) = exact.next() {
            exact.next().is_none().then_some(candidate)
        } else {
            let stem = dependency.trim_end_matches(".dll");
            let mut aliases = files.iter().filter(|(name, _)| {
                name.split_once('$')
                    .is_some_and(|(prefix, _)| prefix == stem)
            });
            let first = aliases.next();
            first.filter(|_| aliases.next().is_none())
        };
        if let Some((_, candidate)) = candidate {
            labels.extend(inspect(candidate).and_then(|module| module.label));
        }
    }
    GRAPHICS_PRIORITY
        .iter()
        .copied()
        .find(|label| labels.contains(label))
}

/// Process-local cache for catalogue refreshes. File metadata, not game names,
/// invalidates both known and unknown API results after executable replacement.
#[derive(Default)]
struct FileCache<T> {
    entries: std::collections::HashMap<std::path::PathBuf, (u64, std::time::SystemTime, T)>,
}
impl<T: Clone> FileCache<T> {
    fn get(&mut self, path: &std::path::Path, detect: impl FnOnce(&std::path::Path) -> T) -> T {
        let stamp = std::fs::metadata(path)
            .ok()
            .and_then(|m| m.modified().ok().map(|t| (m.len(), t)));
        let Some((len, modified)) = stamp else {
            self.entries.remove(path);
            return detect(path);
        };
        if let Some((old_len, old_time, label)) = self.entries.get(path) {
            if *old_len == len && *old_time == modified {
                return label.clone();
            }
        }
        let label = detect(path);
        self.entries
            .insert(path.to_path_buf(), (len, modified, label.clone()));
        label
    }
}
fn graphics_cache() -> std::sync::MutexGuard<'static, FileCache<Option<ModuleGraphics>>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<FileCache<Option<ModuleGraphics>>>> =
        std::sync::OnceLock::new();
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn cached_module(path: &std::path::Path) -> Option<ModuleGraphics> {
    graphics_cache().get(path, read_graphics_module)
}

pub(crate) fn default_screen_size_cached(path: &std::path::Path) -> (u32, u32) {
    cached_module(path)
        .map_or(crate::ScreenPref::Portrait, |m| m.automatic_screen)
        .size()
}
pub fn detect_graphics_api_cached(path: &std::path::Path) -> Option<&'static str> {
    let mut cache = graphics_cache();
    detect_from_modules(path, false, |module| {
        cache.get(module, read_graphics_module)
    })
}

/// Catalogue identity is resolved once; ordinary Pocket PC cards do not need
/// a second recursive search for a Gizmondo serial that will never be displayed.
pub fn game_card_identity(game: &GameEntry, root: &std::path::Path) -> (bool, Option<String>) {
    let gizmondo = is_gizmondo_game(game, root);
    (
        gizmondo,
        gizmondo
            .then(|| game_gizmondo_title_id(game, root))
            .flatten(),
    )
}

/// A directory stamp detects added/removed manifests. Each file has its own
/// stamp so edits in place also invalidate the parsed bounds.
fn installed_bounds(root: &std::path::Path) -> pocket_cab::OsBounds {
    #[derive(Default)]
    struct Cache {
        paths: FileCache<[Option<std::path::PathBuf>; 2]>,
        bounds: FileCache<pocket_cab::OsBounds>,
    }
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Cache>> = std::sync::OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let paths = cache.paths.get(root, pocket_cab::installed_manifests);
    for path in paths.into_iter().flatten() {
        let bounds = cache
            .bounds
            .get(&path, |p| pocket_cab::manifest_os_bounds(root, p));
        if bounds != [None, None] {
            return bounds;
        }
    }
    [None, None]
}

/// A CAB can raise a recognized native target, never identify a managed stub
/// or silently select an OS outside a contradictory installation range.
fn detected_version(
    target: (u16, u16),
    [min, max]: pocket_cab::OsBounds,
) -> Option<(PocketPcVersion, bool)> {
    let pe = PocketPcVersion::from_target(target)?;
    if let Some(min) = min.filter(|&v| v > target && max.is_none_or(|limit| v <= limit)) {
        if let Some(version) = PocketPcVersion::from_target(min) {
            return Some((version, true));
        }
    }
    Some((pe, false))
}

/// Shared by device setup and snapshot checks. Only Automatic consults the launch EXE.
/// None preserves the kernel default, including for unknown or managed targets.
pub fn pocketpc_version(
    game: &GameEntry,
    root: &std::path::Path,
    gizmondo: bool,
) -> Option<(u32, u32, u32)> {
    if gizmondo || game.is_windows_ce() {
        return None;
    }
    let choice = game.settings.pocketpc_version?;
    if choice != PocketPcVersion::Automatic {
        return choice.fixed_version();
    }
    // Launch variant selection can itself consult the graphics cache.
    let path = game.launch_path(root);
    let target = cached_module(&path)?.ce_target?;
    detected_version(target, installed_bounds(&game.extracted_dir(root)))?
        .0
        .fixed_version()
}

#[derive(Clone, Copy)]
pub struct CardDisplay {
    pub size: (u32, u32),
    pub graphics_api: Option<&'static str>,
    pub target: Option<&'static str>,
}

/// Both frontends use the actual launch variant once for the card caption.
/// Changing the selected EXE, adding/removing a sibling, or replacing a local
/// graphics DLL still uses the existing detection and metadata invalidation.
pub fn game_card_display(game: &GameEntry, root: &std::path::Path, gizmondo: bool) -> CardDisplay {
    let path = game.launch_path(root);
    let mut cache = graphics_cache();
    let mut target = None;
    let mut automatic = crate::ScreenPref::Portrait;
    let api = detect_from_modules(&path, false, |module| {
        let info = cache.get(module, read_graphics_module)?;
        if module == path {
            automatic = info.automatic_screen;
            target = info.ce_target;
        }
        Some(info)
    });
    drop(cache);
    let target = if gizmondo {
        None
    } else if game.is_windows_ce() {
        Some(
            game.settings
                .windows_ce
                .map_or("WinCE", |profile| profile.badge()),
        )
    } else {
        target
            .and_then(|pe| detected_version(pe, installed_bounds(&game.extracted_dir(root))))
            .map(|(version, minimum)| version.badge(minimum))
    };
    let size = if gizmondo {
        (320, 240)
    } else if game.settings.screen == crate::ScreenPref::Portrait {
        automatic.size()
    } else {
        game.settings.screen.size()
    };
    let graphics_api = match api {
        Some(GLES_LEGACY_CM) if gizmondo => Some("OpenGL ES 1.0 CM"),
        api => api,
    };
    CardDisplay {
        size,
        graphics_api,
        target,
    }
}

pub fn game_graphics_api(game: &GameEntry, root: &std::path::Path) -> Option<&'static str> {
    // The original Gizmondo NVIDIA driver reports ES-CM 1.0 via GL_VERSION.
    match detect_graphics_api_cached(&game.launch_path(root))? {
        GLES_LEGACY_CM if crate::is_gizmondo_game(game, root) => Some("OpenGL ES 1.0 CM"),
        label => Some(label),
    }
}

fn graphics_api_from_evidence(
    imports: &[pocket_pe::ImportSymbol],
    strings: &[String],
    options: &mut GraphicsOptions,
) -> Option<&'static str> {
    let mut imports = imports.to_vec();
    let dynamic=imports.iter().any(|i| matches!(&i.binding,pocket_pe::ImportBinding::Name(name) if matches!(name.to_ascii_lowercase().as_str(),"getprocaddressw"|"getprocaddressa"|"getprocaddress")));
    if dynamic {
        let strings: Vec<_> = strings.iter().map(|s| s.to_ascii_lowercase()).collect();
        let exact = |name: &str| strings.iter().any(|s| s == name);
        let mut add = |name: &str| {
            imports.push(pocket_pe::ImportSymbol {
                dll: String::new(),
                binding: pocket_pe::ImportBinding::Name(name.into()),
                iat_va: 0,
            })
        };
        if exact("eglinitialize") && exact("eglswapbuffers") {
            add("eglSwapBuffers");
        }
        if strings.iter().any(|s| s.contains("gxbegindraw")) {
            add("GXBeginDraw");
        }
        if exact("directdrawcreate") {
            add("DirectDrawCreate");
        }
        if exact("direct3dmobilecreate") {
            add("Direct3DMobileCreate");
        }
    }
    classify_imports(&imports, options)
}

fn classify_imports(
    imports: &[pocket_pe::ImportSymbol],
    options: &mut GraphicsOptions,
) -> Option<&'static str> {
    let mut gles = None;
    let mut d3dm = false;
    let mut ddraw = false;
    let mut gapi = false;
    let mut gdi = false;
    let mut sdl = false;
    let mut gapidraw = false;
    for import in imports {
        let dll = import.dll.to_ascii_lowercase();
        if let Some(label) = gles_driver_label(&dll) {
            gles = GRAPHICS_PRIORITY
                .iter()
                .copied()
                .find(|candidate| *candidate == label || Some(*candidate) == gles);
        }
        d3dm |= dll == "d3dm.dll";
        ddraw |= dll == "ddraw.dll";
        if let pocket_pe::ImportBinding::Name(name) = &import.binding {
            let name = name.to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "eglswapbuffers" | "glclear" | "gldrawarrays" | "gldrawelements"
            ) {
                gles.get_or_insert(GLES_GENERIC);
            }
            gapidraw |= name.contains("@cgapidisplay@@")
                && (name.starts_with("?opendisplay@") || name.starts_with("?flip@"));
            sdl |= matches!(
                name.as_str(),
                "sdl_setvideomode" | "sdl_updaterects" | "sdl_createrenderer"
            );
            d3dm |= name == "direct3dmobilecreate";
            ddraw |= name == "directdrawcreate";
            // GXOpenInput/GXGetDefaultKeys alone do not imply GAPI rendering.
            gapi |= ["gxopendisplay", "gxbegindraw", "gxenddraw"]
                .iter()
                .any(|api| name == *api || name.starts_with(&format!("?{api}@@")));
            gdi |= matches!(
                name.as_str(),
                "bitblt"
                    | "stretchblt"
                    | "stretchdibits"
                    | "setdibitstodevice"
                    | "textoutw"
                    | "exttextoutw"
                    | "patblt"
            );
        }
    }
    options.gles = gles.is_some();
    options.gapi = gapi;
    if gles.is_some() {
        gles
    } else if d3dm {
        Some("Direct3D Mobile")
    } else if ddraw {
        Some("DirectDraw")
    } else if gapi {
        Some("GAPI")
    } else if gapidraw {
        Some("GapiDraw")
    } else if sdl {
        Some("SDL")
    } else if gdi {
        Some("GDI")
    } else {
        None
    }
}

pub fn detect_gizmondo_title_id(root: &std::path::Path) -> Option<String> {
    fn scan(dir: &std::path::Path, depth: usize) -> Option<String> {
        if depth > 5 {
            return None;
        }
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            let p = e.path();
            let kind = e.file_type().ok()?;
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                let b = n.as_bytes();
                if b.len() == 10
                    && b[..2].eq_ignore_ascii_case(b"GZ")
                    && b[2..4].iter().all(|c| c.is_ascii_alphabetic())
                    && b[4..].iter().all(|c| c.is_ascii_digit())
                {
                    return Some(n.to_ascii_uppercase());
                }
            }
            if kind.is_dir() {
                if let Some(v) = scan(&p, depth + 1) {
                    return Some(v);
                }
            }
        }
        None
    }
    scan(root, 0)
}

/// Prefer the selected executable's card directory over shared demo-card assets.
/// This is cheap enough for library tiles: never rescan a whole binary per frame.
pub fn game_gizmondo_title_id(game: &GameEntry, root: &std::path::Path) -> Option<String> {
    let extracted = game.extracted_dir(root);
    let executable = game.executable_path(root);
    let mut directory = executable.parent()?;
    while directory.starts_with(&extracted) {
        if let Some(name) = directory.file_name().and_then(|n| n.to_str()) {
            if crate::is_gizmondo_title_id(name) {
                return Some(name.to_ascii_uppercase());
            }
        }
        if directory == extracted {
            break;
        }
        directory = directory.parent()?;
    }
    // Flattened imports store their exact serial as the stable library ID.
    if crate::is_gizmondo_title_id(&game.id) {
        return Some(game.id.to_ascii_uppercase());
    }
    // A split title without its own serial must not inherit the launcher's
    // serial (or another shared card's marker). A local marker is still valid.
    if game.source_cab.starts_with("demo-card:") {
        detect_gizmondo_title_id(executable.parent()?)
    } else {
        detect_gizmondo_title_id(&extracted)
    }
}

fn pe_timestamp(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 0x40 || &bytes[..2] != b"MZ" {
        return None;
    }
    let o = u32::from_le_bytes(bytes[0x3c..0x40].try_into().ok()?) as usize;
    let header = bytes.get(o..o.checked_add(12)?)?;
    if &header[..4] != b"PE\0\0" {
        return None;
    }
    Some(u32::from_le_bytes(header[8..12].try_into().ok()?))
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    y += if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}
pub(crate) fn format_unix_utc(ts: u64) -> String {
    let s = i64::try_from(ts).unwrap_or(i64::MAX);
    let days = s / 86400;
    let rem = s % 86400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn binary_strings(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for &b in bytes {
        if b.is_ascii_graphic() || b == b' ' || b == b'\\' {
            cur.push(b);
        } else {
            if cur.len() >= 4 {
                out.push(String::from_utf8_lossy(&cur).into_owned());
            }
            cur.clear();
        }
    }
    if cur.len() >= 4 {
        out.push(String::from_utf8_lossy(&cur).into_owned());
    }

    // VERSIONINFO and many WinCE resources are UTF-16LE. Scan both alignments;
    // keeping only printable runs makes this useful for ordinary resource text too.
    for alignment in 0..=1 {
        let mut chars = Vec::new();
        let mut i = alignment;
        while i + 1 < bytes.len() {
            let u = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
            if (0x20..=0x7e).contains(&u) || (0xa0..=0x024f).contains(&u) {
                chars.push(char::from_u32(u as u32).unwrap_or('?'));
            } else {
                if chars.len() >= 4 {
                    out.push(chars.iter().collect());
                }
                chars.clear();
            }
            i += 2;
        }
        if chars.len() >= 4 {
            out.push(chars.iter().collect());
        }
    }
    out
}

/// Serial APIs and COM8 alone may belong to a modem or Bluetooth device.
/// Require GPS-specific vocabulary as well, including dynamically built ports.
fn serial_gps_evidence(text: &str) -> Option<&'static str> {
    let gps = [
        "nmea",
        "gpssettings",
        "gps engine",
        "ttgpsserportmap",
        "ttnnmeareceiver",
    ]
    .iter()
    .any(|s| text.contains(s));
    let transport = [
        "com8:",
        "com%d:",
        "setcommstate",
        "getcommstate",
        "setcommtimeouts",
        "waitcommevent",
        "clearcommerror",
    ]
    .iter()
    .any(|s| text.contains(s));
    (gps && transport).then_some("Serial/NMEA GPS (port string or serial API with GPS evidence)")
}

/// Identify the Gizmondo runtime that uses a rotated LCD framebuffer.
pub fn uses_rotated_gizmondo_lcd(image: &pocket_pe::LoadedImage) -> bool {
    use pocket_pe::resources::ResourceKey;
    image
        .resources
        .iter()
        .filter(|entry| entry.ty == ResourceKey::Id(16))
        .any(|entry| {
            let Some(bytes) = image.sections.iter().find_map(|section| {
                let offset = entry.data_rva.checked_sub(section.virtual_address)? as usize;
                section
                    .data
                    .get(offset..offset.checked_add(entry.size as usize)?)
            }) else {
                return false;
            };
            let strings = binary_strings(bytes);
            ["InternalName", "ProductName"].into_iter().all(|key| {
                version_value(&strings, key)
                    .is_some_and(|value| value.eq_ignore_ascii_case("mophun"))
            })
        })
}

fn version_value(strings: &[String], key: &str) -> Option<String> {
    for (i, s) in strings.iter().enumerate() {
        if s.eq_ignore_ascii_case(key) {
            for v in strings.iter().skip(i + 1).take(5) {
                let v = v.trim_matches(char::from(0)).trim();
                if !v.is_empty()
                    && !v.eq_ignore_ascii_case(key)
                    && !v.starts_with("VarFileInfo")
                    && !v.starts_with("StringFileInfo")
                {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

fn first_matching_string(strings: &[String], pred: impl Fn(&str) -> bool) -> Option<String> {
    strings
        .iter()
        .find(|s| pred(&s.to_ascii_lowercase()))
        .map(|s| s.trim().to_string())
}

/// Show only companion filenames, including imports made on a different host.
pub fn support_libraries(game: &GameEntry) -> Vec<String> {
    let mut names: Vec<_> = game
        .companions
        .iter()
        .filter_map(|path| {
            let path = path.to_string_lossy();
            let name = path.rsplit(['/', '\\']).next()?;
            (!matches!(name, "" | "." | "..")).then(|| name.to_owned())
        })
        .collect();
    names.sort_by_key(|name| name.to_ascii_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

fn detect_hardware(a: &mut GameAnalysis, text: &str, bytes: &[u8], giz: bool) {
    // Device names and transport APIs are evidence; scene-camera names are not.
    // Imports referenced by ordinal have no readable name, so absence is not proof.
    for (label, needles) in [
        (
            "Bluetooth",
            &[
                "bth1:",
                "bth.dll",
                "bthutil.dll",
                "bluetoothapis.dll",
                "bthgetsdp",
                "bthenum",
                "rfcomm",
            ][..],
        ),
        (
            "Data / Internet",
            &[
                "wininet.dll",
                "ws2.dll",
                "ws2_32.dll",
                "internetconnect",
                "httpsendrequest",
            ][..],
        ),
        ("GPS", &["gps1:", "gpsopen", "gpsgetposition"][..]),
        (
            "Camera",
            &["cam1:", "cameracapture.dll", "cameracapturestart"][..],
        ),
        (
            "Power management",
            &[
                "getsystempowerstatus",
                "requestpowernotifications",
                "setpowersupply",
                "powermanager/",
            ][..],
        ),
        (
            "Telephony",
            &[
                "pal1:",
                "pmsphone.dll",
                "pmsphoneconfig.dll",
                "pmsmessaging.dll",
                "pmsevent.dll",
                "pmssecurity.dll",
                "getuphonereadystatus",
                "siminitialize",
                "simgetdevcaps",
                "simgetrecord",
                "sim.dll",
                "ril.dll",
                "sim1:",
            ][..],
        ),
    ] {
        let evidence: Vec<_> = needles
            .iter()
            .filter(|needle| text.contains(**needle))
            .collect();
        let serial_gps = label == "GPS" && serial_gps_evidence(text).is_some();
        a.hardware.push((
            label.into(),
            if evidence.is_empty() && !serial_gps {
                "No static evidence (dynamic or ordinal calls may be present)".into()
            } else {
                "✓ Detected".into()
            },
        ));
        for needle in evidence {
            a.evidence.push(format!("{label}: {needle}"));
        }
        if serial_gps {
            a.evidence
                .push(format!("GPS: {}", serial_gps_evidence(text).unwrap()));
        }
    }
    if text.contains("vib1:") || text.contains("vibrator") || text.contains("nledsetdevice") {
        a.hardware.push(("Vibration".into(), "✓ Detected".into()));
        a.evidence.push(if text.contains("vib1:") {
            "Hardware string: VIB1:".into()
        } else {
            "Hardware string: vibrator".into()
        });
    }
    if text.contains("controlpanel\\backlight") || text.contains("backlightchangeevent") {
        a.hardware.push(("Backlight".into(), "✓ Detected".into()));
        a.evidence.push("Backlight API/resource detected".into());
    }
    if text.contains("lowbatery_msg")
        || text.contains("criticalbatery_msg")
        || text.contains("lowbattery")
        || text.contains("getsystempowerstatus")
        || text.contains("requestpowernotifications")
    {
        a.hardware
            .push(("Battery events".into(), "✓ Detected".into()));
        a.evidence
            .push("Battery notification strings detected".into());
    }
    for label in ["Vibration", "Backlight", "Battery events"] {
        if !a.hardware.iter().any(|(name, _)| name == label) {
            a.hardware.push((
                label.into(),
                "No static evidence (dynamic or ordinal calls may be present)".into(),
            ));
        }
    }
    if giz {
        a.hardware
            .insert(0, ("Controls".into(), "Gizmondo front panel".into()));
    } else {
        a.hardware.clear();
        let sensor = [
            "htcsensorsdk",
            "htcsensoropen",
            "htcsensorgetdataoutput",
            "sen0:",
            "acc1:",
        ];
        let mut detected = pocket_netcf::references_accelerometer(bytes);
        if detected {
            a.evidence
                .push("Accelerometer: managed sensor or tilt-backed compass API".into());
        }
        for marker in sensor {
            if text.contains(marker) {
                detected = true;
                a.evidence.push(format!("Accelerometer: {marker}"));
            }
        }
        a.hardware.push((
            "Accelerometer".into(),
            if detected {
                "✓ Detected".into()
            } else {
                "No static evidence (dynamic or ordinal calls may be present)".into()
            },
        ));
    }
}

fn record_ce_target(
    a: &mut GameAnalysis,
    game: &GameEntry,
    root: &std::path::Path,
    metadata: Option<&pocket_pe::FileMetadata>,
) {
    let bounds @ [min, max] = installed_bounds(&game.extracted_dir(root));
    if let Some((major, minor)) = metadata.and_then(|m| m.ce_target) {
        a.executable
            .push(("PE target".into(), format!("Windows CE {major}.{minor}")));
        if let Some((version, minimum)) = detected_version((major, minor), bounds) {
            a.platform = version.badge(minimum).into();
            let source = if minimum {
                "Automatic (CAB minimum)"
            } else {
                "Automatic (EXE)"
            };
            a.executable.push((source.into(), version.label().into()));
        }
    }
    for (label, bound) in [("CAB minimum OS", min), ("CAB maximum OS", max)] {
        if let Some((major, minor)) = bound {
            a.executable
                .push((label.into(), format!("{major}.{minor}")));
        }
    }
}
/// Only Gizmondo uses the shared CE4.2 ordinal map. Pocket PC tables vary.
fn record_ce42_ordinals(a: &mut GameAnalysis, text: &mut String, img: &pocket_pe::FileMetadata) {
    let table: serde_json::Value = serde_json::from_str(include_str!(
        "../../pocket-winceapi/data/coredll-ordinals.json"
    ))
    .unwrap_or_default();
    for import in &img.imports {
        if !import.dll.eq_ignore_ascii_case("coredll.dll") {
            continue;
        }
        let pocket_pe::ImportBinding::Ordinal(ordinal) = import.binding else {
            continue;
        };
        if let Some(name) = table["ordinals"][ordinal.to_string()].as_str() {
            text.push(' ');
            text.push_str(&name.to_ascii_lowercase());
            a.evidence
                .push(format!("Import: COREDLL #{ordinal} = {name} (CE4.2 map)"));
        }
    }
}
fn record_pe_imports(a: &mut GameAnalysis, img: &pocket_pe::FileMetadata, text: &str) {
    a.executable.push((
        "Architecture".into(),
        pocket_pe::machine_name(img.machine).into(),
    ));
    a.executable
        .push(("Format".into(), "PE32 / Windows CE".into()));
    let dlls: std::collections::BTreeSet<_> = img
        .imports
        .iter()
        .map(|i| i.dll.to_ascii_lowercase())
        .collect();
    if dlls.iter().any(|d| d.contains("gles")) {
        for dll in dlls.iter().filter(|dll| gles_driver_label(dll).is_some()) {
            a.evidence.push(format!("OpenGL ES import: {dll}"));
        }
    }
    if dlls.iter().any(|d| d.contains("fmod")) || text.contains("fmodce.dll") {
        a.game_data
            .push(("Audio middleware".into(), "FMOD CE".into()));
        a.evidence.push("Audio: fmodce.dll / FMOD symbols".into());
    }
    a.evidence.push(format!(
        "PE imports: {} entries analysed",
        img.imports.len()
    ));
}
fn record_resources(a: &mut GameAnalysis, strings: &[String], text: &str) {
    if let Some(save) = first_matching_string(strings, |s| s.contains("\\flash disk\\mygames")) {
        a.game_data
            .push(("Save support".into(), "✓ Detected".into()));
        a.game_data.push(("Save path".into(), save.clone()));
        a.evidence.push(format!("Save path: {save}"));
    } else if text.contains(".sav") || text.contains("defaultprofile.dat") {
        a.game_data
            .push(("Save support".into(), "✓ Detected".into()));
    }
    if let Some(cfg) =
        first_matching_string(strings, |s| s.ends_with(".cfg") || s.contains(".cfg "))
    {
        a.game_data
            .push(("Configuration".into(), "✓ Detected".into()));
        a.evidence.push(format!("Config resource: {cfg}"));
    }
    for (needle, label) in [
        ("\\maps\\", "Maps"),
        ("\\textures\\", "Textures"),
        ("\\sound\\", "Audio resources"),
    ] {
        if text.contains(needle) {
            a.game_data.push((label.into(), "✓ Detected".into()));
        }
    }
    for (needles, label) in [
        (["choisissez une langue", "french.tga"], "French"),
        (["wählen sie eine sprache", "german.tga"], "German"),
        (["selezioni una lingua", "italian.tga"], "Italian"),
        (["select a language", "english.tga"], "English"),
        (["spanish.tga", "español"], "Spanish"),
    ] {
        if needles.iter().any(|n| text.contains(n)) {
            a.languages
                .push((label.into(), "✓ Resource detected".into()));
            a.evidence.push(format!("Language resource: {label}"));
        }
    }
}
pub fn analyze_game(game: &GameEntry, root: &std::path::Path) -> GameAnalysis {
    let mut a = GameAnalysis::default();
    let giz = is_gizmondo_game(game, root);
    a.platform = if giz {
        "Gizmondo".into()
    } else {
        "Pocket PC / Windows CE".into()
    };
    let path = if giz {
        game.executable_path(root)
    } else {
        game.launch_path(root)
    };
    let bytes = std::fs::read(&path).unwrap_or_default();
    let metadata = pocket_pe::file_metadata(&bytes).ok();
    if !giz && !game.is_windows_ce() {
        record_ce_target(&mut a, game, root, metadata.as_ref());
    }
    let strings = binary_strings(&bytes);
    let mut text = strings.join(" ").to_ascii_lowercase();
    if let Some(img) = metadata.as_ref().filter(|_| giz) {
        record_ce42_ordinals(&mut a, &mut text, img);
    }
    a.title_id = game_gizmondo_title_id(game, root);

    // PE VERSIONINFO. Keep file/product versions separate and avoid using
    // FileDescription/InternalName as the library title: prototype builds often
    // carry stale SDK/template metadata (Battlestations famously contains Keys).
    for (key, label) in [
        ("CompanyName", "Developer / company"),
        ("LegalCopyright", "Copyright"),
        ("FileVersion", "File version"),
        ("ProductVersion", "Product version"),
    ] {
        if let Some(v) = version_value(&strings, key) {
            a.evidence.push(format!("VERSIONINFO {key}: {v}"));
            a.identity.push((label.into(), v));
        }
    }

    a.executable.push((
        "File".into(),
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    ));
    let libraries = support_libraries(game);
    if !libraries.is_empty() {
        a.executable
            .push(("Support libraries".into(), libraries.join(", ")));
    }
    if let Some(img) = &metadata {
        record_pe_imports(&mut a, img, &text);
    }
    if let Some(ts) = pe_timestamp(&bytes).filter(|v| *v > 315532800 && *v < 4102444800) {
        a.executable
            .push(("PE build timestamp".into(), format_unix_utc(u64::from(ts))));
    }
    if let Some(p) = game.provider.as_ref().filter(|s| !s.trim().is_empty()) {
        a.executable.push(("Provider".into(), p.clone()));
    }
    if giz {
        a.graphics
            .push(("Native display".into(), "320 × 240 • Landscape".into()));
    }
    if text.contains("eglcreatewindowsurface") || text.contains("eglinitialize") {
        for api in [
            "eglInitialize",
            "eglCreateWindowSurface",
            "eglSwapBuffers",
            "glDrawElements",
            "glCompressedTexImage2D",
        ] {
            if text.contains(&api.to_ascii_lowercase()) {
                a.evidence.push(format!("Graphics symbol: {api}"));
            }
        }
    }
    if let Some(api) = game_graphics_api(game, root).or_else(|| {
        (text.contains("eglcreatewindowsurface") || text.contains("eglinitialize"))
            .then_some("OpenGL ES / EGL")
    }) {
        a.graphics.push(("Renderer".into(), api.into()));
    }
    detect_hardware(&mut a, &text, &bytes, giz);

    record_resources(&mut a, &strings, &text);
    if let Some(id) = &a.title_id {
        a.evidence.push(format!("Gizmondo Title ID: {id}"));
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_minimum_raises_native_target_and_refreshes_after_edit() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut game: GameEntry = serde_json::from_value(serde_json::json!({
            "id": "test", "display_name": "Test", "source_cab": "removed.cab",
            "executable": "extracted/game.exe"
        }))
        .unwrap();
        let dir = game.extracted_dir(root);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = game.executable_path(root);
        crate::tests::write_pe_importing(&exe, &["coredll.dll"]);
        let mut bytes = std::fs::read(&exe).unwrap();
        let subsystem = 0x80 + 24 + 48;
        bytes[subsystem..subsystem + 4].copy_from_slice(&[4, 0, 10, 0]);
        std::fs::write(&exe, bytes).unwrap();
        game.settings.pocketpc_version = Some(PocketPcVersion::Automatic);
        for (min, badge, expected) in [
            ("4.21", "WM 2003 SE+", (4, 21, 1088)),
            ("5.0", "CE 5.0+", (5, 0, 0)),
        ] {
            std::fs::write(
                dir.join("_setup.xml"),
                format!(r#"<parm name="OSVersionMin" value="{min}"/>"#),
            )
            .unwrap();
            assert_eq!(game_card_display(&game, root, false).target, Some(badge));
            assert_eq!(pocketpc_version(&game, root, false), Some(expected));
            let analysis = analyze_game(&game, root);
            assert_eq!(analysis.platform, badge);
            let info = analysis.executable;
            assert!(info.contains(&("PE target".into(), "Windows CE 4.10".into())));
            assert!(info.contains(&("CAB minimum OS".into(), min.into())));
        }
        game.settings.pocketpc_version = Some(PocketPcVersion::Ce30);
        assert_eq!(pocketpc_version(&game, root, false), Some((3, 0, 0)));
        game.platform = Some(crate::GamePlatform::WindowsCe);
        assert_eq!(game_card_display(&game, root, false).target, Some("WinCE"));
        game.settings.windows_ce = Some(crate::windows_ce::Profile::Ce3);
        assert_eq!(game_card_display(&game, root, false).target, Some("CE 3"));
        assert_eq!(pocketpc_version(&game, root, false), None);
    }

    #[test]
    fn cab_never_downgrades_or_guesses_an_unknown_target() {
        for bounds in [
            [Some((3, 0)), None],
            [Some((5, 0)), Some((4, 21))],
            [Some((4, 99)), None],
            [None, Some((4, 0))],
        ] {
            assert_eq!(
                detected_version((4, 10), bounds),
                Some((PocketPcVersion::Ce410, false))
            );
        }
        assert_eq!(detected_version((3, 99), [Some((5, 0)), None]), None);
    }

    #[test]
    fn installed_executable_drives_card_and_information_without_a_cab() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut game: GameEntry = serde_json::from_value(serde_json::json!({
            "id": "test", "display_name": "Test", "source_cab": "removed.cab",
            "executable": "extracted/first.exe"
        }))
        .unwrap();
        std::fs::create_dir_all(game.extracted_dir(root)).unwrap();
        for (file, major, minor, expected) in [
            ("first.exe", 3, 0, "CE 3.0"),
            ("ce410.exe", 4, 10, "CE 4.10"),
            ("second.exe", 4, 20, "WM 2003"),
            ("se.exe", 4, 21, "WM 2003 SE"),
            ("later.exe", 5, 2, "WM 6.x"),
        ] {
            game.executable = std::path::Path::new("extracted").join(file);
            let path = game.executable_path(root);
            crate::tests::write_pe_importing(&path, &["coredll.dll"]);
            let mut pe = std::fs::read(&path).unwrap();
            const OPTIONAL: usize = 0x80 + 24;
            pe[OPTIONAL + 48..OPTIONAL + 52].copy_from_slice(&[major, 0, minor, 0]);
            std::fs::write(&path, &pe).unwrap();
            game.settings.pocketpc_version = None;
            assert_eq!(pocketpc_version(&game, root, false), None);
            game.settings.pocketpc_version = Some(PocketPcVersion::Ce51);
            assert_eq!(pocketpc_version(&game, root, false), Some((5, 1, 0)));
            game.settings.pocketpc_version = Some(PocketPcVersion::Automatic);
            assert_eq!(
                pocketpc_version(&game, root, false).map(|(a, b, _)| (a, b)),
                Some((major.into(), minor.into()))
            );
            assert_eq!(pocketpc_version(&game, root, true), None);
            assert_eq!(game_card_display(&game, root, false).target, Some(expected));
            assert_eq!(game_card_display(&game, root, true).target, None);
            assert!(analyze_game(&game, root)
                .executable
                .contains(&("PE target".into(), format!("Windows CE {major}.{minor}"))));
            pe[OPTIONAL + 48] = 9;
            std::fs::write(&path, [&pe[..], &[0]].concat()).unwrap();
            assert_eq!(pocketpc_version(&game, root, false), None);
            pe[OPTIONAL + 48] = major;
            // A CLR directory prevents a managed image being labelled from its native stub.
            pe[OPTIONAL + 208..OPTIONAL + 216].copy_from_slice(&[0, 16, 0, 0, 72, 0, 0, 0]);
            pe.extend([0, 0]);
            std::fs::write(&path, pe).unwrap();
            assert_eq!(pocketpc_version(&game, root, false), None);
            assert_eq!(game_card_display(&game, root, false).target, None);
        }
    }

    #[test]
    fn information_json_preserves_binary_metadata_and_detection_sections() {
        let root = tempfile::tempdir().unwrap();
        let game: GameEntry = serde_json::from_value(serde_json::json!({
            "id": "metadata", "display_name": "Library title",
            "companions": [r"extracted\z.dll", "lib/A.dll", "lib/a.DLL"],
            "source_cab": "game.zip", "executable": "extracted/GZGA200016/AUTORUN.EXE"
        }))
        .unwrap();
        let card = game.extracted_dir(root.path()).join("GZGA200016");
        std::fs::create_dir_all(&card).unwrap();
        std::fs::write(card.join("GZGA200016"), []).unwrap();
        std::fs::write(game.executable_path(root.path()),
            b"CompanyName\0Example Studio\0FileVersion\01.2.3\0VIB1:\0eglInitialize\0english.tga\0\\Flash Disk\\MyGames\\save.sav\0").unwrap();
        let analysis = analyze_game(&game, root.path());
        let json = serde_json::to_value(&analysis).unwrap();
        assert_eq!(json["platform"], "Gizmondo");
        assert_eq!(json["title_id"], "GZGA200016");
        assert!(analysis
            .executable
            .contains(&("Support libraries".into(), "A.dll, z.dll".into())));
        assert!(analysis
            .identity
            .contains(&("Developer / company".into(), "Example Studio".into())));
        assert!(analysis
            .identity
            .contains(&("File version".into(), "1.2.3".into())));
        assert!(analysis
            .hardware
            .contains(&("Vibration".into(), "✓ Detected".into())));
        assert!(analysis
            .graphics
            .contains(&("Renderer".into(), "OpenGL ES / EGL".into())));
        assert!(analysis
            .languages
            .contains(&("English".into(), "✓ Resource detected".into())));
        assert_eq!(
            json["executable"][0],
            serde_json::json!(["File", "AUTORUN.EXE"])
        );
        assert!(!analysis.evidence.is_empty());
    }

    #[test]
    fn version_resources_support_both_utf16_alignments() {
        for alignment in [0, 1] {
            let mut bytes = vec![0; alignment];
            for ch in "CompanyName\0Example Studio\0".encode_utf16() {
                bytes.extend_from_slice(&ch.to_le_bytes());
            }
            assert_eq!(
                version_value(&binary_strings(&bytes), "CompanyName").as_deref(),
                Some("Example Studio")
            );
        }
    }

    #[test]
    fn malformed_pe_offsets_are_not_metadata_or_panics() {
        let mut bytes = vec![0; 64];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(pe_timestamp(&bytes), None);
        assert_eq!(pe_timestamp(b"MZ"), None);
    }
}

#[cfg(test)]
mod hardware_detection_tests {
    #[test]
    fn device_strings_detect_features_without_confusing_scene_cameras() {
        use super::*;
        let root = tempfile::tempdir().unwrap();
        let mut game: GameEntry = serde_json::from_value(serde_json::json!({
            "id":"fixture", "display_name":"Fixture", "source_cab":"fixture.zip",
            "executable":"extracted/Autorun.exe", "imported_at":0,
        }))
        .unwrap();
        game.platform = Some(crate::GamePlatform::Gizmondo);
        let path = game.executable_path(root.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            b"GPS1:\0CAM1:\0nBTH1:\0WININET.dll\0VIB1:\0PowerManager/ActivityTimer\0PMSPhone.dll\0",
        )
        .unwrap();
        let a = analyze_game(&game, root.path());
        for label in [
            "GPS",
            "Camera",
            "Bluetooth",
            "Data / Internet",
            "Vibration",
            "Power management",
            "Telephony",
        ] {
            assert!(a.hardware.contains(&(label.into(), "✓ Detected".into())));
        }
        std::fs::write(&path, b"FREECAMERA\0CHASECAMERA\0").unwrap();
        let a = analyze_game(&game, root.path());
        assert!(!a.hardware.contains(&("Camera".into(), "✓ Detected".into())));
        assert!(a
            .hardware
            .iter()
            .any(|(name, result)| name == "Telephony" && result.starts_with("No static evidence")));
        let pal_path: Vec<_> = "PAL1:\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(&path, pal_path).unwrap();
        let a = analyze_game(&game, root.path());
        assert!(a.evidence.iter().any(|line| line == "Telephony: pal1:"));

        for (contents, expected) in [
            (&b"RIL.dll\0"[..], &["Telephony: ril.dll"][..]),
            (
                &b"PMSPhone.dll\0SIMInitialize\0"[..],
                &["Telephony: pmsphone.dll", "Telephony: siminitialize"][..],
            ),
        ] {
            std::fs::write(&path, contents).unwrap();
            let a = analyze_game(&game, root.path());
            assert_eq!(
                a.hardware
                    .iter()
                    .filter(|(label, _)| label.starts_with("Telephony") || label == "SIM / cellular")
                    .cloned()
                    .collect::<Vec<_>>(),
                vec![("Telephony".into(), "✓ Detected".into())]
            );
            for evidence in expected {
                assert!(a.evidence.iter().any(|line| line == evidence));
            }
        }

        game.platform = Some(crate::GamePlatform::PocketPc);
        let mut sensor = b"HTCSensorSDK.dll\0HTCSensorGetDataOutput\0".to_vec();
        sensor.extend("SEN0:\0ACC1:\0".encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&path, sensor).unwrap();
        let a = analyze_game(&game, root.path());
        assert_eq!(
            a.hardware,
            vec![("Accelerometer".into(), "✓ Detected".into())]
        );
        assert!(a.evidence.iter().any(|line| line == "Accelerometer: sen0:"));
        assert!(a.evidence.iter().any(|line| line == "Accelerometer: acc1:"));
    }
}

#[cfg(test)]
mod selected_card_id_tests {
    #[test]
    fn executable_card_wins_over_shared_demo_marker_and_unknown_ids_stay_unknown() {
        use super::*;
        let root = tempfile::tempdir().unwrap();
        let mut game: GameEntry = serde_json::from_value(serde_json::json!({
            "id":"split", "display_name":"Game", "source_cab":"demo-card:Demo.zip",
            "executable":"extracted/Wrapper/GZGA200016/AUTORUN.EXE", "imported_at":0,
        }))
        .unwrap();
        let shared = game.extracted_dir(root.path()).join("Wrapper/GZGA200007");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("GZGA200007"), []).unwrap();
        let own = game.executable_path(root.path());
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, []).unwrap();
        assert_eq!(
            game_gizmondo_title_id(&game, root.path()).as_deref(),
            Some("GZGA200016")
        );
        assert_eq!(
            analyze_game(&game, root.path()).title_id.as_deref(),
            Some("GZGA200016")
        );
        game.executable = "extracted/Wrapper/Agaju/AUTORUN.EXE".into();
        let own = game.executable_path(root.path());
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(own, b"Misleading catalogue reference: GZGA200015").unwrap();
        assert!(game_gizmondo_title_id(&game, root.path()).is_none());
        assert!(analyze_game(&game, root.path()).title_id.is_none());
    }
}

#[cfg(test)]
mod serial_gps_detection_tests {
    use super::*;
    #[test]
    fn compatibility_update_nmea_gps_requires_transport_and_gps_evidence() {
        for text in [
            "com8: nmea",
            "com%d: ttgpsserportmap",
            "setcommstate software\\tomtom\\gpssettings",
        ] {
            assert!(serial_gps_evidence(text).is_some());
        }
        for text in [
            "com8: modem",
            "setcommstate printer",
            "nmea manual only",
            "bluetooth serial port com8:",
        ] {
            assert!(serial_gps_evidence(text).is_none());
        }
        let bytes: Vec<_> = "COM%d:\0TTNNmeaReceiver\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert!(
            serial_gps_evidence(&binary_strings(&bytes).join(" ").to_ascii_lowercase()).is_some()
        );
    }
}

#[cfg(test)]
mod graphics_api_tests {
    fn graphics_api_from_imports(imports: &[pocket_pe::ImportSymbol]) -> Option<&'static str> {
        classify_imports(imports, &mut GraphicsOptions::default())
    }
    fn graphics_api_from_evidence(
        imports: &[pocket_pe::ImportSymbol],
        strings: &[String],
    ) -> Option<&'static str> {
        super::graphics_api_from_evidence(imports, strings, &mut GraphicsOptions::default())
    }
    #[test]
    fn graphics_options_follow_rendering_even_for_mixed_imports() {
        let mut flags = GraphicsOptions::default();
        for (dll, name, expected) in [
            ("coredll.dll", "BitBlt", (false, false)),
            ("gx.dll", "GXOpenInput", (false, false)),
            ("gx.dll", "GXBeginDraw", (false, true)),
            ("libgles_cm.dll", "glClear", (true, false)),
        ] {
            classify_imports(&[import(dll, name)], &mut flags);
            assert_eq!((flags.gles, flags.gapi), expected);
        }
        classify_imports(
            &[
                import("gx.dll", "GXOpenDisplay"),
                import("libglesv2.dll", "glClear"),
            ],
            &mut flags,
        );
        assert!(flags.gles && flags.gapi);
    }

    use super::*;
    fn import(dll: &str, name: &str) -> pocket_pe::ImportSymbol {
        pocket_pe::ImportSymbol {
            dll: dll.into(),
            binding: pocket_pe::ImportBinding::Name(name.into()),
            iat_va: 0,
        }
    }
    #[test]
    fn graphics_labels_and_rendering_priority() {
        let gdi = import("COREDLL.dll", "BitBlt");
        let gapi = import("gx.dll", "?GXBeginDraw@@YAPAXXZ");
        assert_eq!(graphics_api_from_imports(&[gdi.clone()]), Some("GDI"));
        assert_eq!(
            graphics_api_from_imports(&[gdi.clone(), gapi.clone()]),
            Some("GAPI")
        );
        assert_eq!(
            graphics_api_from_imports(&[gdi.clone(), import("DDRAW.dll", "DirectDrawCreate")]),
            Some("DirectDraw")
        );
        assert_eq!(
            graphics_api_from_imports(&[import("d3dm.dll", "Direct3DMobileCreate")]),
            Some("Direct3D Mobile")
        );
        let gles = pocket_pe::ImportSymbol {
            dll: "libGLES_CM.dll".into(),
            binding: pocket_pe::ImportBinding::Ordinal(1),
            iat_va: 0,
        };
        assert_eq!(
            graphics_api_from_imports(&[gdi, gapi, gles]),
            Some("OpenGL ES CM")
        );
    }
    #[test]
    fn dynamic_graphics_and_sdl_are_evidence_based() {
        let resolver = import("COREDLL.dll", "GetProcAddressW");
        let symbols = vec!["eglInitialize".into(), "eglSwapBuffers".into()];
        assert_eq!(
            graphics_api_from_evidence(&[resolver.clone()], &symbols),
            Some("OpenGL ES")
        );
        assert_eq!(graphics_api_from_evidence(&[], &symbols), None);
        assert_eq!(
            graphics_api_from_evidence(
                &[resolver],
                &["GAPI: Calling GXBeginDraw() to retrieve framebuffer".into()]
            ),
            Some("GAPI")
        );
        assert_eq!(
            graphics_api_from_imports(&[import("SDL.dll", "SDL_SetVideoMode")]),
            Some("SDL")
        );
        assert_eq!(
            graphics_api_from_imports(&[import("SDL.dll", "SDL_mutexP")]),
            None
        );
        assert_eq!(
            graphics_api_from_imports(&[import(
                "GD101.dll",
                "?OpenDisplay@CGapiDisplay@@QAAJPAUHWND__@@K@Z"
            )]),
            Some("GapiDraw")
        );
        assert_eq!(
            graphics_api_from_imports(&[import("GD101.dll", "?StartTimer@CGapiTimer@@QAAJK@Z")]),
            None
        );
    }

    #[test]
    fn no_renderer_guessed_from_input_or_unknown_ordinals() {
        assert_eq!(
            graphics_api_from_imports(&[import("gx.dll", "?GXOpenInput@@YAHXZ")]),
            None
        );
        assert_eq!(
            graphics_api_from_imports(&[pocket_pe::ImportSymbol {
                dll: "coredll.dll".into(),
                binding: pocket_pe::ImportBinding::Ordinal(1),
                iat_va: 0
            }]),
            None
        );
        assert_eq!(
            detect_graphics_api(std::path::Path::new("/nonexistent/pockethle.exe")),
            None
        );
    }
}

#[cfg(test)]
mod catalogue_cache_tests {
    use super::*;
    #[test]
    fn catalogue_follows_only_the_referenced_local_dll() {
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("game.exe");
        let aliased = temp.path().join("graphics$a$b.dll");
        let unrelated = temp.path().join("other.dll");
        let exact = temp.path().join("graphics.dll");
        for path in [&aliased, &unrelated] {
            std::fs::write(path, b"fixture").unwrap();
        }
        let inspect = |path: &std::path::Path| {
            let label = if path == main {
                None
            } else if path == aliased {
                Some("DirectDraw")
            } else if path == exact {
                Some("GAPI")
            } else {
                panic!("unreferenced DLL was scanned")
            };
            Some(ModuleGraphics {
                native_arm: true,
                ce_target: None,
                options: GraphicsOptions::default(),
                automatic_screen: crate::ScreenPref::Portrait,
                imported_gles: None,
                label,
                dependencies: (path == main)
                    .then(|| "graphics.dll".into())
                    .into_iter()
                    .collect(),
            })
        };
        assert_eq!(
            detect_from_modules(&main, false, inspect),
            Some("DirectDraw")
        );
        std::fs::write(&exact, b"fixture").unwrap();
        assert_eq!(detect_from_modules(&main, false, inspect), Some("GAPI"));
    }

    #[test]
    fn executable_metadata_invalidates_cached_known_and_unknown_results() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("game.exe");
        std::fs::write(&file, b"one").unwrap();
        let mut cache = FileCache::default();
        assert_eq!(cache.get(&file, |_| Some("GDI")), Some("GDI"));
        assert_eq!(
            cache.get(&file, |_| panic!("unchanged executable was rescanned")),
            Some("GDI")
        );
        std::fs::write(&file, b"changed").unwrap();
        assert_eq!(cache.get(&file, |_| None), None);
        assert_eq!(
            cache.get(&file, |_| panic!("unknown result must also be cached")),
            None
        );
        // A stale stamp with identical length must invalidate the cache even
        // on volumes where callers cannot set the host modification time.
        let (_, cached_time, _) = cache.entries.get_mut(&file).unwrap();
        *cached_time -= std::time::Duration::from_secs(1);
        assert_eq!(cache.get(&file, |_| Some("OpenGL ES")), Some("OpenGL ES"));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(cache.get(&file, |_| None), None);
        std::fs::write(&file, b"changed").unwrap();
        assert_eq!(cache.get(&file, |_| Some("GAPI")), Some("GAPI"));
    }
}
