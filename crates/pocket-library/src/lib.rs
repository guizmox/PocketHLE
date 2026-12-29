//! Game library and persistent configuration shared by all GUI
//! frontends (the egui desktop launcher and the Android launcher).
//!
//! The library lives on disk under a single root directory:
//!
//! ```text
//! <library_root>/
//!     library.json     # registry of installed games (this crate)
//!     config.json      # Standard launcher settings (CLI/Android/desktop)
//!     config-steamdeck.json # optional runtime Deck settings
//!     games/
//!         <id>/
//!             game.json    # per-game manifest (this crate)
//!             extracted/   # files extracted from the imported .CAB
//! ```
//!
//! `<library_root>` is platform-specific:
//!
//! * Linux/Windows: a path supplied by the desktop frontend, typically
//!   the user's `Documents/PocketHLE` folder.
//! * Android: `Context.getExternalFilesDir(null)` or any other path the
//!   Java side hands across JNI.
//!
//! Handles are `Send + Sync`. Catalogue writes coordinate across
//! handles that share the same root, and reject stale edits.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub mod add_data;
pub mod archive_path;
pub mod backup;
pub mod cab_cleanup;
pub mod cab_defaults;
mod catalogue;
pub mod center_tap;
pub mod colors_save;
pub mod frame_pacing;
pub mod frame_rate;
pub mod gpu_profile;
pub mod import_setup;
pub mod input_gestures;
mod portable_launch;
mod transaction;
pub use frame_rate::FrameRateLimit;

use catalogue::{
    lock_catalogue, read_catalogue, read_or_default, write_json, LibraryFile, CATALOGUE_LOCK_FILE,
};
use rars::ArchiveReader;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod analysis;
mod installer;
mod vhd;
pub mod windows_ce;
pub use analysis::{analyze_game, detect_gizmondo_title_id, game_gizmondo_title_id, GameAnalysis};

mod gizmondo_card;
pub mod gizmondo_profile;
pub mod gizmondo_titles;
pub mod keybindings;
#[cfg(test)]
mod persistence_tests;
pub mod save_data;
pub mod session_diagnostic;
pub mod shader_preset;
pub mod smartphone_keypad;
pub mod snapshot_slot;
pub mod stylus;
pub mod stylus_grid;
pub mod updates;

pub use keybindings::{GuestButton, KeyBinding, KeyBindings};

/// Community credits shared by the desktop and Android About screens.
pub const SPECIAL_THANKS: &[&str] = &[
    "Nekomo",
    "OLego",
    "TimofeyLednev",
    "Benoît (FX-man)",
    "Jérôme (SoldatGG)",
    "Tim (Firefly)",
    "Marat",
    "torrenia",
    "raptor264",
    "FannyBaws",
];

/// Errors returned by [`Library`] operations.
#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("Invalid game settings: {0}")]
    InvalidSettings(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not read catalogue {}: {source}", path.display())]
    InvalidCatalogue {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("the library catalogue changed; reopen the library and retry")]
    CatalogueChanged,
    #[error("launcher preference `{0}` changed; reopen settings and retry")]
    ConfigChanged(String),
    #[error("catalogue recovery incomplete; recovery files retained at {}: {source}", path.display())]
    ImportRecovery {
        path: PathBuf,
        #[source]
        source: Box<LibraryError>,
    },
    #[error("serde error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("cab error: {0}")]
    Cab(#[from] pocket_cab::CabError),
    #[error("could not import resource CAB {}: {source}", path.display())]
    ResourceCab {
        path: PathBuf,
        #[source]
        source: pocket_cab::CabError,
    },
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("rar error: {0}")]
    Rar(String),
    #[error("pe error: {0}")]
    Pe(String),
    #[error("game with id `{0}` not found")]
    NotFound(String),
    #[error("the cabinet does not contain any ARM PE32 executable")]
    NoExecutable,
    #[error("game name must not be empty")]
    InvalidName,
    #[error("invalid game id `{0}`")]
    InvalidId(String),
    #[error("file `{0}` is not an ARM PE32 executable")]
    NotArmPe(String),
    #[error("Cannot identify ARM system code in `{file}`; PE header declares {architecture} ({machine:#06x})")]
    WindowsCeSystemArchitecture {
        file: String,
        machine: u16,
        architecture: &'static str,
    },
    #[error("Windows installer `{0}` contains no Pocket PC CAB")]
    NoPocketPcCab(String),
    #[error(
        "`{0}` is a support library, not a game — import the .exe instead \
         and any DLLs next to it are picked up automatically"
    )]
    IsLibrary(String),
}

fn default_schema_version() -> u32 {
    1
}

/// User classification for a ZIP whose platform cannot be identified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamePlatform {
    Gizmondo,
    GizmondoShell,
    PocketPc,
    WindowsCe,
}

impl GamePlatform {
    pub fn storage_category(platform: Option<Self>) -> &'static str {
        match platform {
            Some(Self::WindowsCe) => "winceos",
            Some(Self::GizmondoShell) => "apps",
            _ => "games",
        }
    }

    fn is_gizmondo(self) -> bool {
        matches!(self, Self::Gizmondo | Self::GizmondoShell)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchOrigin {
    Library,
    Child,
}

/// Derived at launch, never persisted in the catalogue or a save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchDefaults {
    pub paths: GuestLaunchPaths,
    pub arguments: Option<String>,
}

/// Guest filesystem layout used by GUI launchers, including portable archives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestLaunchPaths {
    pub install_prefix: String,
    pub module_path: String,
    pub working_dir: String,
    pub save_prefix: String,
    /// Optional second name for the same writable data, never a new save ID.
    pub save_alias: Option<String>,
}

/// One installed game entry. Stored both inline in `library.json`
/// (for fast listing) and as a separate `game.json` inside the game
/// directory (for per-game settings and so the directory is
/// self-describing if a user copies it around).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<GamePlatform>,
    /// Stable identifier, derived from the source cab name. Used as
    /// the directory name. Always a-z 0-9 _ - .
    pub id: String,
    /// Human-readable name shown in the launcher.
    pub display_name: String,
    /// Optional one-line subtitle (provider / publisher).
    #[serde(default)]
    pub provider: Option<String>,
    /// Path to the main ARM `.exe` inside the extracted directory.
    /// Stored relative to `<library_root>/games/<id>/`.
    pub executable: PathBuf,
    /// Source cab basename, kept for display purposes.
    pub source_cab: String,
    /// WinCE installation directory recorded by the CAB, if available.
    #[serde(default)]
    pub install_dir: Option<String>,
    /// Every guest directory the CAB installs files into.
    #[serde(default)]
    pub install_dirs: Vec<String>,
    /// WinCE directory used by the game for save data, if the CAB records one.
    #[serde(default)]
    pub save_prefix: Option<String>,
    /// Registry values installed by the CAB before the first launch.
    #[serde(default)]
    pub registry: Vec<pocket_cab::SetupRegistryValue>,
    /// Best-effort UNIX timestamp of when the game was imported.
    #[serde(default)]
    pub imported_at: i64,
    /// Per-game runtime settings.
    #[serde(default, deserialize_with = "read_entry_settings")]
    pub settings: GameSettings,
    /// Launcher icon extracted from the executable's `RT_GROUP_ICON`
    /// resource, stored as a PNG relative to
    /// `<library_root>/games/<id>/`. `None` when the binary ships no
    /// icon, in which case frontends fall back to a placeholder.
    #[serde(default)]
    pub icon: Option<PathBuf>,
    /// Support libraries that were copied in alongside the executable,
    /// relative to `<library_root>/games/<id>/`.
    ///
    /// Purely informational — the emulator finds these by name at
    /// `LoadLibraryW` time because they sit in the same directory as
    /// the executable. Recorded so the launcher can tell the user that
    /// importing one `.exe` also brought in its satellite DLLs, and so
    /// a game directory stays self-describing.
    #[serde(default)]
    pub companions: Vec<PathBuf>,
}

/// Whether this entry is a Gizmondo card image.
///
/// ZIP repacks do not have a CAB install manifest, so the launcher detects
/// the card by an exact `GZxx######` directory, including empty serial
/// directories in repacks. Executable names alone do not identify a platform.
pub fn is_gizmondo_game(entry: &GameEntry, library_root: &Path) -> bool {
    is_gizmondo_at(entry, &entry.extracted_dir(library_root))
}

fn is_gizmondo_at(entry: &GameEntry, extracted: &Path) -> bool {
    if let Some(platform) = entry.platform {
        return platform.is_gizmondo();
    }
    entry.source_cab.starts_with("demo-card:")
        || entry.source_cab.starts_with("gzga-collection:")
        || is_gizmondo_title_id(&entry.id)
        || has_gizmondo_marker(extracted)
        || fs::File::open(
            extracted
                .parent()
                .unwrap_or(extracted)
                .join(&entry.executable),
        )
        .ok()
        .is_some_and(|mut f| {
            let mut header = [0; 8];
            f.read_exact(&mut header).is_ok() && pocket_pe::gizmondo::is_encrypted(&header)
        })
}

fn has_gizmondo_marker(root: &Path) -> bool {
    fn scan(dir: &Path, depth: usize) -> bool {
        // Some Gizmondo CAB/ZIP repacks add one or more wrapper directories
        // below `extracted`. Keep the marker test strict, but search a few
        // levels down so layouts such as
        // extracted\Battlestations_12092005\GZGA200038\GZGA200038
        // are recognised as Gizmondo titles.
        if depth > 4 {
            return false;
        }

        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() && !file_type.is_file() {
                continue;
            }

            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };

            if is_gizmondo_title_id(name) {
                return true;
            }

            if file_type.is_dir() && scan(&path, depth + 1) {
                return true;
            }
        }

        false
    }

    scan(root, 0)
}

fn is_gizmondo_title_id(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 10
        && bytes[..2].eq_ignore_ascii_case(b"GZ")
        && bytes[2..4].iter().all(|b| b.is_ascii_alphabetic())
        && bytes[4..].iter().all(|b| b.is_ascii_digit())
}

impl GameEntry {
    /// Device geometry used at launch and in library captions.
    pub fn resolved_screen_size(&self, root: &Path) -> (u32, u32) {
        if is_gizmondo_game(self, root) {
            return (320, 240);
        }
        if self.settings.screen == ScreenPref::Portrait {
            analysis::default_screen_size_cached(&self.launch_path(root))
        } else {
            self.settings.screen.size()
        }
    }

    /// Path to this game's directory, relative to the library root.
    pub fn relative_dir(&self) -> PathBuf {
        PathBuf::from(self.storage_category()).join(&self.id)
    }

    pub fn storage_category(&self) -> &'static str {
        GamePlatform::storage_category(self.platform)
    }

    pub fn is_gizmondo_shell(&self) -> bool {
        self.platform == Some(GamePlatform::GizmondoShell)
    }

    pub fn is_windows_ce(&self) -> bool {
        self.platform == Some(GamePlatform::WindowsCe)
    }

    /// Absolute path of the extracted launcher icon, if the executable
    /// carried one.
    pub fn icon_path(&self, library_root: &Path) -> Option<PathBuf> {
        let icon = self.icon.as_ref()?;
        Some(library_root.join(self.relative_dir()).join(icon))
    }

    /// Keep child executables within this installation relative to its game
    /// directory. An absolute reference cannot produce guest_launch_paths and
    /// would drop the install-prefix and save mounts on a CreateProcess relaunch.
    /// Executables outside this game retain the existing absolute launch path.
    pub fn child_executable_reference(&self, library_root: &Path, executable: &Path) -> PathBuf {
        let directory = library_root.join(self.relative_dir());
        let directory = directory.canonicalize().unwrap_or(directory);
        executable
            .strip_prefix(&directory)
            .map(PathBuf::from)
            .unwrap_or_else(|_| executable.to_path_buf())
    }

    /// Absolute path to the directory holding the extracted cab.
    pub fn extracted_dir(&self, library_root: &Path) -> PathBuf {
        library_root.join(self.relative_dir()).join("extracted")
    }

    /// Serial aliases serve flattened games, but must not hide a real card
    /// directory (Supernaturals keeps its marker in GZGA200099/GZGA200099).
    pub fn install_mount_dir(&self, library_root: &Path, prefix: &str) -> PathBuf {
        let extracted = self.extracted_dir(library_root);
        let parts: Vec<_> = prefix
            .split(['\\', '/'])
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() == 2
            && (parts[0].eq_ignore_ascii_case("SD Card")
                || parts[0].eq_ignore_ascii_case("Storage Card"))
            && is_gizmondo_title_id(parts[1])
        {
            if let Ok(entries) = fs::read_dir(&extracted) {
                if let Some(directory) = entries.flatten().find(|entry| {
                    entry.file_type().is_ok_and(|kind| kind.is_dir())
                        && entry
                            .file_name()
                            .to_string_lossy()
                            .eq_ignore_ascii_case(parts[1])
                }) {
                    return directory.path();
                }
            }
        }
        extracted
    }

    /// Include the original SDK card paths as well as catalogue variant IDs.
    /// Colors E3 is filed under GZGA800015 but still opens GZGA200015 paths.
    pub fn install_mounts(&self, library_root: &Path) -> Vec<(String, PathBuf)> {
        let extracted = self.extracted_dir(library_root);
        let install = self
            .guest_install_prefix()
            .filter(|_| self.source_cab.to_ascii_lowercase().ends_with(".cab"));
        let mut mounts: Vec<_> = self
            .install_dirs
            .iter()
            // A CAB subdirectory already present under the installed root is
            // reached through that root. Aliasing it back to the entire image
            // would shadow both its contents and the writable save layer.
            .filter(|prefix| {
                !install.as_ref().is_some_and(|root| {
                    prefix
                        .get(..root.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(root))
                        && backup::safe_path(&prefix[root.len()..].replace('\\', "/"))
                            .is_ok_and(|relative| extracted.join(relative).is_dir())
                })
            })
            .map(|prefix| (prefix.clone(), self.install_mount_dir(library_root, prefix)))
            .collect();
        let executable = self.executable_path(library_root);
        let mut roots = vec![extracted.clone()];
        if let Some(parent) = executable.parent().filter(|parent| *parent != extracted) {
            roots.push(parent.to_path_buf());
        }
        for root in roots {
            if let Ok(entries) = fs::read_dir(&root) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
                    if !is_gizmondo_title_id(&name) {
                        continue;
                    }
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    if !kind.is_file() && !kind.is_dir() {
                        continue;
                    }
                    let target = if kind.is_dir() {
                        entry.path()
                    } else {
                        root.clone()
                    };
                    for card in ["SD Card", "Storage Card"] {
                        let prefix = format!("\\{card}\\{name}\\");
                        if let Some((_, directory)) = mounts
                            .iter_mut()
                            .find(|(existing, _)| existing.eq_ignore_ascii_case(&prefix))
                        {
                            // A declared flattened-root fallback must not hide
                            // an actual marker beside a nested executable.
                            if *directory == extracted && target != extracted {
                                *directory = target.clone();
                            }
                        } else {
                            mounts.push((prefix, target.clone()));
                        }
                    }
                }
            }
        }
        // A repack can rename the marker directory to the ALT ID while its
        // executable still hardcodes the original card path. Hit & Myth's
        // GZGA900049/GZGA200049 marker is one such layout: marker discovery at
        // the extraction root alone cannot supply GZGA200049/data.
        let mut ids = vec![self.id.as_str()];
        for prefix in &self.install_dirs {
            let parts: Vec<_> = prefix
                .split(['\\', '/'])
                .filter(|part| !part.is_empty())
                .collect();
            if parts.len() == 2
                && (parts[0].eq_ignore_ascii_case("SD Card")
                    || parts[0].eq_ignore_ascii_case("Storage Card"))
            {
                ids.push(parts[1]);
            }
        }
        for id in ids {
            let Some(original) = gizmondo_titles::original_card_id(id) else {
                continue;
            };
            for card in ["SD Card", "Storage Card"] {
                let prefix = format!("\\{card}\\{original}\\");
                if !mounts
                    .iter()
                    .any(|(existing, _)| existing.eq_ignore_ascii_case(&prefix))
                {
                    let target = self.install_mount_dir(library_root, &prefix);
                    mounts.push((prefix, target));
                }
            }
        }
        mounts
    }

    /// A wrapped MultiBoot ZIP keeps its launcher and GZGA directories inside
    /// one wrapper. Mount that directory as the card, not the extraction root:
    /// rooted multiboot.hog reads must not rely on cross-directory fallback.
    pub fn gizmondo_card_root(&self, library_root: &Path) -> PathBuf {
        let extracted = self.extracted_dir(library_root);
        if self.source_cab.starts_with("demo-card:") {
            return extracted;
        }
        let executable = self.executable_path(library_root);
        let Some(parent) = executable.parent() else {
            return extracted;
        };
        if parent.starts_with(&extracted)
            && executable
                .file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("autorun.exe"))
            && fs::read_dir(parent).is_ok_and(|entries| {
                entries.flatten().any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .eq_ignore_ascii_case("multiboot.hog")
                        && entry.file_type().is_ok_and(|kind| kind.is_file())
                })
            })
        {
            parent.to_path_buf()
        } else {
            extracted
        }
    }

    /// Desktop and Android may attach a separate SD card while the executable remains
    /// installed in Flash Disk2 (GTShell). Keep this distinct from the original
    /// card layout used to derive the executable's guest module path.
    pub fn gizmondo_storage_card_root(&self, library_root: &Path) -> PathBuf {
        match self.settings.storage_card_dir.as_ref() {
            Some(directory) if directory.is_absolute() => directory.clone(),
            Some(directory) => library_root.join(directory),
            None if self.is_gizmondo_shell() => self
                .extracted_dir(library_root)
                .join(gizmondo_profile::CARD.archive),
            None => self.gizmondo_card_root(library_root),
        }
    }

    /// Preserve the executable's actual directory on a Gizmondo card.
    /// A flattened import can still use its declared install alias.
    pub fn gizmondo_guest_exe_path(&self, library_root: &Path) -> Option<String> {
        if self.is_gizmondo_shell() {
            let filename = self.executable.file_name()?.to_str()?;
            return Some(format!("{}{}", gizmondo_profile::FLASH2.guest, filename));
        }
        let executable = self.launch_path(library_root);
        let card = self.gizmondo_card_root(library_root);
        let relative = executable.strip_prefix(&card).ok()?;
        let parts: Vec<_> = relative
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<_>>()?;
        if parts.is_empty() || parts.iter().any(|p| *p == "..") {
            return None;
        }
        if parts.len() == 1 {
            if let Some(path) = self.guest_exe_path() {
                return Some(path);
            }
        }
        Some(format!("\\SD Card\\{}", parts.join("\\")))
    }

    pub fn save_dir(&self, library_root: &Path) -> PathBuf {
        library_root
            .join(self.relative_dir())
            .join(save_data::SAVE_DIR_NAME)
    }

    /// Alternative builds retain the original SDK's Flash Disk paths, but
    /// must not load another version's config/save format (Colors E3 crashes
    /// parsing the standard build's config.cfg before its main menu).
    pub fn gizmondo_flash_dir(&self, library_root: &Path) -> PathBuf {
        let alternative = gizmondo_titles::is_alternative(&self.id)
            || self.install_dirs.iter().any(|prefix| {
                let parts: Vec<_> = prefix
                    .split(['\\', '/'])
                    .filter(|part| !part.is_empty())
                    .collect();
                parts.len() == 2
                    && (parts[0].eq_ignore_ascii_case("SD Card")
                        || parts[0].eq_ignore_ascii_case("Storage Card"))
                    && gizmondo_titles::is_alternative(parts[1])
            });
        if alternative {
            self.save_dir(library_root).join("flash")
        } else {
            library_root.join("flash")
        }
    }

    /// Compute transient library defaults. Child processes receive their
    /// command line from CreateProcess, even when it is explicitly empty.
    pub fn launch_defaults(&self, root: &Path, origin: LaunchOrigin) -> Option<LaunchDefaults> {
        let paths = self.guest_launch_paths(root)?;
        let arguments = match origin {
            LaunchOrigin::Library
                if self.install_dir.is_none()
                    && !self.is_windows_ce()
                    && !is_gizmondo_game(self, root)
                    && Path::new(&self.source_cab)
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| {
                            ["zip", "rar"].iter().any(|e| ext.eq_ignore_ascii_case(e))
                        }) =>
            {
                portable_launch::arguments(&self.extracted_dir(root), &self.executable_path(root))
            }
            _ => None,
        };
        Some(LaunchDefaults { paths, arguments })
    }

    /// Absolute path to the main executable.
    pub fn executable_path(&self, library_root: &Path) -> PathBuf {
        library_root
            .join(self.relative_dir())
            .join(&self.executable)
    }

    /// Absolute path of the build to actually launch.
    ///
    /// [`Self::executable_path`] is the name the installer's shortcut
    /// pointed at; a cabinet that ships one build per 3D chip expects
    /// its setup DLL to have replaced that file at install time. See
    /// [`accelerated_renderer_build`].
    pub fn launch_path(&self, library_root: &Path) -> PathBuf {
        let exe = self.executable_path(library_root);
        if self.is_gizmondo_shell()
            && self.executable.parent()
                == Some(
                    Path::new("extracted")
                        .join(gizmondo_profile::FLASH2.archive)
                        .as_path(),
                )
        {
            let directory = library_root.join(self.relative_dir());
            let upper = self
                .save_dir(library_root)
                .join(gizmondo_profile::FLASH2.data);
            if pocket_cab::plain_path_below(&directory, &upper, true) {
                if let Some(overlay) = self
                    .executable
                    .file_name()
                    .and_then(|name| add_data::child(&upper, name).ok())
                {
                    if pocket_cab::plain_path_below(&directory, &overlay, false)
                        && gizmondo_profile::arm_pe(&overlay, false).unwrap_or(false)
                    {
                        return overlay;
                    }
                }
            }
        }
        if self.is_windows_ce() {
            if let Ok(relative) = self.executable.strip_prefix("extracted") {
                let overlay = self.save_dir(library_root).join("fs").join(relative);
                if overlay.is_file() && pocket_cab::plain_path_below(library_root, &overlay, false)
                {
                    return overlay;
                }
            }
        }
        if self.is_windows_ce() || self.settings.import_executable_selected {
            return exe;
        }
        // CPU-only devices keep the shortcut target. Under Unicorn the
        // selected compatibility driver chooses the same variant as its device.
        let mut manual = self.settings.gpu_compatibility_profile;
        if manual != gpu_profile::GpuCompatibilityProfile::Generic
            && is_gizmondo_game(self, library_root)
        {
            manual = gpu_profile::GpuCompatibilityProfile::Generic;
        }
        self.effective_pocketpc_profile(library_root)
            .driver(manual)
            .and_then(|driver| renderer_variant(&exe, driver))
            .unwrap_or(exe)
    }

    /// Guest directory the installer would have written this game to,
    /// normalised to exactly one trailing backslash (for example
    /// `"\\Program Files\\EA\\Spore v1.0.4\\"`).
    ///
    /// Games that keep their assets in one archive open it by absolute
    /// path -- Spore Origins asks for `<install dir>\data.vfs` -- so the
    /// extracted directory has to be mounted there as well as under the
    /// generic `\Program Files\` prefix. Without it the open fails and
    /// the game calls through the handle it never managed to store.
    pub fn guest_install_prefix(&self) -> Option<String> {
        let raw = self.install_dir.as_deref()?.trim();
        let trimmed = raw.trim_end_matches('\\');
        if trimmed.is_empty() {
            return None;
        }
        Some(format!("{trimmed}\\"))
    }

    /// Path `GetModuleFileNameW` should report for this game, derived
    /// from [`Self::guest_install_prefix`] and its path inside the extracted
    /// installation. Preserve subdirectories such as bin/: games resolve
    /// sibling resource directories relative to their executable.
    pub fn guest_exe_path(&self) -> Option<String> {
        self.executable_under_prefix(&self.guest_install_prefix()?)
    }

    fn executable_under_prefix(&self, prefix: &str) -> Option<String> {
        let relative = if self.is_windows_ce() {
            self.executable.strip_prefix("saves/fs").ok()
        } else {
            None
        }
        .or_else(|| self.executable.strip_prefix("extracted").ok())
        .unwrap_or(&self.executable);
        let parts: Vec<_> = relative
            .components()
            .map(|component| match component {
                std::path::Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect::<Option<_>>()?;
        if parts.is_empty() {
            return None;
        }
        Some(format!("{prefix}{}", parts.join("\\")))
    }

    /// ZIP/loose Pocket PC applications have no CAB install directory. Give
    /// them a normal application namespace and the same writable overlay as
    /// installed applications. Preserve the archive-relative executable path.
    /// Gizmondo cards without a CAB keep their existing SD/Flash Disk layout.
    pub fn guest_launch_paths(&self, library_root: &Path) -> Option<GuestLaunchPaths> {
        let install_prefix = if self.is_windows_ce() {
            Some("\\".to_owned())
        } else {
            self.guest_install_prefix()
        }
        .or_else(|| {
            (self.install_dir.is_none() && !is_gizmondo_game(self, library_root))
                .then(|| "\\Program Files\\Game\\".to_string())
        })?;
        let mut module_path = self.executable_under_prefix(&install_prefix)?;
        let mut save_alias = None;
        // Re-evaluate the retained manifest so existing imports benefit as well.
        if self.source_cab.to_ascii_lowercase().ends_with(".cab")
            && !self.is_windows_ce()
            && !is_gizmondo_game(self, library_root)
            && self
                .install_dirs
                .iter()
                .any(|d| cab_defaults::private_windows_dir(d))
        {
            let extracted = self.extracted_dir(library_root);
            if let Some(prefix) =
                cab_defaults::installed_payload_dir(&extracted, &module_path, &self.install_dirs)
            {
                module_path = self.executable_under_prefix(&prefix)?;
                if self.save_prefix.is_none() {
                    save_alias = Some(prefix);
                }
            }
        }
        let working_dir = module_path.rsplit_once('\\')?.0.to_string() + "\\";
        let save_prefix = self
            .guest_save_prefix()
            .unwrap_or_else(|| install_prefix.clone());
        Some(GuestLaunchPaths {
            install_prefix,
            module_path,
            working_dir,
            save_prefix,
            save_alias,
        })
    }

    /// CAB application-data directories need writable per-game storage
    /// over the original files, even when the CAB has no SaveDir value.
    pub fn application_data_mounts(&self, library_root: &Path) -> Vec<(String, PathBuf)> {
        let save_prefix = self
            .guest_launch_paths(library_root)
            .map(|paths| paths.save_prefix);
        let mut mounts: Vec<_> = self
            .install_dirs
            .iter()
            .filter_map(|prefix| {
                if save_prefix.as_ref().is_some_and(|save| {
                    save.trim_end_matches('\\')
                        .eq_ignore_ascii_case(prefix.trim_end_matches('\\'))
                }) {
                    return None;
                }
                let prefix = prefix.trim_matches('\\');
                let (root, suffix) = prefix.split_once('\\')?;
                if !root.eq_ignore_ascii_case("Application Data") {
                    return None;
                }
                let relative = backup::safe_path(&suffix.replace('\\', "/")).ok()?;
                let path = self
                    .save_dir(library_root)
                    .join("application-data")
                    .join(relative);
                Some((format!("\\{prefix}\\"), path))
            })
            .collect();

        // CABs can install a DLL in Windows and create application shortcuts
        // later. Keep the Programs folder private to this installation, without
        // granting write access to the rest of the system directory.
        const PROGRAMS: &str = r"\Windows\Start Menu\Programs\";
        if self.source_cab.to_ascii_lowercase().ends_with(".cab")
            && self.install_dirs.iter().any(|dir| {
                matches!(
                    dir.trim_matches('\\').to_ascii_lowercase().as_str(),
                    "windows" | r"windows\start menu" | r"windows\start menu\programs"
                )
            })
            && !save_prefix.as_deref().is_some_and(|save| {
                save.trim_end_matches('\\')
                    .eq_ignore_ascii_case(PROGRAMS.trim_end_matches('\\'))
            })
        {
            mounts.push((
                PROGRAMS.to_owned(),
                self.save_dir(library_root).join("programs"),
            ));
        }
        mounts
    }

    pub fn my_documents_uses_separate_directory(&self, library_root: &Path) -> bool {
        self.guest_launch_paths(library_root).is_none_or(|paths| {
            !paths
                .save_prefix
                .trim_end_matches('\\')
                .eq_ignore_ascii_case(r"\My Documents")
        })
    }

    pub fn guest_save_prefix(&self) -> Option<String> {
        self.save_prefix
            .clone()
            .or_else(|| self.guest_install_prefix())
    }
}

/// Source of the PocketPC accelerometer readings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TiltInput {
    #[default]
    Accelerometer,
    LeftRight,
    FourDirections,
}

impl TiltInput {
    pub const ALL: [Self; 3] = [Self::Accelerometer, Self::LeftRight, Self::FourDirections];

    pub fn label(self) -> &'static str {
        match self {
            Self::Accelerometer => "Use physical accelerometer",
            Self::LeftRight => "Simulate left/right tilt with arrows",
            Self::FourDirections => "Simulate tilt in four directions with arrows",
        }
    }
}

/// Host accelerometer to directional keys; independent of the emulated device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccelerometerArrows {
    #[default]
    Disabled,
    Low,
    Medium,
    High,
}
impl AccelerometerArrows {
    pub const ALL: [Self; 4] = [Self::Disabled, Self::Low, Self::Medium, Self::High];
    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Low => "Low sensitivity",
            Self::Medium => "Medium sensitivity",
            Self::High => "High sensitivity",
        }
    }
    pub fn enabled(self) -> bool {
        self != Self::Disabled
    }
}

/// Pocket PC motion output. Stick reuses relative aiming, never grid bindings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccelerometerOutput {
    #[default]
    Arrows,
    Stick,
}
impl AccelerometerOutput {
    pub fn label(self) -> &'static str {
        match self {
            Self::Arrows => "Arrows",
            Self::Stick => "Stick",
        }
    }
}

pub use pocket_kernel::EglSurfaceFormat;

fn deserialize_egl_surface_format<'de, D>(deserializer: D) -> Result<EglSurfaceFormat, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StoredFormat {
        Format(EglSurfaceFormat),
        Legacy(bool),
    }

    Ok(match StoredFormat::deserialize(deserializer)? {
        StoredFormat::Format(format) => format,
        StoredFormat::Legacy(true) => EglSurfaceFormat::Rgba8888Only,
        StoredFormat::Legacy(false) => EglSurfaceFormat::Auto,
    })
}

/// Runtime settings stored per game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameSettings {
    /// None lets an existing shell profile inherit the old radio preference once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gtshell: Option<gizmondo_profile::Settings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gtshell_identity: Option<gizmondo_profile::ProfileIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_ce: Option<windows_ce::Profile>,
    /// Optional Gizmondo SD Card/Storage Card host directory for both frontends.
    /// Relative paths resolve against the library root; None keeps the imported card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_card_dir: Option<PathBuf>,
    /// None inherits the emulator ceiling; explicit overrides are limited to 60 fps.
    #[serde(default, deserialize_with = "frame_rate::deserialize_game_limit")]
    pub frame_rate_limit: Option<FrameRateLimit>,
    /// Host presentation filter, independent of the emulated display.
    #[serde(default = "default_upscale_filter")]
    pub upscale_filter: String,
    /// Filename in the shared shader library. Empty means disabled.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_shader: String,
    /// Optional game-specific draw edits. Applied at session start.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub graphics_pack: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub shader_parameters: shader_preset::Values,
    /// Display-relative arrows hold fixed touch zones; left-stick tilt controls position.
    #[serde(default)]
    pub pocketpc_touch_steering: bool,
    #[serde(default)]
    pub pocketpc_tilt_input: Option<TiltInput>,
    #[serde(default)]
    pub accelerometer_arrows: AccelerometerArrows,
    #[serde(default)]
    pub accelerometer_output: AccelerometerOutput,
    /// None migrates the legacy touch-steering checkbox without changing old games.
    #[serde(default)]
    pub pocketpc_controls: Option<stylus_grid::ControlsMode>,
    /// Desktop physical keyboard override. Unset follows the imported platform.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_keyboard_input: Option<bool>,
    /// Exchange action/application button slots and the corresponding physical input bindings.
    #[serde(default)]
    pub pocketpc_swap_button_groups: bool,
    /// Optional version reported to Pocket PC applications, independent of CE images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pocketpc_version: Option<windows_ce::PocketPcVersion>,
    /// Smartphone keypad mapping for PocketPC logical buttons.
    /// Retain the existing serialized key so enabled game settings keep their choice.
    #[serde(default)]
    pub pocketpc_phone_softkeys: bool,
    #[serde(default)]
    pub pocketpc_stylus_grid: stylus_grid::StylusGrid,
    /// Empty strings inherit the emulated PocketPC device identity. Ignored on Gizmondo.
    #[serde(default)]
    pub pocketpc_owner_name: String,
    #[serde(default)]
    pub pocketpc_device_name: String,
    #[serde(default)]
    pub pocketpc_device_id: String,
    /// Optional raw Preset ID override, hexadecimal; takes precedence over the ASCII name.
    #[serde(default)]
    pub pocketpc_preset_id: String,
    /// Readable OEM model and OS family returned by SystemParametersInfoW.
    #[serde(default)]
    pub pocketpc_oem_info: String,
    /// Optional decimal srand seed override, for reproducible legacy requests.
    /// Emulator compatibility policy, not a hardware identity field.
    #[serde(default)]
    pub pocketpc_random_seed: String,
    #[serde(default)]
    pub pocketpc_platform_type: String,
    /// Emulate a portrait LCD with positive column pitch and negative vertical pitch.
    #[serde(default)]
    pub pocketpc_gapi_columns: bool,
    /// EGL surface formats offered to the game.
    #[serde(
        default,
        alias = "pocketpc_egl_rgba8888_only",
        deserialize_with = "deserialize_egl_surface_format"
    )]
    pub egl_surface_format: EglSurfaceFormat,
    /// Device selected for this native Pocket PC game.
    #[serde(default)]
    pub pocketpc_profile: gpu_profile::PocketPcProfile,
    /// Manual driver retained while a historical profile is active.
    #[serde(default)]
    pub gpu_compatibility_profile: gpu_profile::GpuCompatibilityProfile,
    #[serde(default)]
    pub import_executable_selected: bool,
    /// Which CPU backend the user prefers for this game.
    #[serde(default)]
    pub cpu_backend: CpuBackendPref,
    /// Maximum number of host-resumed slices per run; zero means unlimited.
    #[serde(default = "default_max_slices")]
    pub max_slices: u64,
    /// Instructions per slice budget passed to the CPU.
    #[serde(default = "default_instructions_per_slice")]
    pub instructions_per_slice: u64,
    /// Emulated display geometry. Smartphone builds are shipped for a
    /// specific screen and query it once at start-up, so a landscape
    /// title rendered into a portrait framebuffer comes out clipped.
    #[serde(default)]
    pub screen: ScreenPref,
    /// How far to turn the *presented* frame before it reaches the
    /// user. Presentation only — the guest still renders into the
    /// geometry [`Self::screen`] asked for, and stylus coordinates are
    /// un-rotated on the way back in.
    ///
    /// This is the setting for a landscape game that ships as a
    /// portrait build. Plenty of Pocket PC titles laid a landscape
    /// scene out inside the stock 240x320 panel and expected the user
    /// to turn the device; forcing `screen` to 320x240 instead makes
    /// them lay out against geometry they never shipped against, and
    /// some break outright. Leaving the guest at 240x320 and turning
    /// the presented frame a quarter turn is what actually works.
    #[serde(default)]
    pub rotation: RotationPref,
    /// Touch D-pad and directional analog-stick sensitivity, per game.
    #[serde(default)]
    pub dpad_deadzone: DpadDeadzone,
}

/// Digital D-pad contacts stay direct; these thresholds apply to analog sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DpadDeadzone {
    Small,
    Medium,
    #[default]
    Large,
}
impl DpadDeadzone {
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];
    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "Small (sensitive)",
            Self::Medium => "Medium",
            Self::Large => "Large (precise)",
        }
    }
    pub fn touch_radius(self) -> f32 {
        match self {
            Self::Small => 0.16,
            Self::Medium => 0.305,
            Self::Large => 0.45,
        }
    }
    pub fn stick_threshold(self, held: bool) -> f32 {
        let (press, release) = match self {
            Self::Small => (0.35, 0.20),
            Self::Medium => (0.60, 0.35),
            Self::Large => (0.75, 0.50),
        };
        if held {
            release
        } else {
            press
        }
    }
}

// Both the catalogue and backup manifests used display_shader for packs.
fn read_entry_settings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<GameSettings, D::Error> {
    let mut settings = GameSettings::deserialize(d)?;
    if settings
        .display_shader
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("phgfx"))
    {
        let legacy = std::mem::take(&mut settings.display_shader);
        if settings.graphics_pack.is_empty() {
            settings.graphics_pack = legacy;
        }
        settings.shader_parameters.clear();
    }
    Ok(settings)
}

impl GameSettings {
    /// Rotate only the picture. The console controls keep their native axes.
    pub fn presentation_rotation(&self, gizmondo: bool) -> RotationPref {
        if gizmondo && self.screen == ScreenPref::Qvga {
            RotationPref::Cw90
        } else {
            self.rotation
        }
    }

    /// Whether this game has custom settings besides its presentation filter.
    pub fn has_custom_settings(&self, config: &LauncherConfig) -> bool {
        let standard = Self {
            cpu_backend: config.default_cpu_backend,
            upscale_filter: self.upscale_filter.clone(),
            // Saving the explicit Normal control mode is equivalent to its default.
            pocketpc_controls: self
                .pocketpc_controls
                .filter(|mode| *mode == stylus_grid::ControlsMode::Normal),
            ..Self::default()
        };
        *self != standard
    }

    pub fn effective_frame_rate_limit(&self, config: &LauncherConfig) -> Option<u32> {
        self.frame_rate_limit
            .unwrap_or(config.frame_rate_limit)
            .fps()
    }

    pub fn effective_direct_keyboard(&self, is_windows_ce: bool) -> bool {
        self.direct_keyboard_input.unwrap_or(is_windows_ce)
    }

    /// Desktop launch copy only. Do not persist these temporary control choices.
    pub fn apply_direct_keyboard_controls(&mut self) {
        self.pocketpc_phone_softkeys = false;
        self.pocketpc_swap_button_groups = false;
        self.set_controls_mode(stylus_grid::ControlsMode::Normal);
        self.pocketpc_tilt_input = Some(TiltInput::Accelerometer);
        self.accelerometer_arrows = AccelerometerArrows::Disabled;
    }

    pub fn effective_tilt_input(&self, config: &LauncherConfig) -> TiltInput {
        if self.accelerometer_arrows.enabled() {
            TiltInput::Accelerometer
        } else {
            self.pocketpc_tilt_input
                .unwrap_or(config.pocketpc_tilt_input)
        }
    }

    pub fn effective_tilt_axes(
        &self,
        config: &LauncherConfig,
    ) -> Option<pocket_kernel::accelerometer::TiltAxes> {
        use pocket_kernel::accelerometer::TiltAxes;
        match self.effective_tilt_input(config) {
            TiltInput::Accelerometer => None,
            TiltInput::LeftRight => Some(TiltAxes::Horizontal),
            TiltInput::FourDirections => Some(TiltAxes::Both),
        }
    }

    pub fn controls_mode(&self) -> stylus_grid::ControlsMode {
        self.pocketpc_controls
            .unwrap_or(if self.pocketpc_touch_steering {
                stylus_grid::ControlsMode::Zones
            } else {
                stylus_grid::ControlsMode::Normal
            })
    }
    pub fn set_controls_mode(&mut self, mode: stylus_grid::ControlsMode) {
        self.pocketpc_controls = Some(mode);
        self.pocketpc_touch_steering = mode == stylus_grid::ControlsMode::Zones;
    }

    pub fn validate_pocketpc_identity(&self) -> Result<(), String> {
        if self.pocketpc_owner_name.contains('\0')
            || self.pocketpc_owner_name.encode_utf16().count() > 255
        {
            return Err("Owner name must contain at most 255 UTF-16 characters and no NUL".into());
        }
        if self.pocketpc_device_name.contains('\0')
            || !self.pocketpc_device_name.is_ascii()
            || self.pocketpc_device_name.len() > 4096
        {
            return Err(
                "PocketPC device name must use ASCII without NUL (maximum 4096 bytes)".into(),
            );
        }
        if !self.pocketpc_random_seed.is_empty()
            && (!self
                .pocketpc_random_seed
                .bytes()
                .all(|b| b.is_ascii_digit())
                || self.pocketpc_random_seed.parse::<u32>().is_err())
        {
            return Err(
                "Random seed must be empty or a decimal integer from 0 to 4294967295".into(),
            );
        }
        for text in [&self.pocketpc_oem_info, &self.pocketpc_platform_type] {
            if text.contains('\0') || text.encode_utf16().count() > 255 {
                return Err("OEM model and platform type must contain at most 255 UTF-16 characters and no NUL".into());
            }
        }
        let preset = &self.pocketpc_preset_id;
        if preset.len() > 8192
            || !preset.len().is_multiple_of(2)
            || !preset.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Preset ID must use hexadecimal byte pairs (maximum 4096 bytes)".into());
        }
        let id = &self.pocketpc_device_id;
        if id.len() > 8192
            || !id.len().is_multiple_of(2)
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("PocketPC ID must use hexadecimal byte pairs (maximum 4096 bytes)".into());
        }
        Ok(())
    }
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            gtshell: None,
            gtshell_identity: None,
            windows_ce: None,
            storage_card_dir: None,
            frame_rate_limit: None,
            upscale_filter: default_upscale_filter(),
            display_shader: String::new(),
            graphics_pack: String::new(),
            shader_parameters: Default::default(),
            pocketpc_touch_steering: false,
            pocketpc_tilt_input: None,
            accelerometer_arrows: AccelerometerArrows::Disabled,
            accelerometer_output: AccelerometerOutput::Arrows,
            pocketpc_controls: None,
            direct_keyboard_input: None,
            pocketpc_swap_button_groups: false,
            pocketpc_version: None,
            pocketpc_phone_softkeys: false,
            pocketpc_stylus_grid: Default::default(),
            pocketpc_owner_name: String::new(),
            pocketpc_device_name: String::new(),
            pocketpc_device_id: String::new(),
            pocketpc_preset_id: String::new(),
            pocketpc_oem_info: String::new(),
            pocketpc_random_seed: String::new(),
            pocketpc_platform_type: String::new(),
            pocketpc_gapi_columns: false,
            egl_surface_format: EglSurfaceFormat::Auto,
            pocketpc_profile: Default::default(),
            gpu_compatibility_profile: Default::default(),
            import_executable_selected: false,
            cpu_backend: CpuBackendPref::default(),
            max_slices: default_max_slices(),
            instructions_per_slice: default_instructions_per_slice(),
            screen: ScreenPref::default(),
            rotation: RotationPref::default(),
            dpad_deadzone: DpadDeadzone::default(),
        }
    }
}

/// Quarter-turn applied to the presented frame, shared by every
/// frontend so a game rotated on the desktop is rotated on Android
/// too.
///
/// The angles are clockwise, named the way a user thinks about them
/// ("turn the picture 90° right"), and the frontends are responsible
/// for applying the *inverse* rotation to pointer input — see
/// `pocket-desktop`'s `rotated_pointer_to_game` and the Android
/// `GameActivity.mapTouchToGame`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RotationPref {
    #[default]
    None,
    /// 90° clockwise — the one a portrait-rendered landscape game needs.
    Cw90,
    Half,
    /// 90° counter-clockwise.
    Ccw90,
}

impl RotationPref {
    pub fn label(self) -> &'static str {
        match self {
            RotationPref::None => "0\u{b0}",
            RotationPref::Cw90 => "90\u{b0} clockwise",
            RotationPref::Half => "180\u{b0}",
            RotationPref::Ccw90 => "90\u{b0} counter-clockwise",
        }
    }

    /// Degrees clockwise, which is what the Android renderer wants.
    pub fn degrees(self) -> u32 {
        match self {
            RotationPref::None => 0,
            RotationPref::Cw90 => 90,
            RotationPref::Half => 180,
            RotationPref::Ccw90 => 270,
        }
    }

    /// True when the turn swaps width and height.
    pub fn is_quarter_turn(self) -> bool {
        matches!(self, RotationPref::Cw90 | RotationPref::Ccw90)
    }

    pub const ALL: [RotationPref; 4] = [
        RotationPref::None,
        RotationPref::Cw90,
        RotationPref::Half,
        RotationPref::Ccw90,
    ];
}

/// Emulated display geometry for one game.
///
/// A GAPI game asks the OS for the screen size once (`GetSystemMetrics`
/// / `GXGetDisplayProperties`) and lays its whole HUD out around the
/// answer, so this has to be right before the first frame. The default
/// is the classic 240x320 Pocket PC portrait panel; Smartphone ports
/// built for a landscape device — Asphalt 2 3D's Motorola Q9 build, for
/// one — need 320x240 or their menus and speedometer are cut off at the
/// right edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScreenPref {
    /// 240x320 portrait (Pocket PC / most Smartphone builds).
    #[default]
    Portrait,
    /// Explicit QVGA override; Portrait remains the legacy automatic default.
    Qvga,
    /// 320x240 landscape (Motorola Q / other landscape Smartphones).
    Landscape,
    /// 176x220 — the small Smartphone panel.
    SmallPortrait,
    /// 240x400 WQVGA Pocket PC display.
    Wqvga,
    /// 400x240 landscape WQVGA Pocket PC display.
    WqvgaLandscape,
    /// 480x640 VGA Pocket PC display.
    Vga,
    /// 640x480 landscape VGA Pocket PC display.
    VgaLandscape,
    /// 480x800 WVGA Windows Phone display.
    Wvga,
    /// 800x480 WVGA landscape display.
    WvgaLandscape,
    /// 480x320 — the Handheld PC / H/PC landscape panel.
    ///
    /// Windows CE's bundled applets (Solitaire among them) are H/PC
    /// class and lay their UI out against this geometry. Launching
    /// them at the 240x320 Pocket PC default leaves the window
    /// clipped, so they need their own entry rather than being
    /// squeezed into `Landscape`.
    Hpc,
    /// 320x480 portrait HVGA.
    Hvga,
}

impl ScreenPref {
    pub const ALL: [Self; 12] = [
        Self::Portrait,
        Self::Qvga,
        Self::Landscape,
        Self::SmallPortrait,
        Self::Wqvga,
        Self::WqvgaLandscape,
        Self::Hvga,
        Self::Vga,
        Self::VgaLandscape,
        Self::Wvga,
        Self::WvgaLandscape,
        Self::Hpc,
    ];

    pub fn is_landscape(self) -> bool {
        let (width, height) = self.size();
        width > height
    }

    /// Legacy QVGA entries use a portrait framebuffer behind the landscape LCD.
    /// The serialized "portrait" value is Auto, not an explicit QVGA request.
    pub fn gizmondo_size(self) -> (u32, u32) {
        if self == Self::Qvga {
            self.size()
        } else {
            Self::Landscape.size()
        }
    }

    /// Keep a VGA display selected by an Auto launcher when its helper
    /// lacks HI_RES_AWARE. This is a launch-only copy, not a catalog change.
    /// Leave Auto on smaller displays so a high-resolution child can still
    /// opt in. Explicit profiles retain their original orientation policy.
    pub fn for_child_display(self, width: u32, height: u32) -> Self {
        match (self, width, height) {
            (Self::Portrait, 480, 640) => Self::Vga,
            (Self::Portrait, 640, 480) => Self::VgaLandscape,
            _ => self,
        }
    }

    /// CEUX/HI_RES_AWARE is the Windows Mobile declaration that a program
    /// accepts native high-resolution coordinates. Use a VGA device for that
    /// declaration; keep legacy QVGA for unmarked software. Explicit profiles
    /// always win. Gizmondo callers use their own native default.
    pub fn resolve_image(self, image: Option<&pocket_pe::LoadedImage>) -> (u32, u32) {
        if self != Self::Portrait {
            return self.size();
        }
        if image.is_some_and(pocket_pe::LoadedImage::high_resolution_aware) {
            Self::Vga.size()
        } else {
            Self::Portrait.size()
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ScreenPref::Portrait => "Automatic (PocketPC/WinMobile)",
            ScreenPref::Qvga => "240x320 (QVGA portrait)",
            ScreenPref::Landscape => "320x240 (landscape)",
            ScreenPref::SmallPortrait => "176x220 (small)",
            ScreenPref::Hvga => "320x480 (HVGA portrait)",
            ScreenPref::Wqvga => "240x400 (WQVGA portrait)",
            ScreenPref::WqvgaLandscape => "400x240 (WQVGA landscape)",
            ScreenPref::Vga => "480x640 (VGA portrait)",
            ScreenPref::VgaLandscape => "640x480 (VGA landscape)",
            ScreenPref::Wvga => "480x800 (WVGA portrait)",
            ScreenPref::WvgaLandscape => "800x480 (WVGA landscape)",
            ScreenPref::Hpc => "480x320 (Handheld PC)",
        }
    }

    /// `(width, height)` in pixels.
    pub fn size(self) -> (u32, u32) {
        match self {
            ScreenPref::Portrait | ScreenPref::Qvga => (240, 320),
            ScreenPref::Landscape => (320, 240),
            ScreenPref::SmallPortrait => (176, 220),
            ScreenPref::Hvga => (320, 480),
            ScreenPref::Wqvga => (240, 400),
            ScreenPref::WqvgaLandscape => (400, 240),
            ScreenPref::Vga => (480, 640),
            ScreenPref::VgaLandscape => (640, 480),
            ScreenPref::Wvga => (480, 800),
            ScreenPref::WvgaLandscape => (800, 480),
            ScreenPref::Hpc => (480, 320),
        }
    }
}

fn default_max_slices() -> u64 {
    // Interactive play ends on Stop or guest exit, not an accumulated
    // dispatch count. Jump polls its frame clock in a busy loop and can
    // consume the old 50-million budget in under a minute of normal play.
    // Explicit saved limits remain available for bounded diagnostic runs.
    0
}

fn default_instructions_per_slice() -> u64 {
    1_000_000
}

/// User preference for the CPU backend. `Unicorn` is the only backend
/// that actually executes ARM code — `Stub` is trace-only and cannot
/// run a real game. Both frontends default to `Unicorn` and only fall
/// back to `Stub` when the user explicitly picks it (e.g. for API
/// tracing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CpuBackendPref {
    Stub,
    #[default]
    Unicorn,
}

impl CpuBackendPref {
    pub fn label(self) -> &'static str {
        match self {
            CpuBackendPref::Stub => "Stub (trace-only)",
            CpuBackendPref::Unicorn => "Unicorn (ARM)",
        }
    }
}

fn default_gles_internal_resolution() -> u8 {
    1
}

fn default_gpu_renderer() -> bool {
    true
}

/// Hexadecimal opaque identifiers. A blank platform uses the persistent device registry.
fn default_device_preset_id() -> String {
    "506F636B6574484C452D57696E4345".into()
}
fn default_gizmondo_preset_id() -> String {
    // Confirmed in the Gizmondo OAL: UTF-16LE "Gizmondo", including NUL.
    "470069007A006D006F006E0064006F000000".into()
}

fn default_gizmondo_platform_id() -> String {
    "AD0D71F3E65E5B9A47E4773478FA926B".into()
}
fn identity_revision() -> u8 {
    1
}

/// Persistent global configuration. Lives at
/// `<library_root>/config.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherConfig {
    /// Opt in to approximate native ARM scalar VFP arithmetic on launch.
    #[serde(default)]
    pub experimental_vfp: bool,
    /// Default presentation ceiling for games that inherit emulator settings.
    #[serde(default)]
    pub frame_rate_limit: FrameRateLimit,
    /// Desktop window swap synchronization. Applied when the window is created.
    #[serde(default = "default_desktop_vsync")]
    pub desktop_vsync: bool,

    #[serde(default)]
    pub gizmondo_real_speed: bool,
    #[serde(default)]
    pub pocketpc_tilt_input: TiltInput,
    #[serde(default = "default_recording_format")]
    pub recording_format: String,
    /// Video recording JPEG quality preset: low, medium or high.
    #[serde(default = "default_recording_quality")]
    pub recording_quality: String,
    #[serde(default = "default_device_preset_id")]
    pub device_preset_id: String,
    #[serde(default = "String::new")]
    pub device_platform_id: String,
    #[serde(default = "default_gizmondo_preset_id")]
    pub gizmondo_preset_id: String,
    #[serde(default = "default_gizmondo_platform_id")]
    pub gizmondo_platform_id: String,
    #[serde(default)]
    pub gizmondo_identity_revision: u8,
    /// Host GPU rendering for GLES 1.x is enabled by default.
    #[serde(default = "default_gpu_renderer")]
    pub gpu_renderer: bool,
    /// Host-only GLES resolution policy. Values 1–7 are stable across releases.
    #[serde(default = "default_gles_internal_resolution")]
    pub gles_internal_resolution: u8,
    /// One-time first-import setup completion, independent for each platform.
    #[serde(default)]
    pub first_import_setup: import_setup::Completed,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Default CPU backend used when importing a new game.
    #[serde(default)]
    pub default_cpu_backend: CpuBackendPref,
    /// Default verbosity level (0..=3).
    #[serde(default)]
    pub verbosity: u8,
    /// Append missing API reports beside the main launcher log.
    #[serde(skip_deserializing, default = "default_log_unimplemented_apis")]
    pub log_unimplemented_apis: bool,
    #[serde(default)]
    pub bluetooth_enabled: bool,
    /// Allow CAM1 to acquire the host camera, only after the guest starts it.
    #[serde(default)]
    pub camera_enabled: bool,
    /// Allow GPS1 to subscribe to the host location service.
    #[serde(default)]
    pub gps_enabled: bool,
    /// Allow PAL1 and Gizmondo shell status to read host telephony state.
    #[serde(default)]
    pub telephony_enabled: bool,
    #[serde(default)]
    pub simulated_radio_enabled: bool,
    /// Explicit simulated GPS on Windows and Android, independent of host permission.
    #[serde(default)]
    pub gps_fixed_enabled: bool,
    /// Pick a simulated fix within 800 m of the Eiffel Tower at launch or explicit refresh.
    #[serde(default)]
    pub gps_fixed_random: bool,
    #[serde(default)]
    pub gps_fixed_latitude: f64,
    #[serde(default)]
    pub gps_fixed_longitude: f64,
    /// Bridge Gizmondo GPRS shell requests to the configured host transport.
    #[serde(default = "default_gprs_enabled")]
    pub gprs_enabled: bool,
    /// Replacement origin for Colors Turf War; missing/blank values use the public server.
    #[serde(
        default = "default_colors_server_url",
        deserialize_with = "deserialize_colors_server_url"
    )]
    pub colors_server_url: String,
    /// Optional explicit device ID for separate multiplayer test installations.
    #[serde(default)]
    pub colors_terminal_id: String,
    /// Global Colors text language; unavailable translations fall back to English.
    #[serde(default = "default_colors_language")]
    pub colors_language: String,
    /// Desktop smoothing filter, remembered across sessions.
    /// Last folder the user picked a `.cab` from. Used to remember
    /// the file dialog start directory.
    #[serde(default)]
    pub last_import_dir: Option<PathBuf>,
    /// Render a j2me-loader-style FPS counter on top of the
    /// in-game framebuffer. Defaults to `true` so a freshly
    /// installed launcher shows the counter out of the box; users
    /// who find it distracting can switch it off in launcher
    /// settings.
    #[serde(default = "default_show_fps")]
    pub show_fps: bool,
    #[serde(default)]
    pub show_ips: bool,
    #[serde(default)]
    pub show_cpu_gpu: bool,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default = "default_fullscreen_mode")]
    pub fullscreen_mode: String,
    #[serde(default = "default_orientation")]
    pub orientation: String,
    /// Host key → guest button map, shared by both frontends.
    ///
    /// Lives in the global config rather than per game: a user rebinds
    /// the D-pad to match their keyboard once, not once per title.
    #[serde(default)]
    pub keybindings: KeyBindings,
    /// Optional per-profile long actions; a matching short action waits for release.
    #[serde(default)]
    pub long_press_bindings: input_gestures::LongPressBindings,
    /// Per-profile guest overrides. Null explicitly unbinds an input.
    #[serde(default)]
    pub short_press_bindings: std::collections::BTreeMap<String, Option<GuestButton>>,
    #[serde(default)]
    pub stylus_stick: stylus::StylusBindings,
    /// Physical controller inputs, independent of keyboard bindings.
    #[serde(default = "keybindings::default_gamepad_bindings")]
    pub gamepad_bindings: std::collections::BTreeMap<String, GuestButton>,
    /// Desktop host action, independent of guest Piano 5 / VK_F11.
    #[serde(default = "keybindings::default_gamepad_fullscreen")]
    pub gamepad_fullscreen: Option<String>,
    /// Show the `Backend: … / Running…` status line under the game.
    ///
    /// It is a debug read-out, and on a phone in landscape it eats a
    /// row of pixels the game could have used, so it can be switched
    /// off. Defaults to `true` to keep the existing look.
    #[serde(default = "default_show_backend_log")]
    pub show_backend_log: bool,
    /// Opacity of the Android on-screen control pad, `0.1..=1.0`.
    ///
    /// A game that draws its own HUD near the bottom of the panel
    /// (JumpyBall's score line, for one) is hidden behind an opaque
    /// pad once the pad overlays the surface in landscape, so the user
    /// can fade it.
    #[serde(default = "default_controls_opacity")]
    pub controls_opacity: f32,
    /// Android-wide size of the PocketPC D-pad and stylus stick only.
    #[serde(default)]
    pub android_pocketpc_controls_size: PocketPcControlsSize,
    /// Global Android PocketPC touch arrangement, independent of target size.
    #[serde(default)]
    pub android_pocketpc_touch_layout: PocketPcTouchLayout,
    /// Android-wide size of the Gizmondo D-pad and action buttons.
    #[serde(default)]
    pub android_gizmondo_controls_size: PocketPcControlsSize,
    /// Allow Android Gizmondo controls to overlay the full game viewport.
    #[serde(default)]
    pub android_gizmondo_maximize_screen: bool,
}

fn default_log_unimplemented_apis() -> bool {
    true
}
fn default_colors_language() -> String {
    "english".into()
}

/// Colors is selected by card identity, never by a user-editable display name.
pub fn is_colors_game(game: &GameEntry, root: &Path) -> bool {
    game_gizmondo_title_id(game, root).is_some_and(|id| {
        id.eq_ignore_ascii_case("GZGA200015") || id.eq_ignore_ascii_case("GZGA270015")
    })
}

/// Languages physically available beside this Colors installation's strings.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ColorsLanguage {
    pub id: &'static str,
    pub label: &'static str,
}

pub fn colors_languages(game: &GameEntry, root: &Path) -> Vec<ColorsLanguage> {
    if !is_colors_game(game, root) {
        return Vec::new();
    }
    let exe = game.executable_path(root);
    let Some(directory) = exe.parent() else {
        return Vec::new();
    };
    let card_root = game.gizmondo_card_root(root);
    let mut directories = vec![directory.to_path_buf()];
    // Walk up only inside this card, never into another installed variant.
    {
        let card = card_root;
        let mut parent = directory;
        while parent != card && parent.starts_with(&card) {
            let Some(next) = parent.parent() else {
                break;
            };
            directories.push(next.to_path_buf());
            parent = next;
        }
    }
    for directory in directories {
        let names: Vec<_> = fs::read_dir(directory)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .map(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase())
            .collect();
        let mut languages = Vec::new();
        for (id, label, extensions) in [
            ("english", "English", &["eng"][..]),
            ("french", "French", &["fre", "fra"][..]),
            ("german", "German", &["ger", "deu"][..]),
            ("italian", "Italian", &["ita"][..]),
            ("spanish", "Spanish", &["spa", "esp"][..]),
        ] {
            if extensions.iter().any(|extension| {
                names
                    .iter()
                    .filter(|name| **name == format!("bstrings.{extension}"))
                    .count()
                    == 1
            }) {
                languages.push(ColorsLanguage { id, label });
            }
        }
        if !languages.is_empty() {
            return languages;
        }
    }
    Vec::new()
}

/// One-language cards start directly; unavailable preferences fall back to English.
pub fn colors_launch_language(game: &GameEntry, root: &Path, preferred: &str) -> &'static str {
    let languages = colors_languages(game, root);
    if languages.len() == 1 {
        return languages[0].id;
    }
    languages
        .iter()
        .find(|language| language.id == preferred)
        .or_else(|| languages.iter().find(|language| language.id == "english"))
        .or_else(|| languages.first())
        .map_or("english", |language| language.id)
}

fn default_colors_server_url() -> String {
    "https://vps-50cdd0fc.vps.ovh.ca".to_owned()
}

fn deserialize_colors_server_url<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    Ok(if value.trim().is_empty() {
        default_colors_server_url()
    } else {
        value
    })
}

fn default_gprs_enabled() -> bool {
    true
}
fn default_upscale_filter() -> String {
    "none".into()
}

fn default_recording_format() -> String {
    "mp4".into()
}

fn default_recording_quality() -> String {
    "medium".into()
}

fn default_show_fps() -> bool {
    true
}

fn default_show_backend_log() -> bool {
    true
}

fn default_controls_opacity() -> f32 {
    1.0
}

fn default_orientation() -> String {
    "auto".to_string()
}

fn default_fullscreen_mode() -> String {
    "with_controls".to_string()
}

impl LauncherConfig {
    /// Decode the stable resolution policy into a multiplier and surface scope.
    pub fn gles_resolution_selection(&self) -> (u8, bool) {
        match self.gles_internal_resolution {
            2 => (2, true),
            3 => (2, false),
            4 => (3, false),
            5 => (4, false),
            6 => (3, true),
            7 => (4, true),
            _ => (1, false),
        }
    }

    pub fn set_gles_resolution_selection(&mut self, scale: u8, all: bool) {
        self.gles_internal_resolution = match (scale, all) {
            (2, true) => 2,
            (2, false) => 3,
            (3, false) => 4,
            (4, false) => 5,
            (3, true) => 6,
            (4, true) => 7,
            _ => 1,
        };
    }

    /// Effective PocketPC stylus keyboard inputs are unavailable to per-game grids.
    /// Explicit guest overrides free an old direction key for another purpose.
    pub fn stylus_keyboard_reserved(&self, key: &str) -> bool {
        let id = input_gestures::binding_key(false, false, key);
        if let Some(binding) = self.short_press_bindings.get(&id) {
            return *binding == Some(GuestButton::StylusClick);
        }
        if self.long_press_bindings.contains_key(&id) {
            return false;
        }
        keybindings::keyboard_button_for_profile(&self.keybindings, key, false)
            == Some(GuestButton::StylusClick)
            || self
                .stylus_stick
                .keyboard
                .iter()
                .any(|keys| keys.iter().any(|k| keybindings::keys_match(k, key)))
    }

    pub fn gamepad_toggles_fullscreen(&self, control: &str) -> bool {
        // Preserve an existing custom guest binding when upgrading old configs.
        self.gamepad_fullscreen.as_deref() == Some(control)
            && !self.gamepad_bindings.contains_key(control)
    }
}

fn default_desktop_vsync() -> bool {
    true
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            experimental_vfp: false,
            frame_rate_limit: FrameRateLimit::Fps60,
            desktop_vsync: true,
            gizmondo_real_speed: false,
            pocketpc_tilt_input: TiltInput::default(),
            recording_quality: default_recording_quality(),
            recording_format: default_recording_format(),
            device_preset_id: default_device_preset_id(),
            device_platform_id: String::new(),
            gizmondo_preset_id: default_gizmondo_preset_id(),
            gizmondo_platform_id: default_gizmondo_platform_id(),
            gizmondo_identity_revision: identity_revision(),
            gpu_renderer: true,
            gles_internal_resolution: 1,
            first_import_setup: Default::default(),
            schema_version: 1,
            default_cpu_backend: CpuBackendPref::default(),
            verbosity: 1,
            log_unimplemented_apis: default_log_unimplemented_apis(),
            bluetooth_enabled: true,
            camera_enabled: true,
            gps_enabled: true,
            telephony_enabled: false,
            simulated_radio_enabled: false,
            gps_fixed_enabled: false,
            gps_fixed_random: false,
            gps_fixed_latitude: 0.,
            gps_fixed_longitude: 0.,
            gprs_enabled: default_gprs_enabled(),
            colors_server_url: default_colors_server_url(),
            colors_terminal_id: String::new(),
            colors_language: default_colors_language(),
            last_import_dir: None,
            show_fps: default_show_fps(),
            show_ips: false,
            show_cpu_gpu: false,
            fullscreen: false,
            fullscreen_mode: default_fullscreen_mode(),
            orientation: default_orientation(),
            keybindings: KeyBindings::default(),
            long_press_bindings: Default::default(),
            short_press_bindings: Default::default(),
            stylus_stick: Default::default(),
            gamepad_bindings: keybindings::default_gamepad_bindings(),
            gamepad_fullscreen: keybindings::default_gamepad_fullscreen(),
            show_backend_log: default_show_backend_log(),
            controls_opacity: default_controls_opacity(),
            android_pocketpc_controls_size: PocketPcControlsSize::Normal,
            android_pocketpc_touch_layout: PocketPcTouchLayout::Classic,
            android_gizmondo_controls_size: PocketPcControlsSize::Normal,
            android_gizmondo_maximize_screen: false,
        }
    }
}

/// Android-only arrangement of the existing PocketPC inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PocketPcTouchLayout {
    #[default]
    Classic,
    Controller,
}

/// Android touch target sizes; guest display and input bindings are unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PocketPcControlsSize {
    #[default]
    Normal,
    Big,
}

/// Top-level handle to an on-disk PocketHLE library.
///
/// An independent view of the catalogue and one launcher profile.
#[derive(Debug)]
pub struct Library {
    profile: LauncherProfile,
    root: PathBuf,
    library: LibraryFile,
    config: LauncherConfig,
    saved_catalogue: std::sync::Mutex<serde_json::Value>,
    saved_config: std::sync::Mutex<serde_json::Value>,
}

impl Clone for Library {
    fn clone(&self) -> Self {
        Self {
            profile: self.profile,
            root: self.root.clone(),
            library: self.library.clone(),
            config: self.config.clone(),
            saved_catalogue: std::sync::Mutex::new(self.saved_catalogue().clone()),
            saved_config: std::sync::Mutex::new(self.saved_config().clone()),
        }
    }
}

/// An import extracted off the UI thread, without changing installed games.
/// Dropping it cancels the operation and deletes its private staging directory.
#[derive(Debug)]
pub struct PreparedImport {
    staging: tempfile::TempDir,
    target_root: PathBuf,
    profile: LauncherProfile,
    zip_source: bool,
    entries: Vec<GameEntry>,
    updates: Vec<GameEntry>,
    cabinet_choices: Vec<InstallerCabinetChoice>,
    executable_choices: Vec<ImportExecutableChoice>,
}

#[derive(Debug, Serialize)]
pub struct ImportExecutableChoice {
    pub id: String,
    pub display_name: String,
    pub executables: Vec<PathBuf>,
}

fn import_executable_choices(
    root: &Path,
    entries: &[GameEntry],
    updates: &[GameEntry],
) -> Vec<ImportExecutableChoice> {
    entries
        .iter()
        .filter_map(|entry| {
            if is_gizmondo_game(entry, root)
                || updates
                    .iter()
                    .any(|old| old.id == entry.id && old.platform == Some(GamePlatform::Gizmondo))
            {
                return None;
            }
            let directory = root.join(entry.relative_dir());
            let mut executables = launch_executables_in(&directory).ok()?;
            if executables.len() < 2 {
                return None;
            }
            if let Some(index) = executables
                .iter()
                .position(|path| *path == entry.executable)
            {
                executables.swap(0, index);
            }
            Some(ImportExecutableChoice {
                id: entry.id.clone(),
                display_name: entry.display_name.clone(),
                executables,
            })
        })
        .collect()
}

fn launch_executables_in(directory: &Path) -> std::io::Result<Vec<PathBuf>> {
    let extracted = directory.join("extracted");
    if !pocket_cab::plain_path_below(directory, &extracted, true) {
        return Ok(Vec::new());
    }
    Ok(import_tree_files(&extracted)?
        .into_iter()
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                && is_guest_exe(path)
        })
        .filter_map(|path| path.strip_prefix(directory).ok().map(Path::to_path_buf))
        .collect())
}

/// A Gizmondo card's Autorun takes priority over the generic largest-EXE
/// rule. The root wins over a first-level card directory.
fn gizmondo_autorun(directory: &Path) -> Option<PathBuf> {
    launch_executables_in(directory)
        .ok()?
        .into_iter()
        .filter(|path| {
            path.components().count() <= 3
                && path
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("autorun.exe"))
        })
        .min_by(|left, right| {
            left.components()
                .count()
                .cmp(&right.components().count())
                .then_with(|| left.cmp(right))
        })
}

/// A CPU cabinet offered by an installer, with matching CPU-neutral resources.
#[derive(Debug, Clone, Serialize)]
pub struct InstallerCabinetChoice {
    pub index: usize,
    pub name: String,
    pub architecture: String,
    #[serde(skip)]
    path: PathBuf,
    #[serde(skip)]
    resources: Vec<PathBuf>,
    #[serde(skip)]
    addon_target: Option<(GameEntry, PathBuf)>,
}

/// Next decision for a sequential import wizard. Recompute it after every
/// selection because choosing a platform can change the remaining choices.
/// Batch callers can still inspect the individual lists directly.
#[derive(serde::Serialize, Debug, PartialEq, Eq)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum ImportReview {
    Cabinet,
    Platform { id: String, name: String },
    CeProfile { id: String, name: String },
    Executable,
    Update,
    Ready,
}

impl PreparedImport {
    pub fn next_review(&self) -> ImportReview {
        if !self.cabinet_choices().is_empty() {
            return ImportReview::Cabinet;
        }
        if let Some((id, name)) = self.platform_choices().into_iter().next() {
            return ImportReview::Platform { id, name };
        }
        if let Some((id, name)) = self.ce_profile_choices().into_iter().next() {
            return ImportReview::CeProfile { id, name };
        }
        if !self.executable_choices().is_empty() {
            return ImportReview::Executable;
        }
        if !self.updates().is_empty() {
            return ImportReview::Update;
        }
        ImportReview::Ready
    }
    pub fn executable_choices(&self) -> &[ImportExecutableChoice] {
        &self.executable_choices
    }

    pub fn choose_executable(&mut self, id: &str, index: usize) -> bool {
        let Some(position) = self
            .executable_choices
            .iter()
            .position(|choice| choice.id == id)
        else {
            return false;
        };
        let Some(executable) = self.executable_choices[position].executables.get(index) else {
            return false;
        };
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        entry.executable = executable.clone();
        entry.settings.import_executable_selected = true;
        self.executable_choices.remove(position);
        true
    }

    pub fn cabinet_choices(&self) -> &[InstallerCabinetChoice] {
        &self.cabinet_choices
    }

    pub fn choose_cabinet(&mut self, index: usize) -> Result<(), LibraryError> {
        let choice = self
            .cabinet_choices
            .iter()
            .find(|c| c.index == index)
            .ok_or_else(|| LibraryError::InvalidId("Unknown installer cabinet selection".into()))?;
        let target = Library::open_with_profile(&self.target_root, self.profile)?;
        let mut provisional = Library::open_with_profile(self.staging.path(), self.profile)?;
        provisional.config = target.config.clone();
        import_installer_choice(&mut provisional, choice)?;
        let entries = provisional.games().to_vec();
        let mut updates = Vec::new();
        for entry in &entries {
            if let Some(previous) = target.previous_import(&entry.id, &entry.source_cab)? {
                updates.push(previous);
            }
        }
        self.executable_choices =
            import_executable_choices(self.staging.path(), &entries, &updates);
        self.entries = entries;
        self.updates = updates;
        self.cabinet_choices.clear();
        Ok(())
    }

    /// Ask only for unresolved ZIP games, not CABs or already classified updates.
    pub fn platform_choices(&self) -> Vec<(String, String)> {
        if !self.zip_source {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|entry| {
                entry.platform.is_none()
                    && !entry.source_cab.to_ascii_lowercase().ends_with(".cab")
                    && !is_gizmondo_game(entry, self.staging.path())
                    && !self
                        .updates
                        .iter()
                        .any(|old| old.id == entry.id && old.platform.is_some())
            })
            .map(|entry| (entry.id.clone(), entry.display_name.clone()))
            .collect()
    }
    pub fn choose_platform(&mut self, id: &str, platform: GamePlatform) -> bool {
        // Complete CE filesystems are staged by windows_ce::prepare before this
        // prompt. Relabelling an arbitrary EXE would create an unbootable device
        // and move no files into its owned namespace.
        if !matches!(platform, GamePlatform::Gizmondo | GamePlatform::PocketPc) {
            return false;
        }
        if !self.platform_choices().iter().any(|(key, _)| key == id) {
            return false;
        }
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        entry.platform = Some(platform);
        if platform == GamePlatform::Gizmondo {
            self.executable_choices.retain(|choice| choice.id != id);
        }
        true
    }

    pub fn ce_profile_choices(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .filter(|e| e.is_windows_ce() && e.settings.windows_ce.is_none())
            .map(|e| (e.id.clone(), e.display_name.clone()))
            .collect()
    }

    pub fn choose_ce_profile(&mut self, id: &str, profile: windows_ce::Profile) -> bool {
        let Some(e) = self
            .entries
            .iter_mut()
            .find(|e| e.id == id && e.is_windows_ce())
        else {
            return false;
        };
        e.settings.windows_ce = Some(profile);
        e.display_name = profile.label().into();
        true
    }

    pub fn entries(&self) -> &[GameEntry] {
        &self.entries
    }

    pub fn updates(&self) -> &[GameEntry] {
        &self.updates
    }
}

/// Standard clients (including Android/CLI) use this default config file.
pub const CONFIG_FILE_NAME: &str = "config.json";

/// A per-library runtime profile; never a process-global or Cargo feature.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LauncherProfile {
    #[default]
    Standard,
    SteamDeck,
}
impl LauncherProfile {
    pub fn config_file_name(self) -> &'static str {
        match self {
            Self::Standard => CONFIG_FILE_NAME,
            Self::SteamDeck => "config-steamdeck.json",
        }
    }
}

/// Resolve the default library root, in the order the desktop
/// launcher has always used:
///
/// 1. the `POCKETHLE_LIBRARY` environment variable,
/// 2. `<documents>/PocketHLE-Reborn`,
/// 3. the PocketHLE-Reborn project data directory (XDG / `%APPDATA%`),
/// 4. `./pockethle-library` as a last resort.
///
/// Lives here rather than in a frontend so the CLI's `import` command
/// and the GUI always agree on which library they are touching.
pub fn default_library_root() -> PathBuf {
    if let Some(p) = std::env::var_os("POCKETHLE_LIBRARY") {
        return PathBuf::from(p);
    }
    if let Some(dirs) = directories::UserDirs::new() {
        if let Some(docs) = dirs.document_dir() {
            return migrate_default_root(docs.join("PocketHLE"), docs.join("PocketHLE-Reborn"));
        }
    }
    if let (Some(old), Some(new)) = (
        directories::ProjectDirs::from("ai", "PocketHLE", "PocketHLE"),
        directories::ProjectDirs::from("ai", "PocketHLE", "PocketHLE-Reborn"),
    ) {
        return migrate_default_root(old.data_dir().to_owned(), new.data_dir().to_owned())
            .join("library");
    }
    PathBuf::from("./pockethle-library")
}

fn migrate_default_root(old: PathBuf, new: PathBuf) -> PathBuf {
    use std::io::ErrorKind;

    match fs::symlink_metadata(&new) {
        Ok(_) => return new,
        Err(error) if error.kind() != ErrorKind::NotFound => return old,
        Err(_) => {}
    }
    match fs::symlink_metadata(&old) {
        Err(error) if error.kind() == ErrorKind::NotFound => new,
        Ok(metadata) if metadata.is_dir() => match fs::rename(&old, &new) {
            Ok(()) => new,
            // Another process may have moved the same library first.
            Err(_) if !old.exists() && new.is_dir() => new,
            Err(_) => old,
        },
        _ => old,
    }
}

#[cfg(test)]
#[test]
fn migrates_default_library_once_without_merging_directories() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("PocketHLE");
    let new = temp.path().join("PocketHLE-Reborn");
    assert_eq!(migrate_default_root(old.clone(), new.clone()), new);
    fs::create_dir_all(old.join("games")).unwrap();
    fs::write(old.join("games").join("save"), b"save").unwrap();
    assert_eq!(migrate_default_root(old.clone(), new.clone()), new);
    assert!(!old.exists());
    assert_eq!(fs::read(new.join("games").join("save")).unwrap(), b"save");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("library.json"), b"legacy").unwrap();
    assert_eq!(migrate_default_root(old.clone(), new.clone()), new);
    assert_eq!(fs::read(old.join("library.json")).unwrap(), b"legacy");
}

impl Library {
    /// Prepare any supported source once. The ordinary importers run in an
    /// isolated library, so their ZIP classification and executable selection
    /// are exactly the same as a normal import, including collections.
    pub fn prepare_import(&self, path: impl AsRef<Path>) -> Result<PreparedImport, LibraryError> {
        use std::io::Read;
        let path = path.as_ref();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            if let Some(pending) = gizmondo_profile::prepare(self, path)? {
                return Ok(pending);
            }
        }
        if let Some(pending) = windows_ce::prepare(self, path)? {
            return Ok(pending);
        }
        let staging = tempfile::Builder::new()
            .prefix(".pending-import-")
            .tempdir_in(self.root.join("games"))?;
        let mut provisional = Library::open_with_profile(staging.path(), self.profile)?;
        provisional.config = self.config.clone();
        let mut signature = [0; 4];
        let count = fs::File::open(path)?.read(&mut signature)?;
        let ext = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let zip_source = count == 4 && signature[..2] == *b"PK" || ext == "zip";
        let installer_cabinets = if signature == *b"MSCF"
            || (signature[..2] == *b"MZ"
                && !sniff_pe(path)
                    .ok()
                    .flatten()
                    .is_some_and(|pe| pe.is_supported_guest()))
            || (zip_source && is_desktop_cab_bundle(path)?)
        {
            stage_installer_cabinets(path, staging.path(), self)?
        } else {
            None
        };
        if let Some(choices) = installer_cabinets.as_ref().filter(|c| c.len() > 1) {
            return Ok(PreparedImport {
                target_root: self.root.clone(),
                profile: self.profile,
                zip_source: false,
                entries: Vec::new(),
                updates: Vec::new(),
                cabinet_choices: choices.clone(),
                executable_choices: Vec::new(),
                staging,
            });
        }
        let _imported = if let Some(choices) = installer_cabinets {
            let choice = choices
                .first()
                .ok_or_else(|| LibraryError::NoPocketPcCab(path.display().to_string()))?;
            vec![import_installer_choice(&mut provisional, choice)?]
        } else if zip_source {
            provisional.import_zip_single(path)?
        } else {
            let entry = if signature == *b"MSCF" || ext == "cab" {
                provisional.import_cab(path)?
            } else if ext == "vhd" {
                provisional.import_vhd(path)?
            } else if signature == *b"Rar!" || ext == "rar" {
                provisional.import_rar(path)?
            } else {
                provisional.import_exe(path)?
            };
            vec![entry.clone()]
        };
        // Nested installers/RAR wrappers may import more than the first entry
        // returned by their compatibility API. Publish every prepared game.
        let entries = provisional.games().to_vec();
        let mut updates = Vec::new();
        for entry in &entries {
            let source = entry
                .source_cab
                .strip_prefix("gzga-collection:")
                .unwrap_or(&entry.source_cab);
            if let Some(previous) = self.previous_import(&entry.id, source)? {
                updates.push(previous);
            }
        }
        let executable_choices = import_executable_choices(staging.path(), &entries, &updates);
        Ok(PreparedImport {
            staging,
            target_root: self.root.clone(),
            profile: self.profile,
            zip_source,
            entries,
            updates,
            cabinet_choices: Vec::new(),
            executable_choices,
        })
    }

    /// Publish only after the frontend's update confirmation. Re-read current
    /// preferences and saves; do not overwrite changes made during the dialog.
    pub fn apply_prepared_import(
        &mut self,
        pending: PreparedImport,
        allow_updates: bool,
    ) -> Result<Vec<GameEntry>, LibraryError> {
        if !pending.ce_profile_choices().is_empty() {
            return Err(LibraryError::InvalidSettings(
                "Choose a Windows CE profile before importing".into(),
            ));
        }
        if !pending.cabinet_choices.is_empty() {
            return Err(LibraryError::NoPocketPcCab(
                "Choose an installer cabinet before importing".into(),
            ));
        }
        if pending.target_root != self.root || pending.profile != self.profile {
            return Err(LibraryError::InvalidId(
                "import belongs to another library or profile".into(),
            ));
        }
        let mut prepared = Vec::new();
        for mut entry in pending.entries {
            let source = entry
                .source_cab
                .strip_prefix("gzga-collection:")
                .unwrap_or(&entry.source_cab);
            let previous = if entry.is_windows_ce() {
                None
            } else {
                self.previous_import(&entry.id, source)?
            };
            if let Some(previous) = &previous {
                if !allow_updates || !pending.updates.iter().any(|game| game.id == previous.id) {
                    return Err(LibraryError::InvalidId(format!(
                        "update confirmation required for {}",
                        previous.display_name
                    )));
                }
            }
            let directory = pending.staging.path().join(entry.relative_dir());
            if previous.is_some() {
                let incoming_saves = directory.join(save_data::SAVE_DIR_NAME);
                if incoming_saves.exists() && !entry.is_gizmondo_shell() {
                    fs::remove_dir_all(incoming_saves)?;
                }
            }
            let selected = entry.settings.import_executable_selected;
            if previous.is_none() {
                entry.settings.gpu_compatibility_profile = Default::default();
            }
            self.preserve_import_preferences(&mut entry, previous.as_ref(), &directory)?;
            if pending.zip_source
                && entry.platform == Some(GamePlatform::Gizmondo)
                && !entry.settings.import_executable_selected
                && !entry.source_cab.starts_with("gzga-collection:")
            {
                if let Some(executable) =
                    gizmondo_autorun(&directory).filter(|path| *path != entry.executable)
                {
                    entry.executable = executable;
                    entry.icon = extract_icon_png(&directory, &directory.join(&entry.executable));
                }
            }
            if selected {
                entry.icon =
                    extract_icon_png(&directory, &directory.join(&entry.executable)).or(entry.icon);
            }
            write_json(&directory.join("game.json"), &entry)?;
            prepared.push((entry, directory, previous));
        }
        self.publish_staged_imports(pending.staging, prepared, None)
    }

    /// Open the library rooted at `root`, creating the directory and
    /// default `library.json` / `config.json` if they don't exist.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, LibraryError> {
        Self::open_with_profile(root, LauncherProfile::Standard)
    }

    /// Open one settings profile while sharing the game catalogue.
    pub fn open_with_profile(
        root: impl Into<PathBuf>,
        profile: LauncherProfile,
    ) -> Result<Self, LibraryError> {
        let root = root.into();
        let config_file = root.join(profile.config_file_name());
        fs::create_dir_all(&root)?;
        fs::create_dir_all(root.join("games"))?;

        let _lock = lock_catalogue(&root)?;
        let catalogue = root.join("library.json");
        // A new library must support Merge backup restore before any import.
        // An existing but unreadable catalogue must be left available for recovery.
        let library = match read_catalogue(&catalogue) {
            Ok(library) => library,
            Err(LibraryError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                let library = LibraryFile::default();
                write_json(&catalogue, &library)?;
                library
            }
            Err(error) => return Err(error),
        };
        let mut config = read_or_default::<LauncherConfig>(&config_file)?;
        if !config_file.exists() {
            write_json(&config_file, &config)?;
        }
        if config.gizmondo_identity_revision == 0 {
            config.gizmondo_platform_id = default_gizmondo_platform_id();
            config.gizmondo_identity_revision = identity_revision();
            write_json(&config_file, &config)?;
        }
        if profile == LauncherProfile::Standard
            && keybindings::migrate_legacy_pc_gamepad_layout(
                &mut config.gamepad_bindings,
                &mut config.gamepad_fullscreen,
            )
        {
            write_json(&config_file, &config)?;
        }
        let mut this = Self {
            profile,
            root,
            saved_catalogue: std::sync::Mutex::new(serde_json::to_value(&library)?),
            saved_config: std::sync::Mutex::new(serde_json::to_value(&config)?),
            library,
            config,
        };
        this.migrate_gtshell_identities()?;
        this.migrate_legacy_entries()?;
        Ok(this)
    }

    fn migrate_gtshell_identities(&mut self) -> Result<(), LibraryError> {
        let missing: Vec<_> = self
            .library
            .games
            .iter()
            .filter(|game| game.is_gizmondo_shell() && game.settings.gtshell_identity.is_none())
            .map(|game| (game.id.clone(), game.settings.clone()))
            .collect();
        for (id, mut settings) in missing {
            settings.gtshell_identity = Some(gizmondo_profile::ProfileIdentity::generate()?);
            self.update_settings_locked(&id, settings)?;
        }
        Ok(())
    }

    /// Upgrade game entries and global config persisted by older
    /// versions of PocketHLE so they are usable under the current
    /// defaults.
    ///
    /// * `cpu_backend = Stub` is bumped to `Unicorn`. Stub is
    ///   trace-only — it never executes ARM instructions, so any
    ///   pre-#8 game crashes with "guest jumped to unmapped address
    ///   0x00000000" out of the box, which is exactly the failure
    ///   mode users hit before this migration existed.
    /// * Nonzero `max_slices <= 1_048_576` is bumped to the current default
    ///   (50M). The legacy 1024 default was effectively a smoke
    ///   test and timed out long before the title screen. Zero explicitly
    ///   means unlimited and must survive reopening a GTShell profile.
    /// * The global `default_cpu_backend` is also flipped from
    ///   `Stub` to `Unicorn` so freshly imported games pick a
    ///   backend that actually runs.
    ///
    /// Both the in-memory state and the on-disk `game.json` /
    /// `library.json` / `config.json` are updated so subsequent
    /// launches see the migrated values. Migration is silent when
    /// no changes are needed.
    fn migrate_legacy_entries(&mut self) -> Result<(), LibraryError> {
        let mut next = self.library.clone();
        let mut changed = Vec::new();
        for game in &mut next.games {
            let mut migrated = false;
            // Older CAB imports persisted the unexpanded parent step in
            // every mount. Repair only guest prefixes, never move save data.
            if let Some((old, dir)) = game.install_dir.as_deref().and_then(|old| {
                let dir = pocket_cab::normalized_program_dir(old)?;
                (dir != r"\Program Files\").then_some((old, dir))
            }) {
                let old_prefix = format!("{}\\", old.trim_end_matches('\\'));
                for mount in &mut game.install_dirs {
                    if let Some(suffix) = mount.strip_prefix(&old_prefix) {
                        *mount = format!("{dir}{suffix}");
                    }
                }
                game.install_dir = Some(dir);
                migrated = true;
            }
            // Upgrade ID placeholders and corrected catalogue names.
            // Other user-edited names are preserved.
            let title_candidate = is_gizmondo_title_id(&game.display_name)
                || [
                    "Copilot Navigation 2005",
                    "Copilot UK",
                    "Catapult (may 2005)",
                    "Agaju (oct 2005)",
                    "Agaju (october 2005)",
                ]
                .iter()
                .any(|name| game.display_name.eq_ignore_ascii_case(name));
            if let Some(id) = title_candidate
                .then(|| game_gizmondo_title_id(game, &self.root))
                .flatten()
            {
                let corrected_date = match id.as_str() {
                    "GZAP200001" => ["Copilot Navigation 2005", "Copilot UK"]
                        .iter()
                        .any(|old| game.display_name.eq_ignore_ascii_case(old)),
                    "GZGA900069" => game
                        .display_name
                        .eq_ignore_ascii_case("Catapult (may 2005)"),
                    "GZGA800056" => ["Agaju (oct 2005)", "Agaju (october 2005)"]
                        .iter()
                        .any(|old| game.display_name.eq_ignore_ascii_case(old)),
                    _ => false,
                };
                if game.display_name.eq_ignore_ascii_case(&id) || corrected_date {
                    if let Some(title) = gizmondo_titles::lookup(&id) {
                        game.display_name = title.to_owned();
                        migrated = true;
                    }
                }
            }
            if game.settings.cpu_backend == CpuBackendPref::Stub {
                game.settings.cpu_backend = CpuBackendPref::Unicorn;
                migrated = true;
            }
            if game.settings.max_slices != 0 && game.settings.max_slices <= 1_048_576 {
                game.settings.max_slices = default_max_slices();
                migrated = true;
            }
            if migrated {
                changed.push(game.id.clone());
                log::info!(
                    "migrated legacy game entry {}: backend=Unicorn, max_slices={}",
                    game.id,
                    game.settings.max_slices,
                );
            }
        }
        let mut config_changed = false;
        if self.config.default_cpu_backend == CpuBackendPref::Stub {
            self.config.default_cpu_backend = CpuBackendPref::Unicorn;
            config_changed = true;
        }
        // A `config.json` written before a button existed lists every
        // other button, so `#[serde(default)]` cannot help: the map
        // deserialises fine and is simply missing an entry. Fill it in
        // rather than leaving the new button dead.
        let buttons_before = self.config.keybindings.bindings.len();
        self.config.keybindings.fill_missing_buttons();
        if self.config.keybindings.bindings.len() != buttons_before {
            config_changed = true;
        }
        let clamped = self.config.controls_opacity.clamp(0.1, 1.0);
        if clamped != self.config.controls_opacity {
            self.config.controls_opacity = clamped;
            config_changed = true;
        }
        if !changed.is_empty() {
            next.games
                .sort_by(|a, b| a.display_name.cmp(&b.display_name));
            let manifests: Vec<_> = next
                .games
                .iter()
                .filter(|game| changed.contains(&game.id))
                .collect();
            self.publish_metadata(
                &next,
                &manifests,
                config_changed
                    .then(|| serde_json::to_value(&self.config))
                    .transpose()?
                    .as_ref(),
            )?;
            self.library = next;
        } else if config_changed {
            write_json(
                &self.root.join(self.profile.config_file_name()),
                &self.config,
            )?;
        }
        if config_changed {
            *self.saved_config() = serde_json::to_value(&self.config)?;
        }
        Ok(())
    }

    /// Runtime settings profile used by this handle and its background work.
    pub fn profile(&self) -> LauncherProfile {
        self.profile
    }

    /// Library root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// All known games, sorted by display name.
    pub fn games(&self) -> &[GameEntry] {
        &self.library.games
    }

    /// Look up one game by id.
    pub fn get(&self, id: &str) -> Option<&GameEntry> {
        self.library.games.iter().find(|g| g.id == id)
    }

    /// Edit game metadata and publish it with [`Library::save`].
    /// The stable id and storage directory remain owned by the import path.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut GameEntry> {
        self.library.games.iter_mut().find(|g| g.id == id)
    }

    /// Read-only view of the global launcher config.
    pub fn config(&self) -> &LauncherConfig {
        &self.config
    }

    /// Mutable view of the global launcher config. The caller is
    /// responsible for calling [`Library::save_config`] when finished.
    pub fn config_mut(&mut self) -> &mut LauncherConfig {
        &mut self.config
    }

    /// Import a Pocket PC `.CAB` into the library.
    ///
    /// Returns the freshly created [`GameEntry`]. The cab is extracted
    /// into `<library_root>/games/<id>/extracted/`, where `<id>` is
    /// derived from the source cab's filename. Prepare the replacement
    /// before removing an existing installation with the same id.
    pub fn import_cab(&mut self, cab_path: impl AsRef<Path>) -> Result<&GameEntry, LibraryError> {
        self.import_cab_with_resources(cab_path.as_ref(), &[])
    }

    fn import_cab_with_resources(
        &mut self,
        cab_path: &Path,
        resources: &[PathBuf],
    ) -> Result<&GameEntry, LibraryError> {
        let source_cab = cab_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown.cab".to_string());
        let id = archive_id(cab_path);
        if id.is_empty() {
            return Err(LibraryError::InvalidId(source_cab));
        }
        let games_dir = self.root.join("games");
        fs::create_dir_all(&games_dir)?;
        let staging = tempfile::Builder::new()
            .prefix(".cab-import-")
            .tempdir_in(&games_dir)?;
        let game_dir = staging.path().join("games").join(&id);
        let extracted_dir = game_dir.join("extracted");
        fs::create_dir_all(&extracted_dir)?;

        let (files, header) = pocket_cab::extract_for_install(cab_path, &extracted_dir)?;
        for companion in find_resource_companion_cabs(cab_path)? {
            import_resource_companion_cab(&game_dir, &extracted_dir, &companion, None)?;
        }
        // A cabinet stores its payload under generated 8.3 names and keeps
        // the real destination names in `_setup.xml`. The game only ever
        // opens the long ones -- Asphalt 2 3D wants `light.bar` next to
        // `Asphalt2_SPV_C600.exe` -- so recreate them before picking an
        // entry point. Without this a title that runs fine through
        // `pockethle run` fails to load its data from the library.
        let long_names = pocket_cab::materialise_setup_names(&extracted_dir, &files)?;
        // Cabs predating `_setup.xml` keep the same mapping in their
        // binary `.000` header instead. Rayman Ultimate records all 198
        // of its payload names there and nowhere else, so a library
        // import that skips this step ends up with a directory of
        // `00000RAY.004`-style names the game cannot open.
        let structured_header = header.as_ref().filter(|h| h.structured);
        let mut header_names = Vec::new();
        if let Some(h) = structured_header {
            header_names = pocket_cab::materialise_install_header_names(&extracted_dir, &files, h)?;
        } else {
            materialise_legacy_install_files(&extracted_dir, &files, header.as_ref())?;
            if long_names.is_empty() && header.as_ref().is_none_or(|h| h.files.is_empty()) {
                cab_defaults::legacy_assets(
                    &extracted_dir,
                    &files,
                    header.as_ref().and_then(|h| h.app_name.as_deref()),
                )?;
            }
        }

        let setup = files
            .iter()
            .find(|f| f.short_name.eq_ignore_ascii_case("_setup.xml"))
            .and_then(|f| fs::read(&f.extracted_path).ok())
            .map(|bytes| pocket_cab::WinCeSetupScript::parse_bytes(&bytes));
        let materialised_exe = setup
            .as_ref()
            .and_then(|script| {
                let install_root = script.install_root();
                let by_long_path = |long: &str| {
                    let relative = script.relative_destination(long, install_root.as_deref())?;
                    let candidate = relative
                        .split('\\')
                        .filter(|s| !s.is_empty())
                        .fold(extracted_dir.to_path_buf(), |acc, seg| acc.join(seg));
                    (is_guest_exe(&candidate)).then_some(candidate)
                };
                if let Some(target) = &script.shortcut_target {
                    if target.to_ascii_lowercase().ends_with(".exe") {
                        if let Some(path) = by_long_path(target) {
                            return Some(path);
                        }
                    }
                }
                script
                    .renames
                    .iter()
                    .filter(|(_, long)| long.to_ascii_lowercase().ends_with(".exe"))
                    .filter_map(|(_, long)| by_long_path(long))
                    .max_by_key(|path| fs::metadata(path).map(|m| m.len()).unwrap_or(0))
            })
            .or_else(|| {
                // `.000`-only cabs: the LINKS section names the binary
                // the device's shell would launch, which beats picking
                // the largest PE when a cab ships helper executables.
                let header = structured_header?;
                let by_dest = |dest: &str| {
                    header
                        .host_path(&extracted_dir, dest)
                        .filter(|p| is_guest_exe(p))
                };
                if let Some(target) = header
                    .shortcut_target
                    .as_deref()
                    .filter(|t| t.to_ascii_lowercase().ends_with(".exe"))
                {
                    if let Some(path) = by_dest(target) {
                        return Some(path);
                    }
                }
                header
                    .files
                    .iter()
                    .filter(|e| e.destination.to_ascii_lowercase().ends_with(".exe"))
                    .filter_map(|e| by_dest(&e.destination))
                    .max_by_key(|path| fs::metadata(path).map(|m| m.len()).unwrap_or(0))
            });
        let (mut exe_abs, _) = if let Some(path) = materialised_exe {
            (
                path.clone(),
                fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
            )
        } else {
            // Legacy cabinets without setup.xml do not provide long-name
            // mappings, so retain the size-based PE fallback.
            let mut best: Option<(PathBuf, u64)> = None;
            for f in &files {
                let lower = f.short_name.to_ascii_lowercase();
                if lower.ends_with(".000") || lower.ends_with(".dll") {
                    continue;
                }
                if !is_pe_file(&f.extracted_path) {
                    continue;
                }
                // A cabinet renames its payload to 8.3 names, so the
                // extension check above misses a satellite library
                // stored as `PEGCAR~1.002`. The COFF DLL bit does not
                // lie. A cabinet that ships *only* libraries still
                // falls through to `NoExecutable` below.
                if is_guest_dll(&f.extracted_path) {
                    continue;
                }
                if best.as_ref().map(|(_, sz)| *sz).unwrap_or(0) < f.size {
                    best = Some((f.extracted_path.clone(), f.size));
                }
            }
            best.ok_or(LibraryError::NoExecutable)?
        };
        // Prefer the long name `_setup.xml` asked for: that is what the
        // installer would have written on the device, and it is the name
        // `GetModuleFileNameW` reports to the game.
        if let Some((_, long)) = long_names.iter().find(|(short, _)| *short == exe_abs) {
            exe_abs = long.clone();
        }
        let executable = exe_abs
            .strip_prefix(&game_dir)
            .map(|p| p.to_path_buf())
            .unwrap_or(exe_abs.clone());

        let setup_app_name = setup.as_ref().and_then(|script| script.app_name.clone());
        let display_name = setup_app_name
            .or_else(|| header.as_ref().and_then(|h| h.app_name.clone()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| pretty_id(&id));
        let provider = header.as_ref().and_then(|h| h.provider.clone());

        let mut registry = {
            let from_setup = setup_registry(&files);
            if from_setup.is_empty() {
                header
                    .as_ref()
                    .map(|h| h.registry.clone())
                    .unwrap_or_default()
            } else {
                from_setup
            }
        };
        if let Some(header) = header.as_ref().filter(|h| h.structured) {
            register_cab_install_dir(&mut registry, header);
        }
        let mut installed_names = long_names;
        installed_names.extend(header_names);
        pocket_cab::remove_materialised_cab_sources(
            &extracted_dir,
            setup.as_ref(),
            structured_header,
            &installed_names,
            &exe_abs,
        )?;
        let entry = GameEntry {
            platform: None,
            id: id.clone(),
            display_name,
            provider,
            executable,
            source_cab,
            install_dir: setup_install_dir(&files)
                .or_else(|| header.as_ref().and_then(|h| h.install_dir.clone()))
                .or_else(|| cab_defaults::install_dir(&registry)),
            install_dirs: setup_install_dirs(&files),
            save_prefix: setup_save_dir(&files).or_else(|| {
                header.as_ref().and_then(|h| {
                    h.registry
                        .iter()
                        .find(|value| value.name.eq_ignore_ascii_case("SaveDir"))
                        .and_then(|value| value.string.clone())
                })
            }),
            registry,
            imported_at: now_unix_seconds(),
            settings: GameSettings {
                cpu_backend: self.config.default_cpu_backend,
                ..GameSettings::default()
            },
            icon: extract_icon_png(&game_dir, &exe_abs),
            companions: record_extracted_libraries(&extracted_dir, &game_dir),
        };

        for companion in resources {
            import_resource_companion_cab(&game_dir, &extracted_dir, companion, None)?;
        }
        self.publish_direct_import(staging, entry, game_dir)
    }

    /// Import a standalone ARM PE32 `.exe` (or any extensionless PE)
    /// into the library. The file is copied verbatim into
    /// `<library_root>/games/<id>/extracted/<exe-basename>` so the
    /// rest of the launcher pipeline can treat it identically to a
    /// CAB-extracted game.
    ///
    /// Any guest DLLs sitting next to the executable are copied in as
    /// well. A fair number of titles split their artwork or engine into
    /// a satellite library and pull it in with `LoadLibraryW` at
    /// runtime — the CE shell's Solitaire keeps every card face in
    /// `pegcards.dll` — and the emulator resolves those by name in the
    /// executable's own directory, exactly as a real device would. Copy
    /// only the executable and the game loads but cannot draw.
    ///
    /// The user-supplied .exe is checked for an ARM machine type
    /// before being accepted; a mistakenly-imported x86 desktop
    /// build returns [`LibraryError::NotArmPe`] rather than silently
    /// crashing the emulator with "guest jumped to unmapped address"
    /// later on. A DLL handed in as the entry point is rejected with
    /// [`LibraryError::IsLibrary`]: it is a real file the game needs,
    /// but it has no entry point to start.
    pub fn import_exe(&mut self, exe_path: impl AsRef<Path>) -> Result<&GameEntry, LibraryError> {
        let exe_path = exe_path.as_ref();
        if !sniff_pe(exe_path)
            .ok()
            .flatten()
            .is_some_and(|pe| pe.is_supported_guest())
        {
            let staging = tempfile::Builder::new()
                .prefix(".installer-import-")
                .tempdir_in(&self.root)?;
            if let Some(choices) = stage_installer_cabinets(exe_path, staging.path(), self)? {
                if choices.len() != 1 || choices[0].addon_target.is_some() {
                    return Err(LibraryError::NoPocketPcCab(format!(
                        "Choose a cabinet using the import dialog: {}",
                        choices
                            .iter()
                            .map(|c| format!("{} ({})", c.name, c.architecture))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
                return self.import_cab(&choices[0].path);
            }
            if is_nsis_installer(exe_path) {
                return self.import_nsis_installer(exe_path);
            }
        }
        let source_name = exe_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown.exe".to_string());
        let id = archive_id(exe_path);
        if id.is_empty() {
            return Err(LibraryError::InvalidId(source_name));
        }
        let Some(pe) = sniff_pe(exe_path).ok().flatten() else {
            return Err(LibraryError::NotArmPe(source_name));
        };
        if !pe.is_supported_guest() {
            return Err(LibraryError::NotArmPe(source_name));
        }
        if pe.is_dll() {
            return Err(LibraryError::IsLibrary(source_name));
        }

        let staging = tempfile::Builder::new()
            .prefix(".exe-import-")
            .tempdir_in(self.root.join("games"))?;
        let game_dir = staging.path().join("games").join(&id);
        let extracted_dir = game_dir.join("extracted");
        fs::create_dir_all(&extracted_dir)?;
        let dest_exe = extracted_dir.join(&source_name);
        pocket_host_fs::copy_data(exe_path, &dest_exe)?;
        let companions = copy_sibling_libraries(exe_path, &extracted_dir, &game_dir);

        let executable = dest_exe
            .strip_prefix(&game_dir)
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|_| dest_exe.clone());

        let entry = GameEntry {
            platform: None,
            id: id.clone(),
            display_name: pretty_id(&id),
            provider: None,
            executable,
            source_cab: source_name,
            install_dir: None,
            install_dirs: Vec::new(),
            save_prefix: None,
            registry: Vec::new(),
            imported_at: now_unix_seconds(),
            settings: GameSettings {
                cpu_backend: self.config.default_cpu_backend,
                ..GameSettings::default()
            },
            icon: extract_icon_png(&game_dir, &dest_exe),
            companions,
        };

        self.publish_direct_import(staging, entry, game_dir)
    }

    fn import_nsis_installer(&mut self, installer_path: &Path) -> Result<&GameEntry, LibraryError> {
        let source_name = installer_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "installer.exe".to_string());
        let data = fs::read(installer_path)?;
        let archive = newtua_nsis::NsisArchive::open(std::io::Cursor::new(data))
            .map_err(|error| LibraryError::NoPocketPcCab(format!("{source_name}: {error}")))?;
        let staging = tempfile::Builder::new()
            .prefix(".nsis-import-")
            .tempdir_in(self.root.join("games"))?;
        let mut cab_paths = Vec::new();
        for (index, entry) in archive.entries().iter().enumerate() {
            if entry.is_dir() {
                continue;
            }
            let path = entry.name();
            let name = path
                .rsplit(|byte| *byte == b'/' || *byte == b'\\')
                .next()
                .unwrap_or(path);
            let name = String::from_utf8_lossy(name).to_string();
            let Some(extension) = Path::new(&name).extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !extension.eq_ignore_ascii_case("cab") {
                continue;
            }
            let destination = staging.path().join(&name);
            let mut output = fs::File::create(&destination)?;
            archive
                .read_entry(index, &mut output)
                .map_err(|error| LibraryError::NoPocketPcCab(format!("{source_name}: {error}")))?;
            cab_paths.push(destination);
        }
        let Some((main_cab, companion_cabs)) = cab_paths.split_first() else {
            return Err(LibraryError::NoPocketPcCab(source_name));
        };
        let source_family = main_cab
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let resources: Vec<_> = companion_cabs
            .iter()
            .filter(|companion| {
                companion
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .map(str::to_ascii_lowercase)
                    .is_some_and(|stem| stem.starts_with(&source_family))
            })
            .cloned()
            .collect();
        self.import_cab_with_resources(main_cab, &resources)
    }

    /// Import a `.zip` archive (typically a community repack of a
    /// PocketPC game) into the library.
    ///
    /// Every entry is extracted into
    /// `<library_root>/games/<id>/extracted/`. If the zip turns out
    /// to contain a nested `.cab`, we transparently recurse via
    /// [`Library::import_cab`] on the extracted CAB so the user gets
    /// the proper `app_name` / `provider` from the cabinet header
    /// rather than a stem-derived placeholder. A demo card with sibling
    /// `autorun.exe` and `multiboot.hog` keeps its launcher and full tree;
    /// otherwise the largest guest executable is picked as the entry point.
    /// Compatibility entry point: a GZGA collection imports every game and
    /// returns its first entry. Frontends use import_zip_entries for the count.
    pub fn import_zip(&mut self, zip_path: impl AsRef<Path>) -> Result<&GameEntry, LibraryError> {
        let entries = self.import_zip_entries(zip_path)?;
        let id = &entries.first().ok_or(LibraryError::NoExecutable)?.id;
        self.get(id).ok_or(LibraryError::NoExecutable)
    }

    /// Root launcher/HOG pairs are demo cards; otherwise import all GZGA games.
    /// Real demo cards retain the existing keep-launcher/split choice.
    pub fn import_zip_entries(
        &mut self,
        zip_path: impl AsRef<Path>,
    ) -> Result<Vec<GameEntry>, LibraryError> {
        let zip_path = zip_path.as_ref();
        if let Some(pending) = gizmondo_profile::prepare(self, zip_path)? {
            return self.apply_prepared_import(pending, true);
        }
        self.import_zip_single(zip_path)
    }

    fn import_zip_single(
        &mut self,
        zip_path: impl AsRef<Path>,
    ) -> Result<Vec<GameEntry>, LibraryError> {
        self.import_archive_single(zip_path.as_ref(), |dest| {
            let mut archive = zip::ZipArchive::new(fs::File::open(zip_path.as_ref())?)?;
            let mut written = Vec::with_capacity(archive.len());
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i)?;
                let Some(rel) = entry.enclosed_name() else {
                    continue;
                };
                if rel.as_os_str().is_empty() {
                    continue;
                }
                let path = dest.join(rel);
                if entry.is_dir() {
                    fs::create_dir_all(&path)?;
                    continue;
                }
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                std::io::copy(&mut entry, &mut fs::File::create(&path)?)?;
                written.push(path);
            }
            Ok(written)
        })
    }

    /// Import SD-card files without interpreting or changing their contents.
    /// Encrypted EXEs are recognised during selection and decoded by pocket-pe
    /// only when loaded, including EXEs subsequently launched by a demo menu.
    pub fn import_vhd(&mut self, path: impl AsRef<Path>) -> Result<&GameEntry, LibraryError> {
        let entries = self
            .import_archive_single(path.as_ref(), |dest| Ok(vhd::extract(path.as_ref(), dest)?))?;
        let id = &entries.first().ok_or(LibraryError::NoExecutable)?.id;
        self.get(id).ok_or(LibraryError::NoExecutable)
    }

    fn import_archive_single(
        &mut self,
        source_path: &Path,
        extract: impl FnOnce(&Path) -> Result<Vec<PathBuf>, LibraryError>,
    ) -> Result<Vec<GameEntry>, LibraryError> {
        let is_vhd = source_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vhd"));
        let source_name = source_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown.zip".to_string());
        let id = archive_id(source_path);
        if id.is_empty() {
            return Err(LibraryError::InvalidId(source_name));
        }

        // Classify before publishing any library entry. Own game trees move
        // into their final extracted directory; no archive-named placeholder.
        let staging = tempfile::Builder::new()
            .prefix(".gzga-import-")
            .tempdir_in(self.root.join("games"))?;
        let game_dir = staging.path().join("single");
        let extracted_dir = game_dir.join("extracted");
        fs::create_dir_all(&extracted_dir)?;

        let mut written = extract(&extracted_dir)?;
        if written.is_empty() {
            return Err(LibraryError::NoExecutable);
        }
        // Strip only sole enclosing folders; retain a GZGA boundary so its
        // identity and the demo-card/GZGA priority are not lost.
        let mut content_root = extracted_dir.clone();
        if !is_vhd {
            loop {
                let children: Vec<_> = fs::read_dir(&content_root)?.collect::<Result<_, _>>()?;
                if children.len() != 1 || !children[0].file_type()?.is_dir() {
                    break;
                }
                let child = children[0].path();
                let name = children[0].file_name().to_string_lossy().to_string();
                if is_gizmondo_title_id(&name) {
                    break;
                }
                content_root = child;
            }
        }
        if content_root != extracted_dir {
            let unwrapped = staging.path().join("unwrapped");
            fs::rename(&content_root, &unwrapped)?;
            fs::remove_dir_all(&extracted_dir)?;
            fs::rename(unwrapped, &extracted_dir)?;
            written = written
                .into_iter()
                .map(|path| extracted_dir.join(path.strip_prefix(&content_root).unwrap()))
                .collect();
        }

        let demo_launcher = if is_vhd {
            written
                .iter()
                .find(|p| {
                    p.parent() == Some(extracted_dir.as_path())
                        && p.file_name()
                            .is_some_and(|n| n.eq_ignore_ascii_case("autorun.exe"))
                        && is_guest_exe(p)
                })
                .cloned()
        } else {
            demo_card_launcher(&written, &extracted_dir)
        };

        // ZIPs that are really just installer wrappers around a CAB —
        // recurse so we get the proper PocketPC display metadata
        // instead of a stem-derived placeholder.
        let nested_cabs: Vec<PathBuf> = written
            .iter()
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("cab"))
            })
            .cloned()
            .collect();
        if !is_vhd
            && demo_launcher.is_none()
            && gzga_collection_root(&written, &extracted_dir).is_none()
            && !nested_cabs.is_empty()
        {
            let main_cab = nested_cabs
                .iter()
                .find(|path| {
                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    !stem.contains("res") && !stem.contains("resource")
                })
                .cloned()
                .unwrap_or_else(|| nested_cabs[0].clone());
            log::info!(
                "zip {} contains nested cabinets; importing {} with its companion cabinets",
                source_path.display(),
                main_cab.display(),
            );
            let nested_dir = staging.path().join("nested-cabs");
            fs::create_dir_all(&nested_dir)?;
            let staged_main =
                nested_dir.join(main_cab.file_name().ok_or(LibraryError::NoExecutable)?);
            for cab in &nested_cabs {
                let name = cab.file_name().ok_or(LibraryError::NoExecutable)?;
                pocket_host_fs::copy_data(cab, nested_dir.join(name))?;
            }
            return self
                .import_cab(&staged_main)
                .map(|entry| vec![entry.clone()]);
        }

        // Find the largest ARM PE inside the extraction. Satellite
        // libraries are skipped: a resource-only DLL can easily be the
        // largest PE in the archive — it is where the artwork lives —
        // and it has no entry point to start.
        let mut best: Option<(PathBuf, u64)> = None;
        for path in &written {
            let Ok(meta) = fs::metadata(path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            if !is_guest_exe(path) {
                continue;
            }
            if best.as_ref().map(|(_, sz)| *sz).unwrap_or(0) < meta.len() {
                best = Some((path.clone(), meta.len()));
            }
        }
        let is_demo_card = demo_launcher.is_some();
        let exe_abs = if let Some(launcher) = demo_launcher {
            log::info!("demo card launcher selected: {}", launcher.display());
            launcher
        } else {
            best.ok_or(LibraryError::NoExecutable)?.0
        };
        let executable = exe_abs
            .strip_prefix(&game_dir)
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|_| exe_abs.clone());

        let display_name = if source_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vhd"))
        {
            source_path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else if is_demo_card {
            "Demo Card".to_string()
        } else {
            pretty_id(&id)
        };
        let entry = GameEntry {
            platform: is_vhd.then_some(GamePlatform::Gizmondo),
            id: id.clone(),
            display_name,
            provider: None,
            executable,
            source_cab: source_name.clone(),
            install_dir: None,
            install_dirs: Vec::new(),
            save_prefix: None,
            registry: Vec::new(),
            imported_at: now_unix_seconds(),
            settings: GameSettings {
                cpu_backend: self.config.default_cpu_backend,
                ..GameSettings::default()
            },
            icon: extract_icon_png(&game_dir, &exe_abs),
            companions: record_extracted_libraries(&extracted_dir, &game_dir),
        };

        if !is_vhd && !is_demo_card && gzga_collection_root(&written, &extracted_dir).is_some() {
            return self.import_game_trees(staging, entry, &extracted_dir, &written, None);
        }
        let mut entry = entry;
        if !is_vhd && !is_demo_card {
            if let Some(code) = detect_gizmondo_title_id(&extracted_dir).or_else(|| {
                // A flat card ZIP may carry its only explicit title ID in the
                // archive name (Android normalizes that name to lowercase).
                is_gizmondo_title_id(&id).then(|| id.to_ascii_uppercase())
            }) {
                entry.id = code;
                entry.display_name = gizmondo_titles::lookup(&entry.id)
                    .unwrap_or(&entry.id)
                    .to_owned();
            }
        }
        if is_vhd {
            entry.display_name = source_path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
        }
        let previous = self.previous_import(&entry.id, &source_name)?;
        self.preserve_import_preferences(&mut entry, previous.as_ref(), &game_dir)?;
        write_json(&game_dir.join("game.json"), &entry)?;
        self.publish_staged_imports(staging, vec![(entry, game_dir, previous)], None)
    }

    fn previous_import(
        &self,
        id: &str,
        source_name: &str,
    ) -> Result<Option<GameEntry>, LibraryError> {
        let matches: Vec<_> = self
            .library
            .games
            .iter()
            .filter(|game| {
                game.id.eq_ignore_ascii_case(id)
                    || game
                        .source_cab
                        .strip_prefix("gzga-collection:")
                        .is_some_and(|source| source.eq_ignore_ascii_case(source_name))
                        && game_gizmondo_title_id(game, &self.root)
                            .is_some_and(|code| code.eq_ignore_ascii_case(id))
                    || game.source_cab.eq_ignore_ascii_case(source_name)
                        && !self.is_demo_card_entry(game)
                        && game_gizmondo_title_id(game, &self.root)
                            .is_some_and(|code| code.eq_ignore_ascii_case(id))
                        && !game
                            .executable_path(&self.root)
                            .parent()
                            .is_some_and(|parent| {
                                fs::read_dir(parent).is_ok_and(|files| {
                                    files.flatten().any(|file| {
                                        file.file_name()
                                            .to_string_lossy()
                                            .eq_ignore_ascii_case("multiboot.hog")
                                    })
                                })
                            })
            })
            .cloned()
            .collect();
        if matches.len() > 1 {
            return Err(LibraryError::InvalidId(format!(
                "multiple existing imports for {id}"
            )));
        }
        Ok(matches.into_iter().next())
    }

    fn preserve_import_preferences(
        &self,
        entry: &mut GameEntry,
        previous: Option<&GameEntry>,
        staged: &Path,
    ) -> Result<(), LibraryError> {
        if let Some(previous) = previous {
            let selected = entry.settings.import_executable_selected;
            entry.settings = previous.settings.clone();
            if !entry.is_gizmondo_shell() {
                if previous.platform.is_some() {
                    entry.platform = previous.platform;
                }
                if !selected && entry.settings.import_executable_selected {
                    let executable = staged.join(&previous.executable);
                    if pocket_cab::plain_path_below(staged, &executable, false)
                        && is_guest_exe(&executable)
                    {
                        if entry.executable != previous.executable {
                            entry.executable = previous.executable.clone();
                            entry.icon = extract_icon_png(staged, &executable);
                        }
                    } else {
                        entry.settings.import_executable_selected = false;
                    }
                }
            }
            entry.settings.import_executable_selected |= selected;
            if !entry.is_gizmondo_shell()
                || gizmondo_profile::keep_display_title(previous, &self.root)
            {
                entry.display_name.clone_from(&previous.display_name);
            }
        }
        if entry.is_gizmondo_shell() {
            if entry.settings.gtshell_identity.is_none() {
                entry.settings.gtshell_identity =
                    Some(gizmondo_profile::ProfileIdentity::generate()?);
            }
            return Ok(());
        }
        if previous.is_none() {
            apply_import_gpu_default(entry, staged);
        }
        let gizmondo = entry.source_cab.starts_with("gzga-collection:")
            || is_gizmondo_title_id(&entry.id)
            || has_gizmondo_marker(&staged.join("extracted"));
        if gizmondo {
            if let Some(icon) = cartridge_artwork(staged, &staged.join(&entry.executable)) {
                entry.icon = Some(icon);
            }
        }
        Ok(())
    }

    fn preserve_import_saves(
        &self,
        entry: &GameEntry,
        previous: &GameEntry,
        staged: &Path,
    ) -> Result<(), LibraryError> {
        let saves = previous.save_dir(&self.root);
        if entry.is_gizmondo_shell()
            && saves.symlink_metadata().is_ok()
            && !pocket_cab::plain_path_below(&self.root, &saves, true)
        {
            return Err(LibraryError::InvalidSettings(
                "Invalid Gizmondo saves directory".into(),
            ));
        }
        if saves.is_dir() {
            for file in import_tree_files(&saves)? {
                let dest = staged
                    .join(save_data::SAVE_DIR_NAME)
                    .join(file.strip_prefix(&saves).unwrap());
                fs::create_dir_all(dest.parent().unwrap())?;
                pocket_host_fs::copy_data(file, dest)?;
            }
        }
        Ok(())
    }

    /// Move each GZGA's contents into its ordinary extracted directory. The
    /// ZIP's outer folders never become part of the installed game's path.
    fn import_game_trees(
        &mut self,
        staging: tempfile::TempDir,
        source: GameEntry,
        extracted: &Path,
        files: &[PathBuf],
        remove_card: Option<GameEntry>,
    ) -> Result<Vec<GameEntry>, LibraryError> {
        let mut games = std::collections::BTreeMap::new();
        for exe in files.iter().filter(|p| is_guest_exe(p)) {
            let directory = if remove_card.is_some() {
                if exe.parent() == Some(extracted) {
                    continue;
                }
                let Some(first) = exe
                    .strip_prefix(extracted)
                    .ok()
                    .and_then(|relative| relative.components().next())
                else {
                    continue;
                };
                extracted.join(first.as_os_str())
            } else {
                let Some(directory) = gzga_game_directory(exe, extracted) else {
                    continue;
                };
                directory
            };
            let preferred = exe
                .file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("autorun.exe"));
            if preferred || !games.contains_key(&directory) {
                games.insert(directory, exe.clone());
            }
        }
        if games.is_empty() {
            return Err(LibraryError::NoExecutable);
        }
        let shared: Vec<_> = files
            .iter()
            .filter(|file| {
                // A collection is a set of independent card directories, not
                // a shared installation. Only demo-card splits copy shared files.
                remove_card.is_some()
                    && gzga_game_directory(file, extracted).is_none()
                    && !is_guest_exe(file)
                    && !games.keys().any(|directory| file.starts_with(directory))
            })
            .filter(|file| {
                !file
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("multiboot.hog"))
            })
            .cloned()
            .collect();
        let mut ids = std::collections::BTreeSet::new();
        for directory in games.keys() {
            let folder = directory.file_name().unwrap().to_string_lossy();
            let id = if is_gizmondo_title_id(&folder) {
                folder.to_ascii_uppercase()
            } else {
                sanitize_id(Some(&folder))
            };
            if !ids.insert(id.clone()) {
                return Err(LibraryError::InvalidId(format!(
                    "duplicate GZGA directory {id}"
                )));
            }
        }
        let mut prepared = Vec::new();
        for (directory, exe) in games {
            let folder = directory.file_name().unwrap().to_string_lossy();
            let id = if is_gizmondo_title_id(&folder) {
                folder.to_ascii_uppercase()
            } else {
                sanitize_id(Some(&folder))
            };
            let previous = self.previous_import(&id, &source.source_cab)?;
            let destination = staging.path().join("entries").join(&id);
            fs::create_dir_all(&destination)?;
            let relative_exe = exe.strip_prefix(&directory).unwrap().to_path_buf();
            fs::rename(&directory, destination.join("extracted"))?;
            for file in &shared {
                let Ok(relative) = file.strip_prefix(directory.parent().unwrap()) else {
                    continue;
                };
                let dest = destination.join("extracted").join(relative);
                if !dest.exists() {
                    fs::create_dir_all(dest.parent().unwrap())?;
                    pocket_host_fs::copy_data(file, dest)?;
                }
            }
            let mut entry = source.clone();
            entry.id = id.clone();
            entry.display_name = gizmondo_titles::lookup(&id).unwrap_or(&id).to_owned();
            entry.source_cab = format!(
                "{}:{}",
                if is_gizmondo_title_id(&id) {
                    "gzga-collection"
                } else {
                    "demo-card"
                },
                source.source_cab
            );
            entry.executable = PathBuf::from("extracted").join(relative_exe);
            // Keep SDK absolute serial paths working after removing the host
            // GZGA wrapper. These are existing frontend mount aliases.
            entry.install_dirs = vec![
                format!("\\SD Card\\{folder}\\"),
                format!("\\Storage Card\\{folder}\\"),
            ];
            entry.icon = extract_icon_png(&destination, &destination.join(&entry.executable));
            entry.companions =
                record_extracted_libraries(&destination.join("extracted"), &destination);
            self.preserve_import_preferences(&mut entry, previous.as_ref(), &destination)?;
            write_json(&destination.join("game.json"), &entry)?;
            prepared.push((entry, destination, previous));
        }
        self.publish_staged_imports(staging, prepared, remove_card)
    }

    /// Publish one catalog update only after all game files are ready. Existing
    /// installations stay recoverable until that update succeeds.
    fn publish_staged_imports(
        &mut self,
        staging: tempfile::TempDir,
        prepared: Vec<(GameEntry, PathBuf, Option<GameEntry>)>,
        removed: Option<GameEntry>,
    ) -> Result<Vec<GameEntry>, LibraryError> {
        self.publish_staged_imports_with(staging, prepared, removed, Self::write_catalogue)
    }

    fn publish_staged_imports_with(
        &mut self,
        staging: tempfile::TempDir,
        prepared: Vec<(GameEntry, PathBuf, Option<GameEntry>)>,
        removed: Option<GameEntry>,
        write_catalogue: impl FnOnce(&Self, &LibraryFile) -> Result<(), LibraryError>,
    ) -> Result<Vec<GameEntry>, LibraryError> {
        let _lock = self.lock_current_catalogue()?;
        for (entry, directory, previous) in &prepared {
            if let Some(previous) = previous {
                self.preserve_import_saves(entry, previous, directory)?;
                snapshot_slot::preserve_for_import(&self.root, previous, directory)?;
            }
            let destination = self.root.join(entry.relative_dir());
            if entry.is_gizmondo_shell() {
                let category = self.root.join(entry.storage_category());
                match fs::symlink_metadata(&category) {
                    Ok(_) if !pocket_cab::plain_path_below(&self.root, &category, true) => {
                        return Err(LibraryError::InvalidSettings(
                            "Invalid apps directory".into(),
                        ));
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            if destination.exists()
                && !previous
                    .as_ref()
                    .is_some_and(|old| old.id.eq_ignore_ascii_case(&entry.id))
            {
                return Err(LibraryError::InvalidId(format!(
                    "destination already exists: {}",
                    destination.display()
                )));
            }
        }
        let mut next = self.library.clone();
        let mut moves = Vec::new();
        for (index, (entry, directory, previous)) in prepared.iter().enumerate() {
            if let Some(previous) = previous {
                let original = self.root.join(previous.relative_dir());
                if original.try_exists()? {
                    moves.push((original, staging.path().join(format!("backup-{index}"))));
                }
                next.games.retain(|game| game.id != previous.id);
            }
            let destination = self.root.join(entry.relative_dir());
            fs::create_dir_all(destination.parent().unwrap())?;
            moves.push((directory.clone(), destination));
            next.games.retain(|game| game.id != entry.id);
            next.games.push(entry.clone());
        }
        if let Some(game) = &removed {
            let original = self.root.join(game.relative_dir());
            if original.try_exists()? {
                moves.push((original, staging.path().join("backup-removed")));
            }
            next.games.retain(|entry| entry.id != game.id);
        }
        next.games
            .sort_by(|a, b| a.display_name.cmp(&b.display_name));
        let revision = serde_json::to_value(&next)?;
        let undo = transaction::Undo::new(
            &self.root,
            Some(staging.path()),
            &moves,
            &[self.root.join("library.json")],
        )?;
        undo.begin(&self.root)?;
        let _ = staging.keep();
        let operation = (|| {
            for (from, to) in &moves {
                fs::rename(from, to)?;
            }
            write_catalogue(self, &next)
        })();
        undo.finish(&self.root, operation)?;
        *self.saved_catalogue() = revision;
        self.library = next;
        Ok(prepared.into_iter().map(|(entry, _, _)| entry).collect())
    }

    /// Import a RAR archive containing a Pocket PC game.
    ///
    /// RAR extraction is kept in the shared library so Android, desktop,
    /// and CLI imports use the same behavior. The archive is unpacked into
    /// the normal per-game directory, then the largest ARM PE executable is
    /// selected just like for ZIP imports.
    pub fn import_rar(&mut self, rar_path: impl AsRef<Path>) -> Result<&GameEntry, LibraryError> {
        let rar_path = rar_path.as_ref();
        let source_name = rar_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown.rar".to_string());
        let id = archive_id(rar_path);
        if id.is_empty() {
            return Err(LibraryError::InvalidId(source_name));
        }

        let staging = tempfile::Builder::new()
            .prefix(".rar-import-")
            .tempdir_in(self.root.join("games"))?;
        let game_dir = staging.path().join("games").join(&id);
        let extracted_dir = game_dir.join("extracted");
        fs::create_dir_all(&extracted_dir)?;

        let archive = ArchiveReader::read_path(rar_path)
            .map_err(|error| LibraryError::Rar(error.to_string()))?;
        let mut written = Vec::new();
        archive
            .extract_to(None, |meta| {
                let Some(relative) = archive_path::relative_path(meta.name_bytes()) else {
                    return Err(rars::Error::UnsupportedSignature);
                };
                if relative.as_os_str().is_empty() {
                    return Ok(Box::new(std::io::sink()));
                }
                let destination = extracted_dir.join(relative);
                if meta.is_directory {
                    fs::create_dir_all(&destination)?;
                    return Ok(Box::new(std::io::sink()));
                }
                if let Some(parent) = destination.parent() {
                    fs::create_dir_all(parent)?;
                }
                written.push(destination.clone());
                Ok(Box::new(fs::File::create(destination)?))
            })
            .map_err(|error| LibraryError::Rar(error.to_string()))?;

        if written.is_empty() {
            return Err(LibraryError::NoExecutable);
        }
        let (exe_abs, _) = written
            .iter()
            .filter(|path| is_guest_exe(path))
            .filter_map(|path| {
                fs::metadata(path)
                    .ok()
                    .map(|meta| (path.clone(), meta.len()))
            })
            .max_by_key(|(_, size)| *size)
            .ok_or(LibraryError::NoExecutable)?;
        let executable = exe_abs
            .strip_prefix(&game_dir)
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|_| exe_abs.clone());
        let entry = GameEntry {
            platform: None,
            id: id.clone(),
            display_name: pretty_id(&id),
            provider: None,
            executable,
            source_cab: source_name,
            install_dir: None,
            install_dirs: Vec::new(),
            save_prefix: None,
            registry: Vec::new(),
            imported_at: now_unix_seconds(),
            settings: GameSettings {
                cpu_backend: self.config.default_cpu_backend,
                ..GameSettings::default()
            },
            icon: extract_icon_png(&game_dir, &exe_abs),
            companions: record_extracted_libraries(&extracted_dir, &game_dir),
        };

        self.publish_direct_import(staging, entry, game_dir)
    }

    /// Import by extension without an interactive update prompt.
    /// The launchers and CLI use [`Self::prepare_import`] for source detection
    /// and selection, then [`Self::apply_prepared_import`] for publication.
    pub fn import_any(&mut self, path: impl AsRef<Path>) -> Result<&GameEntry, LibraryError> {
        let path = path.as_ref();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("cab") => self.import_cab(path),
            Some("zip") => self.import_zip(path),
            Some("vhd") => self.import_vhd(path),
            Some("rar") => self.import_rar(path),
            _ => self.import_exe(path),
        }
    }

    /// Identify an already imported card before asking how it should appear.
    pub fn is_demo_card(&self, id: &str) -> bool {
        self.get(id)
            .is_some_and(|entry| self.is_demo_card_entry(entry))
    }

    /// Separate titles into independent directories. Keep shared root resources
    /// and original SD-card paths, but exclude the other games' directory trees.
    pub fn split_demo_card(&mut self, id: &str) -> Result<Vec<GameEntry>, LibraryError> {
        let source = self
            .get(id)
            .cloned()
            .ok_or_else(|| LibraryError::NotFound(id.into()))?;
        if !self.is_demo_card_entry(&source) {
            return Err(LibraryError::NoExecutable);
        }
        let staging = tempfile::Builder::new()
            .prefix(".gzga-import-")
            .tempdir_in(self.root.join("games"))?;
        let extracted = staging.path().join("card");
        fs::create_dir_all(&extracted)?;
        let card_root = source.extracted_dir(&self.root);
        let mut files = Vec::new();
        for file in import_tree_files(&card_root)? {
            let dest = extracted.join(file.strip_prefix(&card_root).unwrap());
            fs::create_dir_all(dest.parent().unwrap())?;
            pocket_host_fs::copy_data(file, &dest)?;
            files.push(dest);
        }
        self.import_game_trees(staging, source.clone(), &extracted, &files, Some(source))
    }

    fn is_demo_card_entry(&self, entry: &GameEntry) -> bool {
        Self::is_demo_card_at(entry, &self.root)
    }

    fn is_demo_card_at(entry: &GameEntry, root: &Path) -> bool {
        if entry.source_cab.starts_with("gzga-collection:")
            || entry.source_cab.starts_with("demo-card:")
        {
            return false;
        }
        let exe = entry.executable_path(root);
        if !exe
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("autorun.exe"))
            || exe.parent() != Some(entry.extracted_dir(root).as_path())
        {
            return false;
        }
        exe.parent()
            .and_then(|p| fs::read_dir(p).ok())
            .is_some_and(|files| {
                files.flatten().any(|f| {
                    f.file_name()
                        .to_string_lossy()
                        .eq_ignore_ascii_case("multiboot.hog")
                        && f.file_type().is_ok_and(|kind| kind.is_file())
                })
            })
    }

    fn configure_direct_import(entry: &mut GameEntry, root: &Path) {
        let game_dir = root.join(entry.relative_dir());
        apply_import_gpu_default(entry, &game_dir);
        let gizmondo = is_gizmondo_game(entry, root);
        if gizmondo && !Self::is_demo_card_at(entry, root) {
            if let Some(icon) = cartridge_artwork(&game_dir, &entry.executable_path(root)) {
                entry.icon = Some(icon);
            }
            if let Some(title) =
                game_gizmondo_title_id(entry, root).and_then(|id| gizmondo_titles::lookup(&id))
            {
                entry.display_name = title.to_owned();
            }
        }
    }

    fn publish_direct_import(
        &mut self,
        staging: tempfile::TempDir,
        mut entry: GameEntry,
        directory: PathBuf,
    ) -> Result<&GameEntry, LibraryError> {
        let id = entry.id.clone();
        let previous = self.get(&id).cloned();
        if previous.is_some() {
            self.preserve_import_preferences(&mut entry, previous.as_ref(), &directory)?;
        } else {
            Self::configure_direct_import(&mut entry, staging.path());
        }
        write_json(&directory.join("game.json"), &entry)?;
        self.publish_staged_imports(staging, vec![(entry, directory, previous)], None)?;
        Ok(self.get(&id).expect("just published"))
    }

    /// Remove a game and its on-disk files.
    pub fn remove(&mut self, id: &str) -> Result<(), LibraryError> {
        let game = self
            .get(id)
            .cloned()
            .ok_or_else(|| LibraryError::NotFound(id.into()))?;
        let staging = tempfile::Builder::new()
            .prefix(".remove-game-")
            .tempdir_in(self.root.join("games"))?;
        self.publish_staged_imports(staging, Vec::new(), Some(game))?;
        Ok(())
    }

    /// Change only the display name, preserving the stable id and all paths.
    /// Commit both manifests before publishing the new in-memory entry.
    pub fn rename_game(&mut self, id: &str, name: &str) -> Result<(), LibraryError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(LibraryError::InvalidName);
        }
        let _lock = self.lock_current_catalogue()?;
        let mut next = self.library.clone();
        let game = next
            .games
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or_else(|| LibraryError::NotFound(id.into()))?;
        game.display_name = name.into();
        next.games
            .sort_by(|a, b| a.display_name.cmp(&b.display_name));
        let renamed = next.games.iter().find(|game| game.id == id).unwrap();
        self.publish_metadata(&next, &[renamed], None)?;
        self.library = next;
        Ok(())
    }

    /// Publish all affected manifests together so reimport cannot revive old choices.
    pub fn clear_display_shader(&mut self, name: &str) -> Result<(), LibraryError> {
        let _lock = self.lock_current_catalogue()?;
        let mut next = self.library.clone();
        let mut changed = Vec::new();
        for (index, entry) in next.games.iter_mut().enumerate() {
            if entry.settings.graphics_pack == name {
                entry.settings.graphics_pack.clear();
                changed.push(index);
            } else if entry.settings.display_shader == name {
                entry.settings.display_shader.clear();
                entry.settings.shader_parameters.clear();
                changed.push(index);
            }
        }
        if !changed.is_empty() {
            let entries: Vec<_> = changed.iter().map(|&index| &next.games[index]).collect();
            self.publish_metadata(&next, &entries, None)?;
            self.library = next;
        }
        Ok(())
    }

    /// Update the per-game settings and save the library.
    pub fn update_settings(
        &mut self,
        id: &str,
        settings: GameSettings,
    ) -> Result<(), LibraryError> {
        let _lock = self.lock_current_catalogue()?;
        self.update_settings_locked(id, settings)
    }

    fn update_settings_locked(
        &mut self,
        id: &str,
        mut settings: GameSettings,
    ) -> Result<(), LibraryError> {
        settings
            .validate_pocketpc_identity()
            .map_err(LibraryError::InvalidSettings)?;
        let index = self
            .library
            .games
            .iter()
            .position(|entry| entry.id == id)
            .ok_or_else(|| LibraryError::NotFound(id.to_string()))?;
        let original = &self.library.games[index];
        let mut next = self.library.clone();
        settings.import_executable_selected = original.settings.import_executable_selected;
        if original.settings.gtshell_identity.is_some() {
            settings.gtshell_identity = original.settings.gtshell_identity.clone();
        }
        next.games[index].settings = settings;
        self.publish_metadata(&next, &[&next.games[index]], None)?;
        self.library = next;
        Ok(())
    }

    pub fn launch_executables(&self, id: &str) -> Result<Vec<PathBuf>, LibraryError> {
        let game = self
            .get(id)
            .ok_or_else(|| LibraryError::NotFound(id.into()))?;
        if is_gizmondo_game(game, &self.root) {
            return Err(LibraryError::InvalidSettings(
                "This option is for Pocket PC games.".into(),
            ));
        }
        let directory = self.root.join(game.relative_dir());
        let mut files = launch_executables_in(&directory)?;
        if game.is_windows_ce() {
            let overlay = game.save_dir(&self.root).join("fs");
            if overlay.is_dir() {
                for path in import_tree_files(&overlay)? {
                    if path
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
                        && is_guest_exe(&path)
                        && pocket_cab::plain_path_below(&directory, &path, false)
                    {
                        let relative = path.strip_prefix(&overlay).unwrap();
                        files.retain(|p| {
                            !p.strip_prefix("extracted").is_ok_and(|p| {
                                p.to_string_lossy()
                                    .eq_ignore_ascii_case(&relative.to_string_lossy())
                            })
                        });
                        files.push(path.strip_prefix(&directory).unwrap().to_path_buf());
                    }
                }
            }
        }
        Ok(files)
    }

    pub fn switch_launch_executable(&mut self, id: &str, path: &Path) -> Result<(), LibraryError> {
        use gpu_profile::GpuCompatibilityProfile::Generic;

        let _lock = self.lock_current_catalogue()?;
        let original = self
            .get(id)
            .ok_or_else(|| LibraryError::NotFound(id.into()))?;
        if is_gizmondo_game(original, &self.root) {
            return Err(LibraryError::InvalidSettings(
                "This option is for Pocket PC games.".into(),
            ));
        }
        let directory = self.root.join(original.relative_dir());
        let absolute = directory.join(path);
        if !(absolute.starts_with(directory.join("extracted"))
            || original.is_windows_ce() && absolute.starts_with(directory.join("saves/fs")))
            || !pocket_cab::plain_path_below(&self.root, &absolute, false)
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            || !is_guest_exe(&absolute)
        {
            return Err(LibraryError::InvalidSettings(
                "Invalid launch executable.".into(),
            ));
        }
        let mut game = original.clone();
        game.settings.gpu_compatibility_profile = Generic;
        apply_import_gpu_default(&mut game, &directory);
        let previous_default = game.settings.gpu_compatibility_profile;
        game.executable = path.to_path_buf();
        game.settings.import_executable_selected = true;
        game.settings.gpu_compatibility_profile = original.settings.gpu_compatibility_profile;
        if game.settings.gpu_compatibility_profile == previous_default {
            game.settings.gpu_compatibility_profile = Generic;
        }
        apply_import_gpu_default(&mut game, &directory);

        let mut next = self.library.clone();
        *next.games.iter_mut().find(|entry| entry.id == id).unwrap() = game.clone();
        self.publish_metadata(&next, &[&game], None)?;
        self.library = next;
        Ok(())
    }
}

/// Number of satellite libraries we are willing to pull in next to a
/// hand-picked `.exe`. A game ships a handful; a user who points the
/// importer at a system directory should not have it copied wholesale.
const MAX_SIBLING_LIBRARIES: usize = 16;

/// Copy the guest support libraries sitting next to `exe_path` into
/// `dest_dir`, so `LoadLibraryW` finds them at run time.
///
/// Returns the copied files as paths relative to `game_dir`, for
/// [`GameEntry::companions`].
///
/// The filter is deliberately narrow: only ARM/MIPS PE images with
/// `IMAGE_FILE_DLL` set, only in the executable's own directory, never
/// recursing. That is enough for the satellite-DLL layout games
/// actually ship (`solitare.exe` + `pegcards.dll` in one folder) while
/// keeping an import from a busy Downloads folder from dragging in
/// unrelated binaries. Host x86 DLLs are skipped because they fail the
/// machine check.
fn copy_sibling_libraries(exe_path: &Path, dest_dir: &Path, game_dir: &Path) -> Vec<PathBuf> {
    let Some(src_dir) = exe_path.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(src_dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p != exe_path)
        .filter(|p| p.is_file())
        .filter(|p| is_guest_dll(p))
        .collect();
    // Stable order so a re-import produces the same manifest.
    candidates.sort();

    let mut copied = Vec::new();
    for src in candidates.iter().take(MAX_SIBLING_LIBRARIES) {
        let Some(name) = src.file_name() else {
            continue;
        };
        let dest = dest_dir.join(name);
        if let Err(e) = pocket_host_fs::copy_data(src, &dest) {
            log::warn!("could not copy support library {}: {e}", src.display());
            continue;
        }
        log::info!("imported support library {}", src.display());
        copied.push(
            dest.strip_prefix(game_dir)
                .map(Path::to_path_buf)
                .unwrap_or(dest),
        );
    }
    if candidates.len() > MAX_SIBLING_LIBRARIES {
        log::warn!(
            "{} has {} sibling DLLs; imported the first {MAX_SIBLING_LIBRARIES}",
            src_dir.display(),
            candidates.len(),
        );
    }
    copied
}

/// List the guest DLLs already sitting in a CAB/ZIP extraction, as
/// paths relative to `game_dir`.
///
/// Unlike [`copy_sibling_libraries`] this copies nothing: an archive
/// import has already written every payload file into `extracted_dir`,
/// so the libraries are where the emulator will look for them. We only
/// record them for [`GameEntry::companions`].
fn record_extracted_libraries(extracted_dir: &Path, game_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(extracted_dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_guest_dll(p))
        .filter_map(|p| p.strip_prefix(game_dir).map(Path::to_path_buf).ok())
        .collect();
    found.sort();
    found
}

// CabWiz can infer a data CAB's install directory from its only folder.
// Keep that folder relative to the application when both CABs ship together.
fn align_resource_root(root: &str, header: &mut pocket_cab::WinCeInstallHeader) {
    let Some(dir) = header.install_dir.as_deref() else {
        return;
    };
    let root = root.trim_end_matches('\\');
    if resource_install_dir_matches(root, dir) {
        // The CAB materialiser strips prefixes case-sensitively.
        if let Some(prefix) = dir
            .get(..root.len())
            .filter(|p| p.eq_ignore_ascii_case(root))
        {
            header.install_dir = Some(prefix.to_owned());
        }
    }
}

fn import_resource_companion_cab(
    game_dir: &Path,
    extracted_dir: &Path,
    companion: &Path,
    application_root: Option<&str>,
) -> Result<(), LibraryError> {
    let staging = tempfile::Builder::new()
        .prefix(".resource-cab-")
        .tempdir_in(game_dir)?;
    let (files, mut header) =
        pocket_cab::extract_for_install(companion, staging.path()).map_err(|source| {
            LibraryError::ResourceCab {
                path: companion.into(),
                source,
            }
        })?;
    if let (Some(root), Some(header)) = (application_root, header.as_mut()) {
        align_resource_root(root, header);
    }
    if let Some(header) = header.as_ref().filter(|h| h.structured) {
        pocket_cab::materialise_install_header_names(extracted_dir, &files, header)?;
    } else {
        materialise_legacy_install_files(extracted_dir, &files, header.as_ref())?;
    }
    staging.close()?;
    log::info!(
        "imported companion resource cabinet {}",
        companion.display()
    );
    Ok(())
}

fn find_resource_companion_cabs(source: &Path) -> std::io::Result<Vec<PathBuf>> {
    let parent = source
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let source_stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let family = source_stem.split(['-', '_']).next().unwrap_or(source_stem);
    let mut matches = Vec::new();
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let path = entry.path();
        if path.file_name() == source.file_name()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("cab"))
        {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if stem
            .split(['-', '_'])
            .next()
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(family))
            && stem.to_ascii_lowercase().contains("res")
            && entry.file_type()?.is_file()
        {
            matches.push(path);
        }
    }
    matches.sort();
    Ok(matches)
}

fn materialise_legacy_install_files(
    root: &Path,
    files: &[pocket_cab::CabFile],
    header: Option<&pocket_cab::WinCeInstallHeader>,
) -> Result<(), pocket_cab::CabError> {
    cab_defaults::install_legacy(root, files, header, cab_defaults::LegacyLayout::Library)
}

/// Install directory the cabinet's `_setup.xml` declares.
///
/// `_setup.xml` is the authoritative source: it is the script a real
/// installer follows, so it names the directory the game's own code was
/// compiled to read from. The `.000` install header is only a fallback
/// for legacy cabinets that ship no script, and guessing from the
/// executable's file name is a last resort.
///
/// `install_dirs` (every directory the `FileOperation` block writes
/// into) is preferred over the declared `InstallDir` because the two
/// frequently disagree: Gameloft's Sonic Unleashed declares
/// `%CE1%\SONIC` but installs into `%CE1%\Gameloft\SONIC`, which is
/// the path the game hard-codes. This mirrors how `pockethle run <cab>`
/// resolves the same cabinet, so a title behaves identically whether it
/// is launched from a file or from the library.
fn setup_save_dir(files: &[pocket_cab::CabFile]) -> Option<String> {
    let setup = files
        .iter()
        .find(|f| f.short_name.eq_ignore_ascii_case("_setup.xml"))?;
    let data = fs::read(&setup.extracted_path).ok()?;
    pocket_cab::WinCeSetupScript::parse_bytes(&data)
        .registry
        .into_iter()
        .find(|value| value.name.eq_ignore_ascii_case("SaveDir"))
        .and_then(|value| value.string)
        .map(|value| {
            let mut path = value.replace('/', "\\");
            if !path.starts_with('\\') {
                path.insert(0, '\\');
            }
            if !path.ends_with('\\') {
                path.push('\\');
            }
            path
        })
}

fn setup_registry(files: &[pocket_cab::CabFile]) -> Vec<pocket_cab::SetupRegistryValue> {
    let Some(setup) = files
        .iter()
        .find(|f| f.short_name.eq_ignore_ascii_case("_setup.xml"))
    else {
        return Vec::new();
    };
    fs::read(&setup.extracted_path)
        .ok()
        .map(|data| pocket_cab::WinCeSetupScript::parse_bytes(&data).registry)
        .unwrap_or_default()
}

fn setup_install_dirs(files: &[pocket_cab::CabFile]) -> Vec<String> {
    let Some(setup) = files
        .iter()
        .find(|f| f.short_name.eq_ignore_ascii_case("_setup.xml"))
    else {
        return Vec::new();
    };
    let Ok(data) = fs::read(&setup.extracted_path) else {
        return Vec::new();
    };
    pocket_cab::WinCeSetupScript::parse_bytes(&data).install_dirs
}

fn setup_install_dir(files: &[pocket_cab::CabFile]) -> Option<String> {
    let setup = files
        .iter()
        .find(|f| f.short_name.eq_ignore_ascii_case("_setup.xml"))?;
    let data = fs::read(&setup.extracted_path).ok()?;
    // `install_root` strips the trailing separator; the manifest stores
    // the directory form every other guest path is built against.
    let root = pocket_cab::WinCeSetupScript::parse_bytes(&data).install_root()?;
    Some(format!("{root}\\"))
}

/// Stable identifier for saves shared by direct runs and library imports.
pub fn archive_id(path: &Path) -> String {
    sanitize_id(path.file_stem().map(|s| s.to_string_lossy()).as_deref())
}

fn sanitize_id(stem: Option<&str>) -> String {
    let raw = stem.unwrap_or("game");
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '_' | '-' | '.') {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('.').trim_matches('_').trim_matches('-');
    if trimmed.is_empty() {
        "game".to_string()
    } else {
        trimmed.to_string()
    }
}

fn pretty_id(id: &str) -> String {
    let cleaned = id.replace(['_', '-', '.'], " ");
    let mut out = String::with_capacity(cleaned.len());
    let mut new_word = true;
    for ch in cleaned.chars() {
        if ch == ' ' {
            new_word = true;
            out.push(' ');
        } else if new_word {
            out.extend(ch.to_uppercase());
            new_word = false;
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn is_pe_file(path: &Path) -> bool {
    let mut head = [0u8; 2];
    match fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)) {
        Ok(()) => &head == b"MZ",
        Err(_) => false,
    }
}

/// `IMAGE_FILE_MACHINE_*` constants from the PE/COFF spec. Mirrors
/// the values in `pocket-cli`'s archive helper — we deliberately read
/// the raw bytes here so the hot import-time scan doesn't have to
/// fully parse every PE.
const IMAGE_FILE_MACHINE_ARM: u16 = 0x01c0;
const IMAGE_FILE_MACHINE_THUMB: u16 = 0x01c2;
const IMAGE_FILE_MACHINE_ARMNT: u16 = 0x01c4;
const IMAGE_FILE_MACHINE_MIPS_R3000: u16 = 0x0162;
const IMAGE_FILE_MACHINE_MIPS_R4000: u16 = 0x0166;

// A desktop distribution containing CABs plus desktop setup metadata must
// expose all architectures. Portable game ZIPs retain the ordinary ZIP route.
fn is_desktop_cab_bundle(path: &Path) -> Result<bool, LibraryError> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(fs::File::open(path)?)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if archive.len() > 4096 {
        return Ok(false);
    }
    // InstallShield sets include arbitrary support files, unlike loose CE CAB
    // bundles. Recognize a real header/volume pair before the strict loose-file
    // classifier; filenames alone are not evidence of this container format.
    let mut is_headers = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() || !entry.name()?.to_ascii_lowercase().ends_with(".hdr") {
            continue;
        }
        let mut signature = [0u8; 4];
        if entry.read(&mut signature)? == 4 && signature == *b"ISc(" {
            is_headers.push(entry.name()?.into_owned());
        }
    }
    for header in is_headers {
        let volume = format!("{}.cab", &header[..header.len() - 4]);
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if entry.name()?.eq_ignore_ascii_case(&volume) {
                let mut signature = [0u8; 4];
                if entry.read(&mut signature)? == 4 && signature == *b"ISc(" {
                    return Ok(true);
                }
            }
        }
    }
    let mut cabinets = 0;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name()?.to_ascii_lowercase();
        if name.ends_with(".cab") {
            cabinets += 1;
            continue;
        }
        if name.ends_with(".ini") || name.ends_with(".txt") {
            continue;
        }
        if name.ends_with(".exe") {
            let mut header = Vec::new();
            (&mut entry).take(65536).read_to_end(&mut header)?;
            if header.starts_with(b"MZ") && header.len() >= 64 {
                let pe = u32::from_le_bytes(header[60..64].try_into().unwrap()) as usize;
                if let Some(coff) = header.get(pe..pe.saturating_add(24)) {
                    if coff.starts_with(b"PE\0\0")
                        && u16::from_le_bytes([coff[4], coff[5]]) == 0x14c
                    {
                        continue;
                    }
                }
            }
        }
        return Ok(false);
    }
    Ok(cabinets > 0)
}

/// WCELOAD publishes the package's installation directory under its
/// provider/application identity. This is installer state, not a game default.
pub fn register_cab_install_dir(
    registry: &mut Vec<pocket_cab::SetupRegistryValue>,
    header: &pocket_cab::WinCeInstallHeader,
) {
    let (Some(provider), Some(app), Some(directory)) = (
        header.provider.as_deref(),
        header.app_name.as_deref(),
        header.install_dir.as_deref(),
    ) else {
        return;
    };
    if provider.trim().is_empty()
        || app.trim().is_empty()
        || provider.contains('\\')
        || app.contains('\\')
        || !resource_install_dir_matches(directory, directory)
    {
        return;
    }
    let key = format!(r"HKLM\Software\Apps\{} {}", provider.trim(), app.trim());
    for name in ["InstallDir", "InstlDir"] {
        if !registry.iter().any(|value| {
            value.key.eq_ignore_ascii_case(&key) && value.name.eq_ignore_ascii_case(name)
        }) {
            registry.push(pocket_cab::SetupRegistryValue {
                key: key.clone(),
                name: name.into(),
                string: Some(directory.trim_end_matches('\\').into()),
                dword: None,
            });
        }
    }
}

/// A data-only CAB can target the game directory or one of its descendants.
/// Compare path components so similarly named sibling games never match.
fn resource_install_dir_matches(installed: &str, resource: &str) -> bool {
    fn components(path: &str) -> Option<Vec<String>> {
        if !path.starts_with('\\') || path.contains('/') {
            return None;
        }
        let parts: Vec<_> = path.split('\\').filter(|p| !p.is_empty()).collect();
        if parts.is_empty()
            || parts
                .iter()
                .any(|p| matches!(*p, "." | "..") || p.contains(':'))
        {
            return None;
        }
        Some(parts.into_iter().map(str::to_ascii_lowercase).collect())
    }
    match (components(installed), components(resource)) {
        (Some(root), Some(destination)) => destination.starts_with(&root),
        _ => false,
    }
}

/// Architecture tags describe the CAB target, not whether it contains code.
/// Resource packs built by CabWiz may declare ARM even when every payload is data.
fn data_only_cab(header: &pocket_cab::WinCeInstallHeader, files: &[pocket_cab::CabFile]) -> bool {
    header.structured && !header.files.is_empty()
        && header.files.iter().all(|entry| {
            let name=entry.destination.to_ascii_lowercase();
            !name.ends_with(".exe") && !name.ends_with(".dll")
        })
        // .999 is CabWiz's setup callback, not an installed application file.
        // Preserve it separately for the bounded registry-setup executor.
        && files.iter().all(|file| {
            let installer=file.short_name.rsplit('.').next().is_some_and(|id|id=="999")
                && !header.files.iter().any(|entry|entry.file_id==999);
            installer || !is_pe_file(&file.extracted_path)
        })
}

// Wrapper names and cabinet positions belong to the installer, not the app.
// Keep a readable stem, but distinguish names that sanitize to the same path.
fn cabinet_id(
    name: Option<&str>,
    provider: Option<&str>,
    directory: Option<&str>,
    payload: &[u8],
) -> String {
    let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) else {
        // With no declared application, only identical packages imply an update.
        return format!("cab-{:x}", md5::compute(payload));
    };
    let provider = provider.unwrap_or_default().trim();
    let directory = directory.unwrap_or_default().trim().trim_end_matches('\\');
    let key = format!("{provider}\0{name}\0{directory}").to_lowercase();
    let mut stem = sanitize_id(Some(name));
    stem.truncate(48);
    format!("{stem}-{:x}", md5::compute(key))
}

fn stage_installer_cabinets(
    source: &Path,
    staging: &Path,
    target: &Library,
) -> Result<Option<Vec<InstallerCabinetChoice>>, LibraryError> {
    if fs::metadata(source)?.len() > 256 * 1024 * 1024 {
        return Err(LibraryError::NoPocketPcCab(
            "Installer exceeds input size limit".into(),
        ));
    }
    let bytes = fs::read(source)?;
    let cabinets = match installer::extract(&bytes) {
        Ok(cabinets) => cabinets,
        Err(_) if is_nsis_installer(source) => None,
        Err(error) => return Err(LibraryError::NoPocketPcCab(error)),
    };
    let Some(cabinets) = cabinets else {
        return Ok(None);
    };
    let mut choices = Vec::new();
    let mut neutral_resources = Vec::new();
    let mut install_dirs = Vec::new();
    for (index, cabinet) in cabinets.iter().enumerate() {
        let folder = staging.join(format!("cabinet-{index}"));
        fs::create_dir(&folder)?;
        let path = folder.join("payload.cab");
        fs::write(&path, &cabinet.bytes)?;
        let probe = staging.join(format!("probe-{index}"));
        let (files, header) = pocket_cab::extract_for_install(&path, &probe)?;
        let setup = files
            .iter()
            .find(|f| f.short_name.eq_ignore_ascii_case("_setup.xml"))
            .map(|f| fs::read(&f.extracted_path))
            .transpose()?
            .map(|bytes| pocket_cab::WinCeSetupScript::parse_bytes(&bytes));
        let header = header.as_ref().filter(|h| h.structured);
        if header.is_some() || setup.is_some() {
            let arch = header
                .and_then(|h| h.arch)
                .or_else(|| setup.as_ref()?.processor_type);
            let architecture = match arch {
                Some(2577 | 1824) => "ARM".into(),
                Some(4000) => "MIPS".into(),
                Some(10003) => "SH3".into(),
                Some(0) | None => "Unspecified CPU".into(),
                Some(value) => format!("CPU {value}"),
            };
            let resource_header = header.filter(|h| data_only_cab(h, &files));
            let dir = header.and_then(|h| h.install_dir.clone());
            if resource_header.is_some() && dir.is_some() {
                neutral_resources.push((path, dir.unwrap(), cabinet.name.clone()));
            } else {
                let name = header
                    .and_then(|h| h.app_name.as_deref())
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| setup.as_ref()?.app_name.as_deref());
                let root = setup.as_ref().and_then(|s| s.install_root());
                let id = cabinet_id(
                    name,
                    header.and_then(|h| h.provider.as_deref()),
                    root.as_deref().or(dir.as_deref()),
                    &cabinet.bytes,
                );
                let named = folder.join(format!("{id}.cab"));
                fs::rename(path, &named)?;
                install_dirs.push(dir);
                choices.push(InstallerCabinetChoice {
                    index,
                    name: cabinet.name.clone(),
                    architecture,
                    path: named,
                    resources: Vec::new(),
                    addon_target: None,
                });
            }
        }
        fs::remove_dir_all(probe)?;
    }
    for (choice, dir) in choices.iter_mut().zip(install_dirs) {
        if let Some(dir) = dir {
            choice.resources = neutral_resources
                .iter()
                .filter(|(_, resource_dir, _)| resource_install_dir_matches(&dir, resource_dir))
                .map(|(path, _, _)| path.clone())
                .collect();
        }
    }
    if choices.is_empty() && !neutral_resources.is_empty() {
        for (path, dir, name) in neutral_resources {
            for game in target.games().iter().filter(|game| {
                !game.platform.is_some_and(GamePlatform::is_gizmondo)
                    && game
                        .install_dir
                        .as_ref()
                        .is_some_and(|installed| resource_install_dir_matches(installed, &dir))
            }) {
                choices.push(InstallerCabinetChoice {
                    index: choices.len(),
                    name: format!("{name} → {}", game.display_name),
                    architecture: "Add-on (installed game)".into(),
                    path: path.clone(),
                    resources: Vec::new(),
                    addon_target: Some((game.clone(), target.root.join("games").join(&game.id))),
                });
            }
        }
        if choices.is_empty() {
            return Err(LibraryError::NoPocketPcCab(
                "This data-only add-on requires a game installed at its declared WinCE destination. Install the base game first.".into(),
            ));
        }
    }
    Ok(Some(choices))
}

fn import_installer_choice(
    library: &mut Library,
    choice: &InstallerCabinetChoice,
) -> Result<GameEntry, LibraryError> {
    if let Some((game, source)) = &choice.addon_target {
        let game_dir = library.root.join("games").join(&game.id);
        for file in import_tree_files(source)? {
            let destination = game_dir.join(file.strip_prefix(source).unwrap());
            fs::create_dir_all(destination.parent().unwrap())?;
            pocket_host_fs::copy_data(file, destination)?;
        }
        let extraction = tempfile::tempdir_in(&library.root)?;
        let (files, header) = pocket_cab::extract_for_install(&choice.path, extraction.path())?;
        let mut header = header.filter(|h| h.structured).ok_or_else(|| {
            LibraryError::NoPocketPcCab("Add-on has no structured installation metadata".into())
        })?;
        // Retain the original setup callback without replacing the base CAB's
        // .999 DLL. Its directory argument must remain this CAB's own path.
        if let Some(install_dir) = header.install_dir.as_deref() {
            let setup_files: Vec<_> = files
                .iter()
                .filter(|file| {
                    file.short_name.rsplit('.').next() == Some("999")
                        && !header.files.iter().any(|entry| entry.file_id == 999)
                })
                .collect();
            if !setup_files.is_empty() {
                let identity = format!("{:x}", md5::compute(fs::read(&choice.path)?));
                let packages = game_dir.join(".cab-setups");
                let setup_root = packages.join(&identity);
                fs::create_dir_all(&setup_root)?;
                let order_path = packages.join("order.txt");
                let mut order = match fs::read_to_string(&order_path) {
                    Ok(order) => order,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(e) => return Err(e.into()),
                };
                if !order.lines().any(|old| old == identity) {
                    order.push_str(&identity);
                    order.push('\n');
                    fs::write(order_path, order)?;
                }
                fs::write(setup_root.join("install-dir.txt"), install_dir)?;
                for (index, file) in setup_files.iter().enumerate() {
                    pocket_host_fs::copy_data(
                        &file.extracted_path,
                        setup_root.join(format!("setup-{index}.999")),
                    )?;
                }
            }
        }
        // The add-on's inferred install directory can be a common
        // destination of its data files, such as a child directory of the
        // application. Use the host application's root for the synthesized
        // registration while keeping explicit CAB values and file paths.
        header.install_dir = game.install_dir.clone();
        let mut registry = std::mem::take(&mut header.registry);
        register_cab_install_dir(&mut registry, &header);
        header.registry = registry;
        pocket_cab::materialise_install_header_names(&game_dir.join("extracted"), &files, &header)?;
        let mut entry = game.clone();
        for value in header.registry {
            entry.registry.retain(|old| {
                !(old.key.eq_ignore_ascii_case(&value.key)
                    && old.name.eq_ignore_ascii_case(&value.name))
            });
            entry.registry.push(value);
        }
        write_json(&game_dir.join("game.json"), &entry)?;
        library.library.games.retain(|old| old.id != entry.id);
        library.library.games.push(entry.clone());
        return Ok(entry);
    }
    let entry = library.import_cab(&choice.path)?.clone();
    let game_dir = library.root.join("games").join(&entry.id);
    let extracted = game_dir.join("extracted");
    for resource in &choice.resources {
        import_resource_companion_cab(
            &game_dir,
            &extracted,
            resource,
            entry.install_dir.as_deref(),
        )?;
    }
    Ok(entry)
}

fn is_nsis_installer(path: &Path) -> bool {
    let Ok(data) = fs::read(path) else {
        return false;
    };
    newtua_nsis::NsisArchive::recognize(&data)
}

fn is_supported_guest_machine(machine: u16) -> bool {
    matches!(
        machine,
        IMAGE_FILE_MACHINE_ARM
            | IMAGE_FILE_MACHINE_THUMB
            | IMAGE_FILE_MACHINE_ARMNT
            | IMAGE_FILE_MACHINE_MIPS_R3000
            | IMAGE_FILE_MACHINE_MIPS_R4000
    )
}

/// `IMAGE_FILE_DLL` in the COFF characteristics word. The only
/// reliable way to tell a library from an executable: a WinCE cabinet
/// stores its payload under generated 8.3 names, so the `.dll`
/// extension is frequently not there to read.
const IMAGE_FILE_DLL: u16 = 0x2000;

/// The COFF header fields we care about at import time.
#[derive(Debug, Clone, Copy)]
struct PeSniff {
    machine: u16,
    characteristics: u16,
    managed: bool,
}

impl PeSniff {
    fn is_supported_guest(self) -> bool {
        is_supported_guest_machine(self.machine) || self.managed
    }

    fn is_dll(self) -> bool {
        (self.characteristics & IMAGE_FILE_DLL) != 0
    }
}

/// Resolve an executable's nearest GZGA directory inside this extraction.
fn gzga_game_directory(exe: &Path, extracted: &Path) -> Option<PathBuf> {
    exe.parent()?
        .ancestors()
        .take_while(|p| p.starts_with(extracted))
        .find(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                name.to_ascii_uppercase().starts_with("GZGA") && is_gizmondo_title_id(name)
            })
        })
        .map(Path::to_path_buf)
}

fn gzga_collection_root(files: &[PathBuf], extracted: &Path) -> Option<PathBuf> {
    files
        .iter()
        .any(|p| is_guest_exe(p) && gzga_game_directory(p, extracted).is_some())
        .then(|| extracted.to_path_buf())
}

/// Only the supported autorun.exe/multiboot.hog pair at the ZIP root is
/// a demo card. A pair inside a GZGA directory belongs to that game.
fn demo_card_launcher(files: &[PathBuf], extracted: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<&PathBuf> = files
        .iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("autorun.exe"))
                && is_guest_exe(path)
                && path.parent() == Some(extracted)
                && files.iter().any(|hog| {
                    hog.parent() == path.parent()
                        && hog
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.eq_ignore_ascii_case("multiboot.hog"))
                        && hog.is_file()
                })
        })
        .collect();
    candidates.sort_by_key(|path| path.components().count());
    let first = candidates.first()?;
    if candidates
        .get(1)
        .is_some_and(|second| second.components().count() == first.components().count())
    {
        return None;
    }
    Some((*first).clone())
}

/// Cheap PE header sniff: read the COFF machine and characteristics
/// without parsing the whole image.
///
/// Returns `Ok(None)` for non-PE / short files so the caller can scan
/// a whole directory without having to discriminate between "isn't a
/// PE" and "actually failed I/O".
fn sniff_pe(path: &Path) -> std::io::Result<Option<PeSniff>> {
    let mut f = fs::File::open(path)?;
    let mut head = [0u8; 0x40];
    let n = f.read(&mut head)?;
    if n < 0x40 {
        return Ok(None);
    }
    if pocket_pe::gizmondo::is_encrypted(&head) {
        // Recognition only. Do not decrypt files as an import side effect.
        return Ok(path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            .then_some(PeSniff {
                machine: pocket_pe::machine::ARM,
                managed: false,
                characteristics: 0x0002,
            }));
    }
    if &head[0..2] != b"MZ" {
        return Ok(None);
    }
    let lfanew = u32::from_le_bytes(head[0x3c..0x40].try_into().unwrap()) as u64;
    f.seek(SeekFrom::Start(lfanew))?;
    // PE signature (4) + machine (2) + sections (2) + timestamp (4)
    // + symbol table (8) + optional header size (2) + characteristics (2).
    let mut coff = [0u8; 24];
    if f.read(&mut coff)? < 24 {
        return Ok(None);
    }
    if &coff[0..4] != b"PE\0\0" {
        return Ok(None);
    }
    let declared = u16::from_le_bytes([coff[4], coff[5]]);
    // ROM extractors can leave a stale MIPS tag on ARM CE modules. Share the
    // loader's structural recognition; never rewrite installed guest files.
    let machine =
        if declared == pocket_pe::machine::MIPS_R4000 && f.metadata()?.len() <= 32 * 1024 * 1024 {
            pocket_pe::file_machine(&fs::read(path)?).unwrap_or(declared)
        } else {
            declared
        };
    let managed = if machine == pocket_pe::machine::I386 {
        let mut optional = [0u8; 216];
        u16::from_le_bytes([coff[20], coff[21]]) >= 216
            && f.read_exact(&mut optional).is_ok()
            && optional[..2] == [0x0b, 0x01]
            && u32::from_le_bytes(optional[92..96].try_into().unwrap()) >= 15
            && u32::from_le_bytes(optional[208..212].try_into().unwrap()) != 0
            && f.metadata()?.len() <= 32 * 1024 * 1024
            && pocket_netcf::entry_point(&fs::read(path)?).is_some()
    } else {
        false
    };
    Ok(Some(PeSniff {
        machine,
        managed,
        characteristics: u16::from_le_bytes([coff[22], coff[23]]),
    }))
}

/// Is `path` a guest PE that can serve as a process entry point —
/// i.e. an ARM/MIPS image that is *not* a DLL?
///
/// A resource-only satellite library (Solitaire's `pegcards.dll` is
/// 132 KiB of card artwork with zero exports) looks exactly like a
/// game to a size-ranked scan, so every entry-point search has to
/// filter on this rather than on the file extension.
fn is_guest_exe(path: &Path) -> bool {
    sniff_pe(path)
        .ok()
        .flatten()
        .is_some_and(|pe| pe.is_supported_guest() && !pe.is_dll())
}

/// Is `path` a guest DLL — an ARM/MIPS PE with `IMAGE_FILE_DLL` set?
fn is_guest_dll(path: &Path) -> bool {
    sniff_pe(path)
        .ok()
        .flatten()
        .is_some_and(|pe| pe.is_supported_guest() && pe.is_dll())
}

const GLES_CM_DLL: &str = "libgles_cm.dll";
const GLES_CL_DLL: &str = "libgles_cl.dll";
const EMULATED_GLES_DRIVERS: [&str; 2] = [GLES_CM_DLL, GLES_CL_DLL];

/// Automatic renderer selection for a CAB launched without library settings.
pub fn accelerated_renderer_build(shortcut_target: &Path) -> Option<PathBuf> {
    renderer_variant(
        shortcut_target,
        gpu_profile::GpuCompatibilityProfile::Generic,
    )
}

/// A CAB setup DLL can replace its shortcut target with a build for the
/// installed chip. Select that sibling without renaming any guest files.
fn renderer_variant(
    shortcut_target: &Path,
    driver: gpu_profile::GpuCompatibilityProfile,
) -> Option<PathBuf> {
    use gpu_profile::GpuCompatibilityProfile;
    let preferred = match driver {
        GpuCompatibilityProfile::Intel2700g => Some(GLES_CL_DLL),
        GpuCompatibilityProfile::NvidiaGoforce5500 => Some(GLES_CM_DLL),
        _ => None,
    };
    let dir = shortcut_target.parent()?;
    let stem = shortcut_target.file_stem()?.to_str()?.to_ascii_lowercase();
    // WinCE file names are case-insensitive and a cabinet writes
    // whatever case it likes, so match on lower-cased names throughout.
    let entries: Vec<(String, PathBuf)> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?.to_ascii_lowercase();
            Some((name, path))
        })
        .collect();
    // Usually there is no accelerated sibling. Do not read/map the main PE just
    // to discover that: the same check is also used while drawing library cards.
    let sibling = |path: &Path| {
        path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
            let candidate = s.to_ascii_lowercase();
            candidate != stem && candidate.starts_with(&stem)
        })
    };
    if !entries.iter().any(|(_, path)| sibling(path)) {
        return None;
    }
    let target = analysis::cached_module(shortcut_target)?;
    if target.imported_gles.is_some() {
        return None;
    }
    // A selected driver takes precedence over a bundled DLL. Break ties by
    // filename so directory iteration order never decides which PE to run.
    let (_, chosen) = entries
        .iter()
        .filter(|(_, path)| sibling(path) && is_guest_exe(path))
        .filter_map(|(name, path)| {
            let candidate = analysis::cached_module(path)?;
            if candidate.native_arm != target.native_arm {
                return None;
            }
            let driver = candidate.imported_gles?;
            let matches = preferred == Some(driver.as_str());
            let shipped = entries.iter().any(|(other, _)| *other == driver);
            Some(((!matches, !shipped, name), path))
        })
        .min_by_key(|(key, _)| *key)?;
    log::info!(
        "Selecting renderer variant {} for {}",
        chosen.display(),
        shortcut_target.display(),
    );
    Some(chosen.clone())
}

/// Identify static and explicit runtime links to the GLES 2 client library.
pub fn uses_programmable_gles(image: &pocket_pe::LoadedImage) -> bool {
    if image
        .imports
        .iter()
        .any(|import| import.dll.eq_ignore_ascii_case("libglesv2.dll"))
    {
        return true;
    }
    let dll = b"libglesv2.dll\0";
    let wide: Vec<_> = dll.iter().flat_map(|&byte| [byte, 0]).collect();
    let names = [dll.as_slice(), wide.as_slice()];
    let has_library = image.sections.iter().any(|section| {
        names.iter().any(|name| {
            section
                .data
                .windows(name.len())
                .any(|value| value.eq_ignore_ascii_case(name))
        })
    });
    has_library
        && image.sections.iter().any(|section| {
            section
                .data
                .windows(b"glCreateShader\0".len())
                .any(|value| value == b"glCreateShader\0")
        })
}

/// Infer a profile from the selected executable on a fresh import.
fn apply_import_gpu_default(entry: &mut GameEntry, game_dir: &Path) {
    use gpu_profile::GpuCompatibilityProfile;

    if entry.is_windows_ce()
        || entry.settings.gpu_compatibility_profile != GpuCompatibilityProfile::Generic
        || is_gizmondo_at(entry, &game_dir.join("extracted"))
    {
        return;
    }
    let Ok(image) = pocket_pe::load_file(&game_dir.join(&entry.executable)) else {
        return;
    };
    let imports = |driver: &str| {
        image
            .imports
            .iter()
            .any(|import| import.dll.eq_ignore_ascii_case(driver))
    };
    if uses_programmable_gles(&image) {
        entry.settings.gpu_compatibility_profile = GpuCompatibilityProfile::Adreno200;
    } else if imports(GLES_CL_DLL) {
        entry.settings.gpu_compatibility_profile = GpuCompatibilityProfile::Intel2700g;
    }
}

fn now_unix_seconds() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Extract the executable's Windows icon and store it next to the game
/// as `icon.png`, returning the path relative to the game directory.
///
/// Every frontend can then show the game's real icon the way
/// j2me-loader shows a MIDlet icon, instead of a generic placeholder.
/// A missing or unreadable icon is not an import error - we return
/// `None` and let the UI fall back.
fn extract_icon_png(game_dir: &Path, exe_abs: &Path) -> Option<PathBuf> {
    let bytes = fs::read(exe_abs).ok()?;
    let icon = pocket_pe::icon_from_pe_bytes(&bytes).ok().flatten()?;
    let path = game_dir.join("icon.png");
    let file = fs::File::create(&path).ok()?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), icon.width, icon.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    if writer.write_image_data(&icon.rgba).is_err() {
        let _ = fs::remove_file(&path);
        return None;
    }
    drop(writer);
    log::info!(
        "extracted {}x{} icon from {}",
        icon.width,
        icon.height,
        exe_abs.display()
    );
    Some(PathBuf::from("icon.png"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn accelerometer_arrows_persist_and_exclude_simulated_tilt() {
        let config = LauncherConfig::default();
        for mode in AccelerometerArrows::ALL {
            let mut settings = GameSettings::default();
            settings.accelerometer_arrows = mode;
            settings.pocketpc_tilt_input = Some(TiltInput::FourDirections);
            let saved = serde_json::to_string(&settings).unwrap();
            let restored: GameSettings = serde_json::from_str(&saved).unwrap();
            assert_eq!(restored.accelerometer_arrows, mode);
            assert_eq!(
                restored.effective_tilt_axes(&config).is_none(),
                mode.enabled()
            );
        }
    }

    #[test]
    fn reported_version_is_optional_and_independent_of_ce_images() {
        let saved = serde_json::to_value(GameSettings::default()).unwrap();
        assert!(saved.get("pocketpc_version").is_none());
        let mut settings: GameSettings = serde_json::from_value(saved).unwrap();
        assert!(settings.pocketpc_version.is_none());
        let old: windows_ce::PocketPcVersion = serde_json::from_str(r#""4.2""#).unwrap();
        assert_eq!(old.fixed_version(), Some((4, 20, 1081)));
        assert_eq!(
            windows_ce::PocketPcVersion::Ce421.fixed_version(),
            Some((4, 21, 1088))
        );
        for version in windows_ce::PocketPcVersion::ALL {
            settings.pocketpc_version = Some(version);
            let value = serde_json::to_value(&settings).unwrap();
            let key = version.fixed_version().map_or_else(
                || "Automatic".to_owned(),
                |(major, minor, _)| format!("{major}.{minor}"),
            );
            assert_eq!(value["pocketpc_version"], key);
            let restored: GameSettings = serde_json::from_value(value).unwrap();
            assert_eq!(restored.pocketpc_version, Some(version));
            assert!(restored.windows_ce.is_none());
        }
    }

    #[test]
    fn direct_keyboard_launch_suspends_conflicting_controls_without_erasing_the_profile() {
        use super::*;
        let saved = GameSettings {
            direct_keyboard_input: Some(true),
            pocketpc_phone_softkeys: true,
            pocketpc_swap_button_groups: true,
            pocketpc_tilt_input: Some(TiltInput::FourDirections),
            accelerometer_arrows: AccelerometerArrows::High,
            pocketpc_touch_steering: true,
            ..GameSettings::default()
        };
        let mut run = saved.clone();
        run.apply_direct_keyboard_controls();
        assert_eq!(run.controls_mode(), stylus_grid::ControlsMode::Normal);
        assert!(
            !run.pocketpc_touch_steering
                && !run.pocketpc_phone_softkeys
                && !run.pocketpc_swap_button_groups
        );
        assert!(!run.accelerometer_arrows.enabled());
        assert_eq!(
            run.effective_tilt_input(&LauncherConfig::default()),
            TiltInput::Accelerometer
        );
        assert!(saved.pocketpc_phone_softkeys && saved.pocketpc_swap_button_groups);
        assert_eq!(saved.controls_mode(), stylus_grid::ControlsMode::Zones);
    }

    #[test]
    fn direct_keyboard_inherits_platform_and_roundtrips_both_overrides() {
        let mut settings: GameSettings = serde_json::from_str("{}").unwrap();
        assert!(serde_json::to_value(&settings)
            .unwrap()
            .get("direct_keyboard_input")
            .is_none());
        for ce in [false, true] {
            assert_eq!(settings.effective_direct_keyboard(ce), ce);
            settings.direct_keyboard_input = Some(!ce);
            let restored: GameSettings =
                serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
            assert_eq!(restored.effective_direct_keyboard(ce), !ce);
            assert!(restored.has_custom_settings(&super::LauncherConfig::default()));
            settings = GameSettings::default();
        }
    }

    #[test]
    fn smartphone_keypad_is_opt_in_and_keeps_the_existing_settings_key() {
        let mut settings: GameSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.pocketpc_phone_softkeys);
        settings.pocketpc_phone_softkeys = true;
        let saved = serde_json::to_value(&settings).unwrap();
        assert_eq!(saved["pocketpc_phone_softkeys"], true);
        let restored: GameSettings = serde_json::from_value(saved).unwrap();
        assert!(restored.pocketpc_phone_softkeys);
    }

    #[test]
    fn tilt_input_inherits_or_overrides_the_emulator_default() {
        let config: LauncherConfig =
            serde_json::from_str(r#"{"pocketpc_tilt_input":"four_directions"}"#).unwrap();
        let mut settings: GameSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(
            LauncherConfig::default().pocketpc_tilt_input,
            TiltInput::Accelerometer
        );
        assert_eq!(
            settings.effective_tilt_input(&config),
            TiltInput::FourDirections
        );
        settings.pocketpc_tilt_input = Some(TiltInput::Accelerometer);
        let roundtrip: GameSettings =
            serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(
            roundtrip.effective_tilt_input(&config),
            TiltInput::Accelerometer
        );
    }

    #[test]
    fn custom_settings_badge_follows_saved_overrides_and_reset() {
        let config = super::LauncherConfig::default();
        let mut settings = super::GameSettings::default();
        assert!(!settings.has_custom_settings(&config));
        settings.upscale_filter = "smaa_soft".into();
        assert!(!settings.has_custom_settings(&config));
        settings.pocketpc_controls = Some(super::stylus_grid::ControlsMode::Normal);
        assert!(!settings.has_custom_settings(&config));
        settings.rotation = super::RotationPref::Cw90;
        assert!(settings.has_custom_settings(&config));
        settings = super::GameSettings::default();
        settings.screen = super::ScreenPref::Qvga;
        assert!(settings.has_custom_settings(&config));
    }

    #[test]
    fn android_touch_layout_defaults_and_roundtrips_independently_of_size() {
        use super::*;
        let mut old = serde_json::to_value(LauncherConfig::default()).unwrap();
        old.as_object_mut()
            .unwrap()
            .remove("android_pocketpc_touch_layout");
        let defaults: LauncherConfig = serde_json::from_value(old).unwrap();
        assert_eq!(
            defaults.android_pocketpc_touch_layout,
            PocketPcTouchLayout::Classic
        );
        for layout in [
            PocketPcTouchLayout::Classic,
            PocketPcTouchLayout::Controller,
        ] {
            for size in [PocketPcControlsSize::Normal, PocketPcControlsSize::Big] {
                let mut config = LauncherConfig::default();
                config.android_pocketpc_touch_layout = layout;
                config.android_pocketpc_controls_size = size;
                let encoded = serde_json::to_string(&config).unwrap();
                let loaded: LauncherConfig = serde_json::from_str(&encoded).unwrap();
                assert_eq!(loaded.android_pocketpc_touch_layout, layout);
                assert_eq!(loaded.android_pocketpc_controls_size, size);
                assert_eq!(
                    loaded.android_gizmondo_controls_size,
                    PocketPcControlsSize::Normal
                );
            }
        }
    }

    #[test]
    fn gizmondo_qvga_rotates_only_the_presented_image() {
        for screen in ScreenPref::ALL {
            let settings = GameSettings {
                screen,
                ..Default::default()
            };
            let (w, h) = screen.gizmondo_size();
            let turn = settings.presentation_rotation(true);
            if screen == ScreenPref::Qvga {
                assert_eq!((w, h), (240, 320));
                assert_eq!(turn, RotationPref::Cw90);
            } else {
                assert_eq!((w, h), (320, 240));
                assert_eq!(turn, RotationPref::None);
            }
            assert_eq!(settings.presentation_rotation(false), RotationPref::None);
        }
        let saved = GameSettings {
            screen: ScreenPref::Qvga,
            rotation: RotationPref::Cw90,
            ..Default::default()
        };
        assert_eq!(saved.presentation_rotation(true), RotationPref::Cw90);
        assert_eq!(saved.presentation_rotation(false), RotationPref::Cw90);
    }

    #[test]
    fn gizmondo_screen_overflow_defaults_off_and_round_trips() {
        use super::*;
        let mut legacy = serde_json::to_value(LauncherConfig::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("android_gizmondo_maximize_screen");
        let mut config: LauncherConfig = serde_json::from_value(legacy).unwrap();
        assert!(!config.android_gizmondo_maximize_screen);
        for enabled in [true, false] {
            config.android_gizmondo_maximize_screen = enabled;
            let restored: LauncherConfig =
                serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
            assert_eq!(restored.android_gizmondo_maximize_screen, enabled);
            assert_eq!(
                restored.android_gizmondo_controls_size,
                PocketPcControlsSize::Normal
            );
        }
    }

    #[test]
    fn gizmondo_control_size_is_global_independent_and_backward_compatible() {
        use super::*;
        let mut old = serde_json::to_value(LauncherConfig::default()).unwrap();
        old.as_object_mut()
            .unwrap()
            .remove("android_gizmondo_controls_size");
        let mut config: LauncherConfig = serde_json::from_value(old).unwrap();
        assert_eq!(
            config.android_gizmondo_controls_size,
            PocketPcControlsSize::Normal
        );
        config.android_gizmondo_controls_size = PocketPcControlsSize::Big;
        let saved = serde_json::to_string(&config).unwrap();
        let restored: LauncherConfig = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            restored.android_gizmondo_controls_size,
            PocketPcControlsSize::Big
        );
        assert_eq!(
            restored.android_pocketpc_controls_size,
            PocketPcControlsSize::Normal
        );
    }

    #[test]
    fn legacy_graphics_overrides_are_discarded_without_changing_resolution() {
        let mut value = serde_json::to_value(super::LauncherConfig::default()).unwrap();
        value["anisotropic_filtering"] = serde_json::json!(8);
        value["gles_internal_resolution"] = serde_json::json!(5);
        value["upscale_filter"] = serde_json::json!("xbrz");
        let config: super::LauncherConfig = serde_json::from_value(value).unwrap();
        assert_eq!(config.gles_internal_resolution, 5);
        let saved = serde_json::to_value(config).unwrap();
        assert!(saved.get("anisotropic_filtering").is_none());
        assert!(saved.get("upscale_filter").is_none());
        let old_game =
            serde_json::from_value::<super::GameSettings>(serde_json::json!({})).unwrap();
        assert_eq!(old_game.upscale_filter, "none");
    }

    #[test]
    fn resolution_selection_preserves_saved_policies() {
        for (policy, scale, all) in [
            (1, 1, false),
            (2, 2, true),
            (3, 2, false),
            (4, 3, false),
            (5, 4, false),
            (6, 3, true),
            (7, 4, true),
        ] {
            let mut value = serde_json::to_value(super::LauncherConfig::default()).unwrap();
            value["gles_internal_resolution"] = serde_json::json!(policy);
            let mut config: super::LauncherConfig = serde_json::from_value(value).unwrap();
            assert_eq!(config.gles_resolution_selection(), (scale, all));
            config.set_gles_resolution_selection(scale, all);
            assert_eq!(config.gles_internal_resolution, policy);
            assert_eq!(
                serde_json::to_value(config).unwrap()["gles_internal_resolution"],
                policy
            );
        }
    }

    #[test]
    fn legacy_optimization_switches_are_ignored_and_removed() {
        let mut value = serde_json::to_value(super::LauncherConfig::default()).unwrap();
        value["optimizations"] = serde_json::json!({"fast_memory_access":false,"extended_tlb_cache":false,"responsive_scheduling":false,"extended_jump_cache":false});
        let config: super::LauncherConfig = serde_json::from_value(value).unwrap();
        assert!(serde_json::to_value(config)
            .unwrap()
            .get("optimizations")
            .is_none());
    }

    #[test]
    fn deadzone_defaults_and_per_game_json_roundtrip() {
        use super::*;
        let default = LauncherConfig::default();
        assert!(default.gpu_renderer);
        assert_eq!(default.gles_internal_resolution, 1);
        let mut old_config = serde_json::to_value(&default).unwrap();
        old_config
            .as_object_mut()
            .unwrap()
            .remove("gles_internal_resolution");
        assert_eq!(
            serde_json::from_value::<LauncherConfig>(old_config.clone())
                .unwrap()
                .gles_internal_resolution,
            1
        );
        old_config["gles_internal_resolution"] = serde_json::json!(2);
        assert_eq!(
            serde_json::from_value::<LauncherConfig>(old_config)
                .unwrap()
                .gles_internal_resolution,
            2
        );
        let mut qvga_config = serde_json::to_value(&default).unwrap();
        qvga_config["gles_internal_resolution"] = serde_json::json!(3);
        assert_eq!(
            serde_json::from_value::<LauncherConfig>(qvga_config)
                .unwrap()
                .gles_internal_resolution,
            3
        );
        let mut legacy = serde_json::to_value(&default).unwrap();
        legacy.as_object_mut().unwrap().remove("gpu_renderer");
        assert!(
            serde_json::from_value::<LauncherConfig>(legacy.clone())
                .unwrap()
                .gpu_renderer
        );
        legacy["gpu_renderer"] = serde_json::json!(false);
        assert!(
            !serde_json::from_value::<LauncherConfig>(legacy)
                .unwrap()
                .gpu_renderer
        );
        let settings: GameSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.dpad_deadzone, DpadDeadzone::Large);
        for zone in DpadDeadzone::ALL {
            let settings = GameSettings {
                dpad_deadzone: zone,
                ..GameSettings::default()
            };
            let restored: GameSettings =
                serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
            assert_eq!(restored.dpad_deadzone, zone);
            assert!(zone.stick_threshold(true) < zone.stick_threshold(false));
        }
        assert_eq!(DpadDeadzone::Small.touch_radius(), 0.16);
        assert_eq!(DpadDeadzone::Large.touch_radius(), 0.45);
    }

    use super::*;
    use std::path::PathBuf;

    #[test]
    fn runtime_profiles_keep_settings_separate_and_share_the_catalogue() {
        let root = tempfile::tempdir().unwrap();
        let mut standard = Library::open(root.path()).unwrap();
        standard.config_mut().fullscreen = false;
        standard.config_mut().colors_language = "en".into();
        standard.save().unwrap();
        let original = fs::read(root.path().join(CONFIG_FILE_NAME)).unwrap();
        let mut deck = Library::open_with_profile(root.path(), LauncherProfile::SteamDeck).unwrap();
        deck.config_mut().fullscreen = true;
        deck.config_mut().colors_language = "fr".into();
        deck.save().unwrap();
        assert_eq!(
            fs::read(root.path().join(CONFIG_FILE_NAME)).unwrap(),
            original
        );
        assert!(
            Library::open_with_profile(root.path(), LauncherProfile::SteamDeck)
                .unwrap()
                .config()
                .fullscreen
        );
        assert!(!Library::open(root.path()).unwrap().config().fullscreen);
        // Handles retain the selected profile across later saves and reloads.
        standard.config_mut().colors_language = "de".into();
        standard.save().unwrap();
        assert_eq!(
            Library::open_with_profile(root.path(), LauncherProfile::SteamDeck)
                .unwrap()
                .config()
                .colors_language,
            "fr"
        );
        assert_eq!(standard.root(), deck.root());
        assert_eq!(standard.games().len(), deck.games().len());
    }

    #[test]
    fn deck_profile_preserves_saved_bindings() {
        let root = tempfile::tempdir().unwrap();
        let mut config = LauncherConfig::default();
        config
            .gamepad_bindings
            .insert("West".into(), GuestButton::ButtonA);
        config.gamepad_fullscreen = Some("West".into());
        write_json(
            &root
                .path()
                .join(LauncherProfile::SteamDeck.config_file_name()),
            &config,
        )
        .unwrap();
        let deck = Library::open_with_profile(root.path(), LauncherProfile::SteamDeck).unwrap();
        assert_eq!(deck.config().gamepad_bindings, config.gamepad_bindings);
        assert_eq!(deck.config().gamepad_fullscreen, config.gamepad_fullscreen);
        assert!(!root.path().join(CONFIG_FILE_NAME).exists());
    }

    #[test]
    fn prepared_import_retains_runtime_profile_without_touching_standard_settings() {
        let root = tempfile::tempdir().unwrap();
        let archive = update_fixture(root.path(), b"profile import");
        let target = root.path().join("library");
        let mut deck = Library::open_with_profile(&target, LauncherProfile::SteamDeck).unwrap();
        deck.config_mut().colors_language = "fr".into();
        deck.save().unwrap();
        let pending = deck.prepare_import(archive).unwrap();
        assert_eq!(pending.profile, LauncherProfile::SteamDeck);
        assert!(pending
            .staging
            .path()
            .join(LauncherProfile::SteamDeck.config_file_name())
            .exists());
        assert!(!pending.staging.path().join(CONFIG_FILE_NAME).exists());
        let games = deck.apply_prepared_import(pending, false).unwrap();
        assert!(!target.join(CONFIG_FILE_NAME).exists());
        let standard = Library::open(&target).unwrap();
        assert!(standard.get(&games[0].id).is_some());
        assert_eq!(
            Library::open_with_profile(&target, LauncherProfile::SteamDeck)
                .unwrap()
                .config()
                .colors_language,
            "fr"
        );
    }

    #[test]
    fn colors_language_eligibility_uses_title_id_not_display_name() {
        let root = tempfile::tempdir().unwrap();
        let mut game: GameEntry = serde_json::from_value(serde_json::json!({
            "id": "test", "display_name": "Renamed game", "source_cab": "game.zip",
            "executable": "extracted/GZGA200015/autorun.exe", "imported_at": 0
        }))
        .unwrap();
        assert!(is_colors_game(&game, root.path()));
        game.executable = "extracted/gzga270015/autorun.exe".into();
        assert!(is_colors_game(&game, root.path()));
        game.display_name = "Colors".into();
        game.executable = "extracted/GZGA200016/autorun.exe".into();
        assert!(!is_colors_game(&game, root.path()));
    }

    #[test]
    fn colors_launch_choices_use_local_files_and_remember_only_available_languages() {
        let root = tempfile::tempdir().unwrap();
        let mut game: GameEntry = serde_json::from_value(serde_json::json!({
            "id": "GZGA200015", "display_name": "Custom name", "source_cab": "game.zip",
            "executable": "extracted/Colors.exe", "imported_at": 0
        }))
        .unwrap();
        let card = game.extracted_dir(root.path());
        fs::create_dir_all(&card).unwrap();
        assert!(is_colors_game(&game, root.path()));
        assert!(colors_languages(&game, root.path()).is_empty());
        fs::write(card.join("bstrings.ENG"), b"english").unwrap();
        assert_eq!(colors_languages(&game, root.path()).len(), 1);
        assert_eq!(
            colors_launch_language(&game, root.path(), "french"),
            "english"
        );
        fs::write(card.join("BSTRINGS.FRA"), b"french").unwrap();
        fs::write(card.join("bstrings.fre"), b"same language alias").unwrap();
        fs::write(card.join("bstrings.xyz"), b"unknown").unwrap();
        assert_eq!(
            colors_languages(&game, root.path())
                .iter()
                .map(|l| l.id)
                .collect::<Vec<_>>(),
            vec!["english", "french"]
        );
        assert_eq!(
            colors_launch_language(&game, root.path(), "french"),
            "french"
        );
        assert_eq!(
            colors_launch_language(&game, root.path(), "german"),
            "english"
        );
        game.id = "GZGA270015".into();
        let other = game.extracted_dir(root.path());
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("bstrings.ita"), b"italian").unwrap();
        assert_eq!(
            colors_launch_language(&game, root.path(), "french"),
            "italian"
        );
        assert_eq!(colors_languages(&game, root.path()).len(), 1);
        fs::write(other.join("bstrings.spa"), b"spanish").unwrap();
        assert_eq!(
            colors_launch_language(&game, root.path(), "french"),
            "italian"
        );
        for id in ["GZGA800015", "GZGA900015", "GZGA200016"] {
            game.id = id.into();
            assert!(!is_colors_game(&game, root.path()));
            assert!(colors_languages(&game, root.path()).is_empty());
        }
    }

    #[test]
    fn colors_configuration_migrates_defaults_and_roundtrips_player_settings() {
        let old: LauncherConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(old.colors_server_url, default_colors_server_url());
        assert_eq!(
            LauncherConfig::default().colors_server_url,
            default_colors_server_url()
        );
        for value in ["", "   "] {
            let config: LauncherConfig =
                serde_json::from_value(serde_json::json!({"colors_server_url": value})).unwrap();
            assert_eq!(config.colors_server_url, default_colors_server_url());
        }
        assert_eq!(old.colors_language, "english");
        assert!(old.colors_terminal_id.is_empty());
        assert!(old.gprs_enabled);
        assert!(!old.gps_fixed_enabled);
        let mut updated = old;
        updated.colors_server_url = "https://colors.example.org".into();
        updated.colors_terminal_id = "Player-A".into();
        updated.colors_language = "french".into();
        updated.gprs_enabled = false;
        updated.gps_fixed_enabled = true;
        updated.gps_fixed_latitude = -33.1234567;
        updated.gps_fixed_longitude = 151.7654321;
        let decoded: LauncherConfig =
            serde_json::from_str(&serde_json::to_string(&updated).unwrap()).unwrap();
        assert_eq!(decoded.colors_server_url, updated.colors_server_url);
        assert_eq!(decoded.colors_terminal_id, updated.colors_terminal_id);
        assert_eq!(decoded.colors_language, "french");
        assert!(!decoded.gprs_enabled);
        assert!(decoded.gps_fixed_enabled);
        assert_eq!(decoded.gps_fixed_latitude, -33.1234567);
        assert_eq!(decoded.gps_fixed_longitude, 151.7654321);
    }

    fn tmpdir(name: &str) -> PathBuf {
        tempfile::Builder::new()
            .prefix(&format!("pockethle-library-test-{name}-"))
            .tempdir()
            .unwrap()
            .keep()
    }

    #[test]
    fn repeated_fixture_names_reserve_independent_directories() {
        let first = tmpdir("parallel");
        fs::write(first.join("marker"), b"kept").unwrap();
        let second = tmpdir("parallel");
        assert_ne!(first, second);
        assert!(first.join("marker").is_file());
        assert!(!second.join("marker").exists());
        fs::remove_dir_all(first).unwrap();
        fs::remove_dir_all(second).unwrap();
    }

    #[test]
    fn import_names_do_not_select_a_profile_and_reimports_keep_user_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let library = Library::open(root).unwrap();
        let mut game = entry_with_install_dir(None);
        game.source_cab = "alien-hominid.zip".into();
        game.executable = "extracted/Alien Hominid.exe".into();
        assert!(!is_gizmondo_game(&game, root));
        game.executable = "extracted/cod2.exe".into();
        Library::configure_direct_import(&mut game, root);
        assert_eq!(game.settings.rotation, RotationPref::None);
        library
            .preserve_import_preferences(&mut game, None, root)
            .unwrap();
        assert_eq!(game.settings.rotation, RotationPref::None);
        let mut previous = game.clone();
        previous.settings.rotation = RotationPref::Cw90;
        previous.settings.screen = ScreenPref::Landscape;
        library
            .preserve_import_preferences(&mut game, Some(&previous), root)
            .unwrap();
        assert_eq!(game.settings.rotation, RotationPref::Cw90);
        assert_eq!(game.settings.screen, ScreenPref::Landscape);
    }

    fn entry_with_install_dir(install_dir: Option<&str>) -> GameEntry {
        GameEntry {
            platform: None,
            id: "spore".to_string(),
            display_name: "Spore v1.0.4".to_string(),
            provider: None,
            executable: PathBuf::from("extracted/spore.exe"),
            source_cab: "spore.cab".to_string(),
            install_dir: install_dir.map(str::to_string),
            install_dirs: Vec::new(),
            save_prefix: None,
            registry: Vec::new(),
            imported_at: 0,
            settings: GameSettings::default(),
            icon: None,
            companions: Vec::new(),
        }
    }

    #[test]
    fn compatibility_is_offered_without_gles_only_for_pocket_pc() {
        let root = tempfile::tempdir().unwrap();
        let mut game = entry_with_install_dir(None);
        for platform in [
            GamePlatform::Gizmondo,
            GamePlatform::GizmondoShell,
            GamePlatform::WindowsCe,
            GamePlatform::PocketPc,
        ] {
            game.platform = Some(platform);
            let advice = gpu_profile::ImportAdvice::for_game(&game, root.path());
            assert_eq!(advice.is_some(), platform == GamePlatform::PocketPc);
            assert!(!advice.is_some_and(|options| options.choose_gpu_profile));
        }
    }

    #[test]
    fn setup_xml_install_dir_wins_over_the_binary_header() {
        // A cabinet whose `_setup.xml` installs into a nested vendor
        // directory. The library must follow the script, not the
        // executable's own file name.
        let root = tmpdir("setup_install_dir_vendor_subdir");
        std::fs::create_dir_all(&root).unwrap();
        let xml = root.join("_setup.xml");
        std::fs::write(
            &xml,
            concat!(
                "<wap-provisioningdoc>",
                "<characteristic type=\"Install\">",
                "<parm name=\"InstallDir\" value=\"%CE1%\\SONIC\" />",
                "</characteristic>",
                "<characteristic type=\"FileOperation\">",
                "<characteristic type=\"%CE1%\\Gameloft\\SONIC\" translation=\"install\" />",
                "</characteristic>",
                "</wap-provisioningdoc>",
            ),
        )
        .unwrap();
        let files = vec![pocket_cab::CabFile {
            short_name: "_setup.xml".to_string(),
            extracted_path: xml,
            size: 0,
        }];
        assert_eq!(
            setup_install_dir(&files).as_deref(),
            Some("\\Program Files\\Gameloft\\SONIC\\")
        );
    }

    #[test]
    fn setup_install_dir_is_absent_without_a_script() {
        assert!(setup_install_dir(&[]).is_none());
    }

    #[test]
    fn setup_install_dir_skips_the_start_menu() {
        // Asphalt 2 3D's script makes `%CE2%\\Start Menu` before it
        // makes `%InstallDir%`, so declaration order alone would pick
        // the shell folder the shortcut lives in.
        let root = tmpdir("setup_install_dir_start_menu");
        fs::create_dir_all(&root).unwrap();
        let xml = root.join("_setup.xml");
        fs::write(
            &xml,
            concat!(
                "<wap-provisioningdoc>",
                "<characteristic type=\"Install\">",
                "<parm name=\"InstallDir\" value=\"%CE1%\\Asphalt 2 3D\" />",
                "</characteristic>",
                "<characteristic type=\"FileOperation\">",
                "<characteristic type=\"%CE2%\\Start Menu\">",
                "<characteristic type=\"MakeDir\" />",
                "</characteristic>",
                "<characteristic type=\"%InstallDir%\">",
                "<characteristic type=\"MakeDir\" />",
                "</characteristic>",
                "</characteristic>",
                "</wap-provisioningdoc>",
            ),
        )
        .unwrap();
        let files = vec![pocket_cab::CabFile {
            short_name: "_setup.xml".to_string(),
            extracted_path: xml,
            size: 0,
        }];
        assert_eq!(
            setup_install_dir(&files).as_deref(),
            Some("\\Program Files\\Asphalt 2 3D\\")
        );
    }

    #[test]
    fn gizmondo_module_path_keeps_nested_card_directory_and_mount_target() {
        let root = tmpdir("gizmondo-module-nested");
        let mut entry = entry_with_install_dir(Some("\\SD Card\\"));
        entry.id = "GZAP250006".into();
        entry.executable = "extracted/GZAP250006/CoPilot.exe".into();
        let data = entry.extracted_dir(&root).join("GZAP250006");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("CoPilot.exe"), b"fixture").unwrap();
        fs::write(data.join("pid.cfg"), b"pid").unwrap();
        assert_eq!(
            entry.gizmondo_guest_exe_path(&root).as_deref(),
            Some("\\SD Card\\GZAP250006\\CoPilot.exe")
        );
        assert_eq!(
            entry.install_mount_dir(&root, "\\SD Card\\GZAP250006\\"),
            data
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gizmondo_flattened_module_preserves_declared_install_alias() {
        let root = tmpdir("gizmondo-module-flat");
        let mut entry = entry_with_install_dir(Some("\\SD Card\\GZAP250006\\"));
        entry.executable = "extracted/CoPilot.exe".into();
        assert_eq!(
            entry.gizmondo_guest_exe_path(&root).as_deref(),
            Some("\\SD Card\\GZAP250006\\CoPilot.exe")
        );
        entry.install_dir = None;
        assert_eq!(
            entry.gizmondo_guest_exe_path(&root).as_deref(),
            Some("\\SD Card\\CoPilot.exe")
        );
    }

    #[test]
    fn external_sd_card_keeps_the_shell_install_path_and_round_trips_settings() {
        let library = tempfile::tempdir().unwrap();
        let card = tempfile::tempdir().unwrap();
        fs::write(card.path().join("autorun.exe"), b"card fixture").unwrap();
        let mut entry = entry_with_install_dir(None);
        entry.platform = Some(GamePlatform::GizmondoShell);
        entry.executable = "extracted/Flash Disk2/GTShell.exe".into();
        let original_card = entry
            .extracted_dir(library.path())
            .join(gizmondo_profile::CARD.archive);
        assert_eq!(
            entry.gizmondo_storage_card_root(library.path()),
            original_card
        );
        entry.settings.storage_card_dir = Some(card.path().into());
        let saved = serde_json::to_string(&entry).unwrap();
        let restored: GameEntry = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            restored.gizmondo_storage_card_root(library.path()),
            card.path()
        );
        assert_eq!(
            fs::read(
                restored
                    .gizmondo_storage_card_root(library.path())
                    .join("autorun.exe")
            )
            .unwrap(),
            b"card fixture"
        );
        assert_eq!(
            restored.gizmondo_guest_exe_path(library.path()).as_deref(),
            Some("\\Flash Disk2\\GTShell.exe")
        );
        assert_eq!(restored.relative_dir(), entry.relative_dir());
        entry.settings.storage_card_dir = Some("SD Card".into());
        assert_eq!(
            entry.gizmondo_storage_card_root(library.path()),
            library.path().join("SD Card")
        );
        entry.settings = serde_json::from_str("{}").unwrap();
        assert_eq!(
            entry.gizmondo_storage_card_root(library.path()),
            original_card
        );
    }

    #[test]
    fn guest_paths_follow_the_cabinet_install_dir() {
        let entry = entry_with_install_dir(Some("\\Program Files\\EA\\Spore v1.0.4\\"));
        assert_eq!(
            entry.guest_install_prefix().as_deref(),
            Some("\\Program Files\\EA\\Spore v1.0.4\\")
        );
        assert_eq!(
            entry.guest_exe_path().as_deref(),
            Some("\\Program Files\\EA\\Spore v1.0.4\\spore.exe")
        );
    }

    #[test]
    fn guest_executable_preserves_installed_subdirectories() {
        let mut entry = entry_with_install_dir(Some("\\Program Files\\Vendor\\Game\\"));
        entry.executable = PathBuf::from("extracted/bin/game.exe");
        assert_eq!(
            entry.guest_exe_path().as_deref(),
            Some("\\Program Files\\Vendor\\Game\\bin\\game.exe")
        );
        entry.executable = PathBuf::from("extracted/../other.exe");
        assert!(entry.guest_exe_path().is_none());
    }

    #[test]
    fn guest_prefix_normalises_a_missing_separator() {
        let entry = entry_with_install_dir(Some("\\Program Files\\Asphalt 2 3D"));
        assert_eq!(
            entry.guest_exe_path().as_deref(),
            Some("\\Program Files\\Asphalt 2 3D\\spore.exe")
        );
    }

    #[test]
    fn portable_launch_defaults_respect_origin_and_installation() {
        let root = tmpdir("portable-defaults");
        let mut entry = entry_with_install_dir(None);
        entry.id = "portable".into();
        entry.executable = "extracted/bin/engine.exe".into();
        let dir = entry.extracted_dir(&root).join("bin");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("engine.exe"), []).unwrap();
        let script = dir.join("run.bat");
        fs::write(&script, "Engine.exe -L . -hda disk.img\r\n").unwrap();
        let args =
            |game: &GameEntry, origin| game.launch_defaults(&root, origin).unwrap().arguments;
        for archive in ["test.ZIP", "test.rar"] {
            entry.source_cab = archive.into();
            assert_eq!(
                args(&entry, LaunchOrigin::Library).as_deref(),
                Some("-L . -hda disk.img")
            );
            assert_eq!(args(&entry, LaunchOrigin::Child), None);
        }
        entry.source_cab = "test.cab".into();
        assert_eq!(args(&entry, LaunchOrigin::Library), None);
        entry.source_cab = "test.zip".into();
        entry.install_dir = Some(r"\Program Files\Example".into());
        assert_eq!(args(&entry, LaunchOrigin::Library), None);
        entry.install_dir = None;
        fs::write(&script, "Engine.exe -x\nother.exe").unwrap();
        assert_eq!(args(&entry, LaunchOrigin::Library), None);
        fs::write(&script, format!("Engine.exe {}", "x".repeat(4096))).unwrap();
        assert_eq!(args(&entry, LaunchOrigin::Library), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn portable_launch_paths_preserve_archive_directories_and_enable_saves() {
        let root = tmpdir("portable-launch");
        fs::create_dir_all(&root).unwrap();
        let mut entry = entry_with_install_dir(None);
        entry.id = "portable".into();
        entry.source_cab = "portable.zip".into();
        entry.executable = "extracted/wrapper/bin/engine.exe".into();
        let paths = entry.guest_launch_paths(&root).unwrap();
        assert_eq!(paths.install_prefix, "\\Program Files\\Game\\");
        assert_eq!(
            paths.module_path,
            "\\Program Files\\Game\\wrapper\\bin\\engine.exe"
        );
        assert_eq!(paths.working_dir, "\\Program Files\\Game\\wrapper\\bin\\");
        assert_eq!(paths.save_prefix, paths.install_prefix);
        // Derived at launch time: existing ZIP entries need no migration/reimport.
        assert!(entry.install_dir.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn portable_launch_does_not_replace_gizmondo_card_storage() {
        let root = tmpdir("portable-gizmondo");
        let mut entry = entry_with_install_dir(None);
        entry.id = "portable".into();
        entry.source_cab = "card.zip".into();
        entry.platform = Some(GamePlatform::Gizmondo);
        assert!(entry.guest_launch_paths(&root).is_none());
        entry.platform = None;
        fs::create_dir_all(entry.extracted_dir(&root).join("GZGA200099")).unwrap();
        assert!(entry.guest_launch_paths(&root).is_none());
        // Explicit user classification retains priority over autodetection.
        entry.platform = Some(GamePlatform::PocketPc);
        assert!(entry.guest_launch_paths(&root).is_some());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retained_manifest_redirects_only_the_verified_main_program() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut game = entry_with_install_dir(Some(r"\Program Files\Example\"));
        game.source_cab = "example.cab".into();
        game.executable = "extracted/start.exe".into();
        game.install_dirs = vec![r"\Windows\Studio\Example\".into()];
        let extracted = game.extracted_dir(root);
        fs::create_dir_all(&extracted).unwrap();
        fs::write(extracted.join("_setup.xml"),br#"<wap-provisioningdoc>
        <characteristic type="Install"><parm name="InstallDir" value="%CE1%\Example" /></characteristic>
        <characteristic type="FileOperation">
        <characteristic type="%CE2%\Studio\Example">
        <characteristic type="start.exe"><characteristic type="Extract"><parm name="Source" value="APP.001" /></characteristic></characteristic>
        </characteristic>
        <characteristic type="%CE17%"><characteristic type="Example.lnk"><characteristic type="Shortcut">
        <parm name="Source" value="%CE2%\Studio\Example\start.exe" />
        </characteristic></characteristic></characteristic></characteristic></wap-provisioningdoc>"#).unwrap();
        let paths = game.guest_launch_paths(root).unwrap();
        assert_eq!(paths.module_path, r"\Windows\Studio\Example\start.exe");
        assert_eq!(paths.save_prefix, r"\Program Files\Example\");
        assert_eq!(
            paths.save_alias.as_deref(),
            Some(r"\Windows\Studio\Example\")
        );
        game.save_prefix = Some(r"\My Documents\Example\".into());
        let explicit = game.guest_launch_paths(root).unwrap();
        assert!(explicit.save_alias.is_none());
        assert_eq!(explicit.save_prefix, r"\My Documents\Example\");
        game.executable = "extracted/helper.exe".into();
        let helper = game.guest_launch_paths(root).unwrap();
        assert_eq!(helper.module_path, r"\Program Files\Example\helper.exe");
    }

    #[test]
    fn installed_launch_keeps_declared_storage_and_uses_executable_directory() {
        let root = tmpdir("installed-launch");
        fs::create_dir_all(&root).unwrap();
        let mut entry = entry_with_install_dir(Some("\\Program Files\\Vendor\\App"));
        entry.executable = "extracted/bin/engine.exe".into();
        entry.save_prefix = Some("\\My Documents\\App\\".into());
        let paths = entry.guest_launch_paths(&root).unwrap();
        assert_eq!(paths.module_path, entry.guest_exe_path().unwrap());
        assert_eq!(paths.working_dir, "\\Program Files\\Vendor\\App\\bin\\");
        assert_eq!(paths.save_prefix, entry.guest_save_prefix().unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn portable_launch_rejects_paths_outside_extraction_and_invalid_install_dir() {
        let root = tmpdir("invalid-portable-launch");
        fs::create_dir_all(&root).unwrap();
        let mut entry = entry_with_install_dir(None);
        for invalid in [
            "extracted/../escape.exe",
            "/outside/engine.exe",
            "extracted",
        ] {
            entry.executable = invalid.into();
            assert!(entry.guest_launch_paths(&root).is_none(), "{invalid}");
        }
        entry.executable = "extracted/engine.exe".into();
        entry.install_dir = Some("  ".into());
        assert!(entry.guest_launch_paths(&root).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn guest_paths_are_absent_without_an_install_dir() {
        assert!(entry_with_install_dir(None)
            .guest_install_prefix()
            .is_none());
        assert!(entry_with_install_dir(Some("  "))
            .guest_exe_path()
            .is_none());
    }

    #[test]
    fn open_creates_layout() {
        let root = tmpdir("layout");
        let _lib = Library::open(&root).unwrap();
        assert!(root.join("games").is_dir());
        assert!(!root.join("library.json").exists() || root.join("library.json").is_file());
    }

    #[test]
    fn save_and_reload_round_trips() {
        let root = tmpdir("roundtrip");
        let mut lib = Library::open(&root).unwrap();
        lib.config_mut().verbosity = 2;
        lib.config_mut().show_fps = false;
        lib.config_mut().show_cpu_gpu = true;
        lib.save().unwrap();

        let lib2 = Library::open(&root).unwrap();
        assert_eq!(lib2.config().verbosity, 2);
        assert!(!lib2.config().show_fps);
        assert!(lib2.config().show_cpu_gpu);

        lib.config_mut().orientation = "landscape".to_string();
        lib.save().unwrap();
        let lib3 = Library::open(&root).unwrap();
        assert_eq!(lib3.config().orientation, "landscape");
    }

    #[test]
    fn missing_api_logging_stays_enabled_for_legacy_configs() {
        let root = tmpdir("missing_api_log");
        let mut lib = Library::open(&root).unwrap();
        assert!(lib.config().log_unimplemented_apis);
        fs::write(root.join(CONFIG_FILE_NAME), br#"{"schema_version":1}"#).unwrap();
        lib = Library::open(&root).unwrap();
        assert!(lib.config().log_unimplemented_apis);
        fs::write(
            root.join(CONFIG_FILE_NAME),
            br#"{"schema_version":1,"log_unimplemented_apis":false}"#,
        )
        .unwrap();
        assert!(
            Library::open(&root)
                .unwrap()
                .config()
                .log_unimplemented_apis
        );
    }

    #[test]
    fn show_fps_defaults_to_true() {
        // A brand-new library that has never been saved should
        // come back with the FPS overlay enabled.
        let root = tmpdir("showfps_default");
        let lib = Library::open(&root).unwrap();
        assert!(lib.config().show_fps);

        // A pre-existing config.json that pre-dates the show_fps
        // field must also default to enabled when re-opened.
        let root2 = tmpdir("showfps_legacy");
        fs::create_dir_all(&root2).unwrap();
        let legacy_config = serde_json::json!({
            "schema_version": 1,
            "default_cpu_backend": "unicorn",
            "verbosity": 1,
            "last_import_dir": null,
        });
        fs::write(
            root2.join(CONFIG_FILE_NAME),
            serde_json::to_vec_pretty(&legacy_config).unwrap(),
        )
        .unwrap();
        let lib2 = Library::open(&root2).unwrap();
        assert!(lib2.config().show_fps);
        assert!(!lib2.config().show_cpu_gpu);
    }

    #[test]
    fn gpu_settings_survive_native_write_and_library_reopen() {
        let root = tmpdir("gpu_persistence");
        let mut lib = Library::open(&root).unwrap();
        let entry = entry_with_install_dir(Some("\\Program Files\\Spore"));
        let id = entry.id.clone();
        lib.library.games.push(entry);
        lib.save().unwrap();
        for global in [true, false] {
            for game in [Some(true), Some(false), None] {
                for level in [None, Some(0), Some(2), Some(4), Some(8)] {
                    let mut lib = Library::open(&root).unwrap();
                    // Same JSON boundaries as the Android JNI write methods.
                    let mut config = serde_json::to_value(lib.config()).unwrap();
                    config["gpu_renderer"] = serde_json::json!(global);
                    config["anisotropic_filtering"] = serde_json::json!(8);
                    *lib.config_mut() = serde_json::from_value(config).unwrap();
                    lib.save().unwrap();
                    let mut settings =
                        serde_json::to_value(&lib.get(&id).unwrap().settings).unwrap();
                    settings["gpu_renderer"] = serde_json::json!(game);
                    settings["anisotropic_filtering"] = serde_json::json!(level);
                    lib.update_settings(&id, serde_json::from_value(settings).unwrap())
                        .unwrap();
                    let reopened = Library::open(&root).unwrap();
                    assert_eq!(reopened.config().gpu_renderer, global);
                    assert!(serde_json::to_value(reopened.config())
                        .unwrap()
                        .get("anisotropic_filtering")
                        .is_none());
                    assert!(serde_json::to_value(&reopened.get(&id).unwrap().settings)
                        .unwrap()
                        .get("anisotropic_filtering")
                        .is_none());
                    assert!(serde_json::to_value(&reopened.get(&id).unwrap().settings)
                        .unwrap()
                        .get("gpu_renderer")
                        .is_none());
                }
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_pack_moves_to_its_own_slot() {
        let mut entry = entry_with_install_dir(None);
        entry.settings.display_shader = "Blue.PHGFX".into();
        let restored: GameEntry =
            serde_json::from_value(serde_json::to_value(entry).unwrap()).unwrap();
        assert_eq!(restored.settings.graphics_pack, "Blue.PHGFX");
        assert!(restored.settings.display_shader.is_empty());
    }

    #[test]
    fn removing_shader_resets_only_matching_games_and_their_manifests() {
        let root = tempfile::tempdir().unwrap();
        let mut lib = Library::open(root.path()).unwrap();
        for (id, name, gain) in [
            ("first", "A.glslp", 1),
            ("second", "A.glslp", 2),
            ("third", "B.glsl", 3),
        ] {
            let mut entry = entry_with_install_dir(None);
            entry.id = id.into();
            lib.library.games.push(entry);
            lib.save().unwrap();
            let mut settings = lib.get(id).unwrap().settings.clone();
            settings.display_shader = name.into();
            settings.graphics_pack = format!("{id}.phgfx");
            settings
                .shader_parameters
                .insert("TEST".into(), gain.into());
            settings.upscale_filter = "smaa".into();
            lib.update_settings(id, settings).unwrap();
        }
        let mut lib = Library::open(root.path()).unwrap();
        for (id, gain) in [("first", 1), ("second", 2)] {
            let settings = &lib.get(id).unwrap().settings;
            assert_eq!(settings.display_shader, "A.glslp");
            assert_eq!(
                settings.shader_parameters["TEST"],
                serde_json::Number::from(gain)
            );
        }
        lib.clear_display_shader("third.phgfx").unwrap();
        lib.clear_display_shader("A.glslp").unwrap();
        let lib = Library::open(root.path()).unwrap();
        for game in lib.games() {
            let expected = if game.id == "third" { "B.glsl" } else { "" };
            assert_eq!(game.settings.display_shader, expected);
            assert_eq!(game.settings.upscale_filter, "smaa");
            let path = root.path().join(game.relative_dir()).join("game.json");
            let saved: GameEntry = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(saved.settings.display_shader, expected);
            assert_eq!(saved.settings.graphics_pack.is_empty(), game.id == "third");
            assert_eq!(saved.settings.graphics_pack, game.settings.graphics_pack);
            assert_eq!(
                saved.settings.shader_parameters.is_empty(),
                expected.is_empty()
            );
        }
    }

    #[test]
    fn presentation_filter_is_saved_only_for_the_selected_application() {
        let root = tempfile::tempdir().unwrap();
        let mut lib = Library::open(root.path()).unwrap();
        let first = entry_with_install_dir(None);
        let mut second = first.clone();
        second.id = "another-application".into();
        lib.library.games.extend([first.clone(), second.clone()]);
        lib.save().unwrap();
        let config_path = root.path().join(CONFIG_FILE_NAME);
        let mut legacy_config = serde_json::to_value(lib.config()).unwrap();
        legacy_config["upscale_filter"] = serde_json::json!("xbrz");
        let config_bytes = serde_json::to_vec(&legacy_config).unwrap();
        fs::write(&config_path, &config_bytes).unwrap();

        let mut lib = Library::open(root.path()).unwrap();
        let mut settings = lib.get(&first.id).unwrap().settings.clone();
        assert_eq!(settings.upscale_filter, "none");
        settings.upscale_filter = "smaa_soft".into();
        lib.update_settings(&first.id, settings).unwrap();

        let reopened = Library::open(root.path()).unwrap();
        assert_eq!(
            reopened.get(&first.id).unwrap().settings.upscale_filter,
            "smaa_soft"
        );
        assert_eq!(
            reopened.get(&second.id).unwrap().settings.upscale_filter,
            "none"
        );
        let manifest = fs::read(root.path().join(first.relative_dir()).join("game.json")).unwrap();
        let manifest: GameEntry = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(manifest.settings.upscale_filter, "smaa_soft");
        assert_eq!(fs::read(config_path).unwrap(), config_bytes);
    }

    #[test]
    fn rename_game_persists_both_manifests_without_changing_identity() {
        let root = tmpdir("rename");
        let mut lib = Library::open(&root).unwrap();
        let original = entry_with_install_dir(Some("\\Program Files\\Spore"));
        lib.library.games.push(original.clone());
        lib.save().unwrap();
        lib.rename_game(&original.id, "  01 — Spore  ").unwrap();
        let reopened = Library::open(&root).unwrap();
        let game = reopened.get(&original.id).unwrap();
        assert_eq!(game.display_name, "01 — Spore");
        assert_eq!(game.id, original.id);
        assert_eq!(game.executable, original.executable);
        assert_eq!(game.install_dir, original.install_dir);
        let manifest: GameEntry =
            serde_json::from_slice(&fs::read(root.join("games/spore/game.json")).unwrap()).unwrap();
        assert_eq!(manifest.display_name, game.display_name);
        let before = fs::read(root.join("library.json")).unwrap();
        assert!(matches!(
            lib.rename_game(&original.id, "   "),
            Err(LibraryError::InvalidName)
        ));
        assert!(matches!(
            lib.rename_game("missing", "Name"),
            Err(LibraryError::NotFound(_))
        ));
        assert_eq!(fs::read(root.join("library.json")).unwrap(), before);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn sanitize_id_strips_garbage() {
        assert_eq!(sanitize_id(Some("JumpyBall PPC")), "jumpyball_ppc");
        assert_eq!(sanitize_id(Some("../../etc/passwd")), "etcpasswd");
        assert_eq!(sanitize_id(Some("")), "game");
        assert_eq!(sanitize_id(None), "game");
    }

    #[test]
    fn pretty_id_titlecases_words() {
        assert_eq!(pretty_id("jumpy_ball"), "Jumpy Ball");
        assert_eq!(pretty_id("foo-bar.baz"), "Foo Bar Baz");
    }

    #[test]
    fn installed_subdirectory_uses_parent_overlay_and_keeps_external_aliases() {
        let root = tmpdir("cab-subdirectory");
        fs::create_dir_all(root.join("games/app/extracted/db")).unwrap();
        let data = serde_json::json!({"schema_version":1,"games":[{
            "id":"app","display_name":"Example","provider":null,
            "executable":"extracted/App.exe","source_cab":"sample.cab","imported_at":0,
            "install_dir":r"\Program Files\App\",
            "install_dirs":[r"\Program Files\App\db\",r"\Windows\",r"\Program Files\App\flat\"]
        }]});
        fs::write(
            root.join("library.json"),
            serde_json::to_vec(&data).unwrap(),
        )
        .unwrap();
        let lib = Library::open(&root).unwrap();
        let game = lib.get("app").unwrap();
        let mounts = game.install_mounts(&root);
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].0, r"\Windows\");
        assert_eq!(mounts[1].0, r"\Program Files\App\flat\");
        assert_eq!(
            game.application_data_mounts(&root),
            [(
                r"\Windows\Start Menu\Programs\".to_owned(),
                game.save_dir(&root).join("programs")
            )]
        );
    }

    #[test]
    fn legacy_cab_parent_step_repairs_mounts_only_inside_the_installation() {
        let root = tmpdir("cab-parent");
        fs::create_dir_all(root.join("games/legacy")).unwrap();
        let data = serde_json::json!({"schema_version":1,"games":[{
            "id":"legacy","display_name":"Example","provider":null,
            "executable":"extracted/App.exe","source_cab":"sample.cab","imported_at":0,
            "install_dir":r"\Program Files\App\..\Vendor\App\",
            "install_dirs":[r"\Program Files\App\..\Vendor\App\Data\",r"\Windows\Start Menu\"]
        }]});
        fs::write(
            root.join("library.json"),
            serde_json::to_vec(&data).unwrap(),
        )
        .unwrap();
        for _ in 0..2 {
            let lib = Library::open(&root).unwrap();
            let game = lib.get("legacy").unwrap();
            assert_eq!(
                game.install_dir.as_deref(),
                Some(r"\Program Files\Vendor\App\")
            );
            assert_eq!(
                game.install_dirs,
                [r"\Program Files\Vendor\App\Data\", r"\Windows\Start Menu\"]
            );
        }
    }

    #[test]
    fn legacy_stub_entries_are_migrated_to_unicorn() {
        let root = tmpdir("migrate");
        fs::create_dir_all(root.join("games").join("legacy")).unwrap();
        // Pre-#8 game.json shape: backend = stub, max_slices = 1024.
        let legacy_json = serde_json::json!({
            "id": "legacy",
            "display_name": "Legacy Game",
            "provider": null,
            "executable": "extracted/LEGACY.exe",
            "source_cab": "legacy.cab",
            "imported_at": 0,
            "settings": {
                "cpu_backend": "stub",
                "max_slices": 1024,
                "instructions_per_slice": 1_000_000,
                "halt_on_unimplemented": false,
            },
        });
        fs::write(
            root.join("games").join("legacy").join("game.json"),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .unwrap();
        let library_file = serde_json::json!({
            "schema_version": 1,
            "games": [legacy_json],
        });
        fs::write(
            root.join("library.json"),
            serde_json::to_vec_pretty(&library_file).unwrap(),
        )
        .unwrap();
        // Legacy global config that defaults new games to Stub.
        let legacy_config = serde_json::json!({
            "schema_version": 1,
            "default_cpu_backend": "stub",
            "verbosity": 1,
            "last_import_dir": null,
        });
        fs::write(
            root.join(CONFIG_FILE_NAME),
            serde_json::to_vec_pretty(&legacy_config).unwrap(),
        )
        .unwrap();

        let lib = Library::open(&root).unwrap();
        let game = lib.get("legacy").unwrap();
        assert_eq!(game.settings.cpu_backend, CpuBackendPref::Unicorn);
        assert_eq!(game.settings.max_slices, default_max_slices());
        assert_eq!(lib.config().default_cpu_backend, CpuBackendPref::Unicorn);

        // The migration must also be persisted to disk so the next
        // open() doesn't have to redo the work.
        let lib2 = Library::open(&root).unwrap();
        let game2 = lib2.get("legacy").unwrap();
        assert_eq!(game2.settings.cpu_backend, CpuBackendPref::Unicorn);
        assert_eq!(game2.settings.max_slices, default_max_slices());
    }

    #[test]
    fn unlimited_shell_profile_survives_backend_migration_and_reopen() {
        let root = tempfile::tempdir().unwrap();
        let manifest = serde_json::json!({
            "platform": "gizmondo_shell", "id": "gtshell", "display_name": "GTShell",
            "executable": "extracted/Flash Disk2/GTShell.exe", "source_cab": "gtshell.zip",
            "settings": {"cpu_backend": "stub", "max_slices": 0, "storage_card_dir": "cards/sd-card"}
        });
        fs::create_dir_all(root.path().join("apps/gtshell")).unwrap();
        fs::write(
            root.path().join("apps/gtshell/game.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(
            root.path().join("library.json"),
            serde_json::to_vec(&serde_json::json!({"schema_version": 1, "games": [manifest]}))
                .unwrap(),
        )
        .unwrap();
        for _ in 0..2 {
            let library = Library::open(root.path()).unwrap();
            let game = library.get("gtshell").unwrap();
            assert_eq!(game.settings.cpu_backend, CpuBackendPref::Unicorn);
            assert_eq!(game.settings.max_slices, 0);
            assert_eq!(
                game.gizmondo_storage_card_root(root.path()),
                root.path().join("cards/sd-card")
            );
        }
    }

    /// Write a PE that is just enough header for [`sniff_pe`]: an `MZ`
    /// stub whose `e_lfanew` points at a COFF header carrying `machine`
    /// and `characteristics`. No sections, no optional header — the
    /// importer's accept/reject decision is made entirely from these
    /// two fields.
    pub(super) fn write_stub_pe(path: &Path, machine: u16, characteristics: u16) {
        let mut buf = vec![0u8; 0x40];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        let mut coff = vec![0u8; 24];
        coff[0..4].copy_from_slice(b"PE\0\0");
        coff[4..6].copy_from_slice(&machine.to_le_bytes());
        coff[22..24].copy_from_slice(&characteristics.to_le_bytes());
        buf.extend_from_slice(&coff);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, &buf).unwrap();
    }

    #[test]
    fn wrapped_launcher_card_root_preserves_shared_card_layout_and_split_titles() {
        let root = tempfile::tempdir().unwrap();
        let mut game: GameEntry = serde_json::from_value(serde_json::json!({
            "id":"card", "display_name":"Demo Card", "source_cab":"card.zip",
            "executable":"extracted/14 - Complete Set of Games/autorun.exe", "imported_at":0
        }))
        .unwrap();
        let card = game
            .executable_path(root.path())
            .parent()
            .unwrap()
            .to_path_buf();
        fs::create_dir_all(card.join("GZGA900016")).unwrap();
        fs::write(card.join("MULTIBOOT.HOG"), b"WART3.00").unwrap();
        assert_eq!(game.gizmondo_card_root(root.path()), card);
        assert!(game
            .gizmondo_card_root(root.path())
            .join("GZGA900016")
            .is_dir());
        fs::remove_file(card.join("MULTIBOOT.HOG")).unwrap();
        assert_eq!(
            game.gizmondo_card_root(root.path()),
            game.extracted_dir(root.path())
        );
        fs::write(card.join("multiboot.hog"), b"WART3.00").unwrap();
        game.source_cab = "demo-card:card.zip".into();
        assert_eq!(
            game.gizmondo_card_root(root.path()),
            game.extracted_dir(root.path())
        );
        game.source_cab = "flat.zip".into();
        game.executable = "extracted/autorun.exe".into();
        fs::write(
            game.extracted_dir(root.path()).join("multiboot.hog"),
            b"WART3.00",
        )
        .unwrap();
        assert_eq!(
            game.gizmondo_card_root(root.path()),
            game.extracted_dir(root.path())
        );
    }

    fn write_test_cab(cabinet: &Path, members: &[(&str, &[u8])]) {
        use std::io::Write;
        let mut builder = cab::CabinetBuilder::new();
        let folder = builder.add_folder(cab::CompressionType::None);
        for (name, _) in members {
            folder.add_file(*name);
        }
        let mut writer = builder.build(fs::File::create(cabinet).unwrap()).unwrap();
        for (_, bytes) in members {
            writer
                .next_file()
                .unwrap()
                .unwrap()
                .write_all(bytes)
                .unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn installer_identity_follows_the_application_across_updates() {
        let root = tempfile::tempdir().unwrap();
        let mut library = Library::open(root.path()).unwrap();
        let setup = root.path().join("Setup.exe");
        let stub = root.path().join("game.exe");
        write_stub_pe(&stub, pocket_pe::machine::ARM, 0x0102);
        let exe = fs::read(stub).unwrap();
        let package = |name: &str, data: &[u8]| {
            let xml = format!(
                r#"<wap-provisioningdoc>
<parm name="AppName" value="{name}" />
<parm name="InstallDir" value="%CE1%\Games" />
</wap-provisioningdoc>"#
            );
            write_test_cab(
                &setup,
                &[
                    ("_setup.xml", xml.as_bytes()),
                    ("game.exe", &exe),
                    ("data.bin", data),
                ],
            );
        };
        let mut ids = Vec::new();
        for name in ["Race!", "Race?"] {
            package(name, b"one");
            let pending = library.prepare_import(&setup).unwrap();
            assert!(pending.updates().is_empty());
            let entry = library
                .apply_prepared_import(pending, false)
                .unwrap()
                .remove(0);
            let saves = entry.save_dir(root.path());
            fs::create_dir_all(&saves).unwrap();
            fs::write(saves.join("progress"), name).unwrap();
            ids.push(entry.id);
        }
        assert_ne!(ids[0], ids[1]);
        package("Race!", b"two");
        let renamed = root.path().join("new.cab");
        fs::rename(&setup, &renamed).unwrap();
        let pending = library.prepare_import(renamed).unwrap();
        assert_eq!(pending.updates().len(), 1);
        assert_eq!(pending.updates()[0].id, ids[0]);
        library.apply_prepared_import(pending, true).unwrap();
        assert_eq!(library.games().len(), 2);
        for entry in library.games() {
            assert_eq!(
                fs::read_to_string(entry.save_dir(root.path()).join("progress")).unwrap(),
                entry.display_name
            );
        }
    }

    #[test]
    fn cabinet_identity_separates_publishers_directories_and_anonymous_payloads() {
        let id = |provider, dir, bytes: &[u8]| {
            cabinet_id(Some("Tool"), Some(provider), Some(dir), bytes)
        };
        assert_eq!(id("A", "Dir", b"v1"), id("a", r"dir\", b"v2"));
        assert_ne!(id("A", "Dir", b""), id("B", "Dir", b""));
        assert_ne!(id("A", "One", b""), id("A", "Two", b""));
        assert_ne!(
            cabinet_id(None, None, None, b"a"),
            cabinet_id(None, None, None, b"b")
        );
    }

    #[test]
    fn failed_resource_cab_does_not_publish_an_update() {
        let root = tempfile::tempdir().unwrap();
        let library_root = root.path().join("library");
        let mut library = Library::open(&library_root).unwrap();
        let cabinet = root.path().join("game.cab");
        let stub = root.path().join("stub.exe");
        write_stub_pe(&stub, pocket_pe::machine::ARM, 0x0102);
        let mut bytes = fs::read(&stub).unwrap();
        write_test_cab(&cabinet, &[("game.exe", &bytes)]);
        let installed = library.import_cab(&cabinet).unwrap().clone();
        let executable = installed.executable_path(&library_root);
        let original = fs::read(&executable).unwrap();
        let saves = installed.save_dir(&library_root);
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("progress.dat"), b"keep").unwrap();
        let catalogue = library_root.join("library.json");
        let previous = fs::read(&catalogue).unwrap();
        bytes.extend_from_slice(b"update");
        write_test_cab(&cabinet, &[("game.exe", &bytes)]);
        fs::write(root.path().join("game-res.cab"), b"broken").unwrap();
        let err = library.import_cab(&cabinet).unwrap_err();
        assert!(err.to_string().contains("game-res.cab"), "{err}");
        assert_eq!(fs::read(catalogue).unwrap(), previous);
        assert_eq!(fs::read(executable).unwrap(), original);
        assert_eq!(fs::read(saves.join("progress.dat")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(library_root.join("games")).unwrap().count(), 1);
    }

    #[test]
    fn legacy_copy_errors_include_the_destination_and_keep_existing_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = root.join("asset.001");
        let files = [pocket_cab::CabFile {
            short_name: "asset.001".into(),
            extracted_path: source.clone(),
            size: 3,
        }];
        let header = pocket_cab::WinCeInstallHeader {
            files: vec![pocket_cab::WinCeInstallFile {
                file_id: 1,
                source: ".001".into(),
                destination: r"media\data.bin".into(),
            }],
            ..Default::default()
        };
        let install = || super::materialise_legacy_install_files(root, &files, Some(&header));
        fs::write(root.join("media"), b"block").unwrap();
        assert!(install().unwrap_err().to_string().contains("data.bin"));
        assert_eq!(fs::read(root.join("media")).unwrap(), b"block");
        fs::remove_file(root.join("media")).unwrap();
        fs::create_dir(root.join("media")).unwrap();
        let target = root.join("media/data.bin");
        fs::write(&target, b"old").unwrap();
        assert!(
            matches!(install(), Err(pocket_cab::CabError::Install {source,..}) if source.kind() == std::io::ErrorKind::NotFound)
        );
        assert_eq!(fs::read(&target).unwrap(), b"old");
        fs::write(source, b"new").unwrap();
        install().unwrap();
        assert_eq!(fs::read(target).unwrap(), b"new");
    }

    #[test]
    fn cab_collision_preserves_an_existing_installation() {
        let root = tempfile::tempdir().unwrap();
        let library_root = root.path().join("library");
        let mut library = Library::open(&library_root).unwrap();
        let cabinet = root.path().join("game.cab");
        let stub = root.path().join("stub.exe");
        write_stub_pe(&stub, pocket_pe::machine::ARM, 0x0102);
        let executable_bytes = fs::read(&stub).unwrap();

        write_test_cab(&cabinet, &[("game.exe", &executable_bytes)]);
        let installed = library.import_cab(&cabinet).unwrap().clone();
        let executable = installed.executable_path(&library_root);
        let saves = installed.save_dir(&library_root);
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("progress.dat"), b"saved game").unwrap();
        let catalogue = library_root.join("library.json");
        let previous_catalogue = fs::read(&catalogue).unwrap();

        write_test_cab(
            &cabinet,
            &[(r"tiles\day.bmp", b"first"), ("tiles_day.bmp", b"second")],
        );
        let error = library.import_cab(&cabinet).unwrap_err().to_string();
        assert!(error.contains("collide at destination"), "{error}");
        assert_eq!(library.games().len(), 1);
        assert_eq!(fs::read(&executable).unwrap(), executable_bytes);
        assert_eq!(fs::read(saves.join("progress.dat")).unwrap(), b"saved game");
        assert_eq!(fs::read(&catalogue).unwrap(), previous_catalogue);
        assert_eq!(fs::read_dir(library_root.join("games")).unwrap().count(), 1);
    }

    #[test]
    fn installshield_bundle_with_support_files_uses_cabinet_import() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        for valid in [false, true] {
            let path = root
                .path()
                .join(if valid { "real.zip" } else { "names-only.zip" });
            let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            for (name, bytes) in [
                ("wrapper/DATA.TAG", b"support".as_slice()),
                ("wrapper/_Setup.dll", b"support".as_slice()),
                (
                    "wrapper/data1.hdr",
                    if valid {
                        b"ISc(".as_slice()
                    } else {
                        b"fake".as_slice()
                    },
                ),
                ("wrapper/data1.cab", b"ISc(".as_slice()),
            ] {
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
            assert_eq!(is_desktop_cab_bundle(&path).unwrap(), valid);
        }
    }

    #[test]
    fn demo_card_zip_keeps_launcher_over_larger_games_and_nested_cabs() {
        use std::io::Write;
        for wrapper in [""] {
            let root = tmpdir("demo_card_zip");
            fs::create_dir_all(&root).unwrap();
            let launcher = root.join("fixture.exe");
            write_pe_importing(&launcher, &[]);
            let bytes = fs::read(&launcher).unwrap();
            let mut larger = bytes.clone();
            larger.resize(bytes.len() + 4096, 0);
            let archive_path = root.join("Demo.zip");
            let mut archive = zip::ZipWriter::new(fs::File::create(&archive_path).unwrap());
            for (name, data) in [
                ("GZGA200024/autorun.exe", larger.as_slice()),
                ("GZGA200024/helper.cab", b"not a cabinet".as_slice()),
                ("MuLtIbOoT.HoG", b"WART3.00".as_slice()),
                ("AuToRuN.ExE", bytes.as_slice()),
            ] {
                archive
                    .start_file(
                        format!("{wrapper}{name}"),
                        zip::write::SimpleFileOptions::default(),
                    )
                    .unwrap();
                archive.write_all(data).unwrap();
            }
            archive.finish().unwrap();
            let library_root = root.join("library");
            let mut library = Library::open(&library_root).unwrap();
            let entry = library.import_zip(&archive_path).unwrap().clone();
            assert_eq!(
                entry.executable,
                PathBuf::from(format!("extracted/{wrapper}AuToRuN.ExE"))
            );
            assert!(entry.executable_path(&library_root).is_file());
            assert_eq!(entry.display_name, "Demo Card");
            let reopened = Library::open(&library_root).unwrap();
            assert_eq!(reopened.library.games[0].executable, entry.executable);
            assert_eq!(reopened.library.games[0].display_name, "Demo Card");
            let manifest: GameEntry = serde_json::from_slice(
                &fs::read(library_root.join("games").join(&entry.id).join("game.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(manifest.executable, entry.executable);
            assert_eq!(manifest.display_name, "Demo Card");
            assert!(library_root
                .join("games")
                .join(&entry.id)
                .join(format!("extracted/{wrapper}GZGA200024/helper.cab"))
                .is_file());
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn gzap_artwork_handles_bootstrap_and_nested_executable_without_borrowing() {
        let root = tmpdir("gzap_artwork");
        let extracted = root.join("extracted");
        let card = extracted.join("GZAP200001");
        fs::create_dir_all(card.join("bin")).unwrap();
        let bitmap = card.join("CoPilot.bmp");
        image::RgbImage::from_pixel(4, 2, image::Rgb([10, 20, 30]))
            .save_with_format(&bitmap, image::ImageFormat::Bmp)
            .unwrap();
        for exe in [extracted.join("CoPilot.exe"), card.join("bin/CoPilot.exe")] {
            assert_eq!(
                cartridge_artwork(&root, &exe),
                Some(PathBuf::from("cartridge.png"))
            );
            let image = image::open(root.join("cartridge.png")).unwrap();
            assert_eq!((image.width(), image.height()), (4, 2));
        }
        // Multiple application cards are ambiguous for a root bootstrap.
        fs::create_dir_all(extracted.join("GZAP200006")).unwrap();
        assert_eq!(
            cartridge_artwork(&root, &extracted.join("CoPilot.exe")),
            None
        );
        assert_eq!(
            gizmondo_titles::lookup("GZAP200001"),
            Some("Gizmondo Navigator (UK)")
        );
        assert_eq!(
            gizmondo_titles::lookup("GZAP200006"),
            Some("Gizmondo Navigator USA West")
        );
        assert!(is_gizmondo_title_id("GZAP200001"));
        fs::remove_dir_all(root).unwrap();
    }

    fn seed_installed_entry(library: &mut Library, mut entry: GameEntry) -> GameEntry {
        Library::configure_direct_import(&mut entry, library.root());
        let manifest = library.root.join(entry.relative_dir()).join("game.json");
        write_json(&manifest, &entry).unwrap();
        library.library.games.push(entry.clone());
        library.save().unwrap();
        entry
    }

    #[test]
    fn real_cartridge_bmp_supplies_artwork_without_changing_name() {
        let root = tmpdir("cartridge_bmp");
        let card = root.join("games/test/extracted/GZGA200001");
        fs::create_dir_all(&card).unwrap();
        fs::write(card.join("GZGA200001"), b"marker").unwrap();
        let exe = card.join("autorun.exe");
        write_pe_importing(&exe, &[]);
        image::RgbImage::from_pixel(4, 4, image::Rgb([10, 20, 30]))
            .save_with_format(card.join("My Game.bmp"), image::ImageFormat::Bmp)
            .unwrap();
        assert_eq!(
            cartridge_artwork(&root, &exe),
            Some(PathBuf::from("cartridge.png"))
        );
        assert!(root.join("cartridge.png").is_file());
        let mut library = Library::open(&root).unwrap();
        let game: GameEntry = serde_json::from_value(serde_json::json!({
            "id": "test", "display_name": "Import fallback", "source_cab": "game.zip",
            "executable": "extracted/GZGA200001/autorun.exe", "imported_at": 0
        }))
        .unwrap();
        let entry = seed_installed_entry(&mut library, game);
        assert_eq!(entry.display_name, "Import fallback");
        assert_eq!(entry.icon, Some(PathBuf::from("cartridge.png")));
        // ZIP fallback must not borrow a title from any resource filename either.
        use std::io::Write;
        let archive_path = root.join("Archive_Name.zip");
        let mut archive = zip::ZipWriter::new(fs::File::create(&archive_path).unwrap());
        for (name, data) in [
            ("GZGA200001/autorun.exe", fs::read(&exe).unwrap()),
            (
                "GZGA200001/My Game.bmp",
                fs::read(card.join("My Game.bmp")).unwrap(),
            ),
            ("GZGA200001/GZGA200001", b"marker".to_vec()),
        ] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(&data).unwrap();
        }
        archive.finish().unwrap();
        let entry = library.import_zip(&archive_path).unwrap();
        assert_eq!(entry.display_name, "GZGA200001");
        assert_eq!(entry.icon, Some(PathBuf::from("cartridge.png")));
        fs::write(card.join("My Game.bmp"), b"bad bitmap").unwrap();
        assert!(cartridge_artwork(&root, &exe).is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn gzga_zip_collection_imports_all_titles_without_launcher_or_markers() {
        use std::io::Write;
        for wrapper in ["", "Wrapper/Nested/"] {
            let root = tmpdir("gzga_collection");
            fs::create_dir_all(&root).unwrap();
            let fixture = root.join("fixture.exe");
            write_pe_importing(&fixture, &[]);
            let pe = fs::read(fixture).unwrap();
            let archive_path = root.join("Collection.zip");
            let mut archive = zip::ZipWriter::new(fs::File::create(&archive_path).unwrap());
            for (name, data) in [
                ("common/data.bin", b"shared".as_slice()),
                ("Movies/trailer.wmv", b"external movie".as_slice()),
                ("GZGA900013/Movies/own.wmv", b"game movie".as_slice()),
                ("GZGA900013/autorun.exe", pe.as_slice()),
                ("GZGA900013/helper.cab", b"not an installer".as_slice()),
                ("GZGA900013/multiboot.hog", b"WART3.00".as_slice()),
                ("gzga900049/bin/game.exe", pe.as_slice()),
                ("GZGA900018/autorun.exe", pe.as_slice()),
                ("GZGA900018/GZGA200018", b"serial".as_slice()),
                ("GZGA200018/autorun.exe", pe.as_slice()),
                ("gzga900049/data.bin", b"game2".as_slice()),
            ] {
                archive
                    .start_file(
                        format!("{wrapper}{name}"),
                        zip::write::SimpleFileOptions::default(),
                    )
                    .unwrap();
                archive.write_all(data).unwrap();
            }
            archive.finish().unwrap();
            let mut lib = Library::open(root.join("library")).unwrap();
            let entries = lib.import_zip_entries(&archive_path).unwrap();
            assert_eq!(entries.len(), 4);
            assert_eq!(lib.games().len(), 4);
            assert!(lib.get("collection").is_none());
            let names: Vec<_> = entries.iter().map(|e| e.display_name.as_str()).collect();
            assert!(names.contains(&"Richard Burns Rally (april 2005)"));
            assert!(names.contains(&"Hit & Myth (may 2005)"));
            let standard = lib.get("GZGA200018").unwrap();
            let variant = lib.get("GZGA900018").unwrap();
            assert_eq!(standard.display_name, "Johnny Whatever");
            assert_eq!(variant.display_name, "Johnny Whatever (august 2005)");
            assert_ne!(standard.save_dir(lib.root()), variant.save_dir(lib.root()));
            assert_ne!(
                standard.gizmondo_flash_dir(lib.root()),
                variant.gizmondo_flash_dir(lib.root())
            );
            let save = Path::new("MyGames/GZGA200018 JohnnyWhatever/Save/data.sav");
            for game in [standard, variant] {
                let path = game.gizmondo_flash_dir(lib.root()).join(save);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, game.id.as_bytes()).unwrap();
            }
            for game in [standard, variant] {
                assert_eq!(
                    fs::read(game.gizmondo_flash_dir(lib.root()).join(save)).unwrap(),
                    game.id.as_bytes()
                );
            }
            assert!(variant
                .install_mounts(lib.root())
                .iter()
                .any(|(p, _)| p == "\\SD Card\\GZGA200018\\"));
            for entry in &entries {
                assert!(is_gizmondo_game(entry, lib.root()));
                assert!(!lib.is_demo_card(&entry.id));
                assert!(entry.executable_path(lib.root()).is_file());
                let extracted = entry.extracted_dir(lib.root());
                assert!(!extracted.join("common").exists());
                assert!(!extracted.join("Movies/trailer.wmv").exists());
                if entry.id == "GZGA900013" {
                    assert_eq!(
                        fs::read(extracted.join("Movies/own.wmv")).unwrap(),
                        b"game movie"
                    );
                }
                let own = game_gizmondo_title_id(entry, lib.root()).unwrap();
                let other = if own == "GZGA900013" {
                    "gzga900049"
                } else {
                    "GZGA900013"
                };
                assert!(!extracted.join(other).exists());
                assert!(!extracted.join("Wrapper").exists());
                assert!(!extracted.join(&own).exists());
                assert_eq!(entry.id, own);
                assert_eq!(
                    extracted,
                    lib.root().join("games").join(&own).join("extracted")
                );
            }
            lib.remove(&entries[0].id).unwrap();
            assert!(entries[1].executable_path(lib.root()).is_file());
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn gzga_collection_imports_games_with_unpaired_root_controls_or_foreign_exes() {
        use std::io::Write;
        for extra in ["autorun.exe", "MULTIBOOT.HOG", "Other/game.exe"] {
            let root = tmpdir("gzga_not_collection");
            fs::create_dir_all(&root).unwrap();
            let fixture = root.join("fixture.exe");
            write_pe_importing(&fixture, &[]);
            let pe = fs::read(fixture).unwrap();
            let archive_path = root.join("Mixed.zip");
            let mut archive = zip::ZipWriter::new(fs::File::create(&archive_path).unwrap());
            for name in ["GZGA900013/autorun.exe", "GZGA900049/autorun.exe", extra] {
                archive
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                archive.write_all(&pe).unwrap();
            }
            archive.finish().unwrap();
            let mut lib = Library::open(root.join("library")).unwrap();
            assert_eq!(lib.import_zip_entries(&archive_path).unwrap().len(), 2);
            assert_eq!(lib.games().len(), 2);
            let _ = fs::remove_dir_all(root);
        }
    }

    fn update_fixture(root: &Path, payload: &[u8]) -> PathBuf {
        update_fixture_with_id(root, payload, "GZGA200016")
    }

    fn update_fixture_with_id(root: &Path, payload: &[u8], id: &str) -> PathBuf {
        use std::io::Write;
        let exe = root.join("fixture.exe");
        write_pe_importing(&exe, &[]);
        let pe = fs::read(exe).unwrap();
        let zip = root.join("update.zip");
        let mut archive = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        for (name, bytes) in [
            (format!("{id}/autorun.exe"), pe.as_slice()),
            (format!("{id}/data.bin"), payload),
        ] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap();
        zip
    }

    #[test]
    fn alternative_flash_survives_confirmed_reimport() {
        let root = tmpdir("alternative_flash_update");
        fs::create_dir_all(&root).unwrap();
        let mut lib = Library::open(root.join("library")).unwrap();
        let archive = update_fixture_with_id(&root, b"old", "GZGA800015");
        let game = lib.import_zip(&archive).unwrap().clone();
        let config = game
            .gizmondo_flash_dir(lib.root())
            .join("mygames/gzga200015 colors/config.cfg");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, b"compatible E3 config").unwrap();
        let archive = update_fixture_with_id(&root, b"new", "GZGA800015");
        let pending = lib.prepare_import(&archive).unwrap();
        let updated = lib.apply_prepared_import(pending, true).unwrap();
        assert_eq!(
            updated[0].gizmondo_flash_dir(lib.root()),
            game.gizmondo_flash_dir(lib.root())
        );
        assert_eq!(fs::read(config).unwrap(), b"compatible E3 config");
        assert_eq!(
            fs::read(game.extracted_dir(lib.root()).join("data.bin")).unwrap(),
            b"new"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepared_update_requires_confirmation_and_preserves_latest_names_settings_and_saves() {
        let root = tmpdir("prepared_update");
        fs::create_dir_all(&root).unwrap();
        let mut lib = Library::open(root.join("library")).unwrap();
        let old = update_fixture(&root, b"old");
        let game = lib.import_zip(&old).unwrap().clone();
        let save = game.save_dir(lib.root()).join("nested/progress.dat");
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, b"progress").unwrap();
        let flash = lib.root().join("flash/other-game.sav");
        fs::create_dir_all(flash.parent().unwrap()).unwrap();
        fs::write(&flash, b"other save").unwrap();
        let new = update_fixture(&root, b"new");
        let pending = lib.prepare_import(&new).unwrap();
        assert_eq!(pending.updates().len(), 1);
        assert_eq!(
            fs::read(game.extracted_dir(lib.root()).join("data.bin")).unwrap(),
            b"old"
        );
        drop(pending);
        assert_eq!(fs::read(&save).unwrap(), b"progress");
        let pending = lib.prepare_import(&new).unwrap();
        assert!(lib.apply_prepared_import(pending, false).is_err());
        assert_eq!(
            fs::read(game.extracted_dir(lib.root()).join("data.bin")).unwrap(),
            b"old"
        );
        let pending = lib.prepare_import(&new).unwrap();
        lib.rename_game(&game.id, "My Chicane").unwrap();
        lib.get_mut(&game.id).unwrap().settings.rotation = RotationPref::Cw90;
        lib.save().unwrap();
        let updated = lib.apply_prepared_import(pending, true).unwrap();
        assert_eq!(updated[0].display_name, "My Chicane");
        assert_eq!(updated[0].settings.rotation, RotationPref::Cw90);
        assert_eq!(
            fs::read(game.extracted_dir(lib.root()).join("data.bin")).unwrap(),
            b"new"
        );
        assert_eq!(fs::read(save).unwrap(), b"progress");
        assert_eq!(fs::read(flash).unwrap(), b"other save");
        assert_eq!(lib.games().len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn prepared_new_import_refuses_an_unconfirmed_intervening_install() {
        let root = tmpdir("prepared_race");
        fs::create_dir_all(&root).unwrap();
        let mut lib = Library::open(root.join("library")).unwrap();
        let archive = update_fixture(&root, b"data");
        let pending = lib.prepare_import(&archive).unwrap();
        assert!(pending.updates().is_empty());
        let game = lib.import_zip(&archive).unwrap().clone();
        fs::write(
            game.extracted_dir(lib.root()).join("data.bin"),
            b"changed by another import",
        )
        .unwrap();
        assert!(lib.apply_prepared_import(pending, true).is_err());
        assert_eq!(
            fs::read(game.extracted_dir(lib.root()).join("data.bin")).unwrap(),
            b"changed by another import"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn prepared_collection_updates_only_existing_game_and_imports_new_game() {
        use std::io::Write;
        let root = tmpdir("prepared_collection");
        fs::create_dir_all(&root).unwrap();
        let mut lib = Library::open(root.join("library")).unwrap();
        let old = update_fixture(&root, b"old");
        let old_game = lib.import_zip(&old).unwrap().clone();
        let save = old_game.save_dir(lib.root()).join("save.dat");
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, b"saved progress").unwrap();
        let pe = fs::read(root.join("fixture.exe")).unwrap();
        let archive_path = root.join("collection.zip");
        let mut archive = zip::ZipWriter::new(fs::File::create(&archive_path).unwrap());
        for (name, bytes) in [
            ("GZGA200016/autorun.exe", pe.as_slice()),
            ("GZGA200016/data.bin", b"new".as_slice()),
            ("GZGA200015/autorun.exe", pe.as_slice()),
            ("GZGA200015/data.bin", b"colors".as_slice()),
            ("Movies/trailer.wmv", b"external".as_slice()),
        ] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap();
        let pending = lib.prepare_import(&archive_path).unwrap();
        assert_eq!(pending.entries().len(), 2);
        assert_eq!(pending.updates().len(), 1);
        assert_eq!(pending.updates()[0].id, old_game.id);
        lib.apply_prepared_import(pending, true).unwrap();
        assert_eq!(lib.games().len(), 2);
        assert_eq!(fs::read(&save).unwrap(), b"saved progress");
        assert_eq!(
            fs::read(old_game.extracted_dir(lib.root()).join("data.bin")).unwrap(),
            b"new"
        );
        for game in lib.games() {
            assert!(!game.extracted_dir(lib.root()).join("Movies").exists());
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn prepared_update_rolls_back_when_catalog_publish_fails() {
        let root = tmpdir("prepared_update_rollback");
        fs::create_dir_all(&root).unwrap();
        let mut lib = Library::open(root.join("library")).unwrap();
        let old = update_fixture(&root, b"old");
        let game = lib.import_zip(&old).unwrap().clone();
        let save = game.save_dir(lib.root()).join("progress.dat");
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, b"progress").unwrap();
        let new = update_fixture(&root, b"new");
        let pending = lib.prepare_import(&new).unwrap();
        fs::remove_file(lib.root().join("library.json")).unwrap();
        fs::create_dir(lib.root().join("library.json")).unwrap();
        assert!(lib.apply_prepared_import(pending, true).is_err());
        assert_eq!(
            fs::read(game.extracted_dir(lib.root()).join("data.bin")).unwrap(),
            b"old"
        );
        assert_eq!(fs::read(save).unwrap(), b"progress");
        assert_eq!(lib.games().len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn hardware_diag_imports_one_executable_with_private_fixture_assets() {
        use std::io::Write;
        let root = tmpdir("hardware_diag");
        fs::create_dir_all(&root).unwrap();
        let fixture = root.join("fixture.exe");
        write_pe_importing(&fixture, &[]);
        let pe = fs::read(fixture).unwrap();
        let path = root.join("HARDWARE-DIAG.zip");
        let mut archive = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (name, bytes) in [
            ("GZHD999989/AUTORUN.EXE", pe.as_slice()),
            ("GZHD999989/GZHD999989", b"mark".as_slice()),
            ("GZHD999989/ram/ramprobe.dll", pe.as_slice()),
            (
                "GZHD999989/ram/badproc.bin",
                b"invalid PE fixture".as_slice(),
            ),
            ("GZHD999989/vfs/asset.bin", b"VFS fixture".as_slice()),
        ] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap();
        let mut lib = Library::open(root.join("library")).unwrap();
        let entry = lib.import_zip(&path).unwrap().clone();
        assert_eq!(lib.games().len(), 1);
        assert_eq!(entry.display_name, "HARDWARE DIAG");
        assert_eq!(
            entry.executable,
            PathBuf::from("extracted/GZHD999989/AUTORUN.EXE")
        );
        assert!(entry
            .extracted_dir(lib.root())
            .join("GZHD999989/ram/ramprobe.dll")
            .is_file());
        assert!(is_gizmondo_game(&entry, lib.root()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn single_directory_unwrapping_preserves_sdk_card_boundaries() {
        use std::io::Write;
        let root = tmpdir("sdk_boundary");
        fs::create_dir_all(&root).unwrap();
        let fixture = root.join("fixture.exe");
        write_pe_importing(&fixture, &[]);
        let pe = fs::read(fixture).unwrap();
        let path = root.join("diagnostic.zip");
        let mut archive = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (name, bytes) in [
            ("Wrapper/GZVT999998/AUTORUN.EXE", pe.as_slice()),
            ("Wrapper/GZVT999998/GZVT999998", b"mark".as_slice()),
        ] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap();
        let mut lib = Library::open(root.join("library")).unwrap();
        let entry = lib.import_zip(&path).unwrap().clone();
        assert_eq!(
            entry.executable,
            PathBuf::from("extracted/GZVT999998/AUTORUN.EXE")
        );
        assert!(entry
            .extracted_dir(lib.root())
            .join("GZVT999998/GZVT999998")
            .is_file());
        assert!(!entry.extracted_dir(lib.root()).join("Wrapper").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn serial_mount_alias_preserves_real_directories_and_flattened_files() {
        let root = tmpdir("serial_mount");
        let mut game = entry_with_install_dir(None);
        game.id = "GZGA200099".into();
        let extracted = game.extracted_dir(&root);
        fs::create_dir_all(extracted.join("gzga200099")).unwrap();
        fs::write(extracted.join("gzga200099/GZGA200099"), [1, 2, 3, 4]).unwrap();
        for prefix in ["\\SD Card\\GZGA200099\\", "\\Storage Card\\gzga200099\\"] {
            assert_eq!(
                game.install_mount_dir(&root, prefix),
                extracted.join("gzga200099")
            );
        }
        // A marker file itself must not become a directory mount (Toy Golf).
        fs::remove_dir_all(extracted.join("gzga200099")).unwrap();
        fs::write(extracted.join("GZGA200099"), [1, 2, 3, 4]).unwrap();
        assert_eq!(
            game.install_mount_dir(&root, "\\SD Card\\GZGA200099\\"),
            extracted
        );
        assert_eq!(
            game.install_mount_dir(&root, "\\Program Files\\GZGA200099\\"),
            extracted
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn serial_file_next_to_executable_identifies_gizmondo() {
        let root = tmpdir("serial_file");
        let mut game = entry_with_install_dir(None);
        game.id = "unknown".into();
        game.source_cab = "unknown.zip".into();
        game.executable = "extracted/Autorun.exe".into();
        let exe = game.executable_path(&root);
        write_pe_importing(&exe, &[]);
        fs::write(exe.parent().unwrap().join("gzga800069"), b"serial").unwrap();
        assert!(is_gizmondo_game(&game, &root));
        assert_eq!(
            game_gizmondo_title_id(&game, &root).as_deref(),
            Some("GZGA800069")
        );
        fs::remove_file(exe.parent().unwrap().join("gzga800069")).unwrap();
        fs::write(exe.parent().unwrap().join("GZGA800069.txt"), b"text").unwrap();
        assert!(!is_gizmondo_game(&game, &root));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn empty_serial_directory_identifies_root_game_and_wrappers_are_removed() {
        use std::io::Write;
        let root = tmpdir("empty_serial");
        fs::create_dir_all(&root).unwrap();
        let fixture = root.join("fixture.exe");
        write_pe_importing(&fixture, &[]);
        let pe = fs::read(fixture).unwrap();
        for serial in [Some("GZGA800069"), None] {
            let archive_path = root.join("mon_jeu.zip");
            let mut archive = zip::ZipWriter::new(fs::File::create(&archive_path).unwrap());
            archive
                .start_file(
                    "Wrapper/Nested/Autorun.exe",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(&pe).unwrap();
            if let Some(serial) = serial {
                archive
                    .add_directory(
                        format!("Wrapper/Nested/{serial}/"),
                        zip::write::SimpleFileOptions::default(),
                    )
                    .unwrap();
            }
            archive.finish().unwrap();
            let mut lib =
                Library::open(root.join(if serial.is_some() { "giz" } else { "normal" })).unwrap();
            let entry = lib.import_zip(&archive_path).unwrap().clone();
            assert_eq!(entry.id, serial.unwrap_or("mon_jeu"));
            assert_eq!(entry.executable, PathBuf::from("extracted/Autorun.exe"));
            assert_eq!(is_gizmondo_game(&entry, lib.root()), serial.is_some());
            assert!(!entry.extracted_dir(lib.root()).join("Wrapper").exists());
            if serial.is_some() {
                assert_eq!(
                    game_gizmondo_title_id(&entry, lib.root()).as_deref(),
                    serial
                );
            }
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn demo_split_creates_independent_game_trees_and_preserves_shared_resources() {
        use std::io::Write;
        let root = tmpdir("demo_split");
        fs::create_dir_all(&root).unwrap();
        let fixture = root.join("fixture.exe");
        write_pe_importing(&fixture, &[]);
        let pe = fs::read(fixture).unwrap();
        let archive_path = root.join("Demo.zip");
        let mut archive = zip::ZipWriter::new(fs::File::create(&archive_path).unwrap());
        for (name, data) in [
            ("autorun.exe", pe.as_slice()),
            ("multiboot.hog", b"WART3.00".as_slice()),
            ("common/data.bin", b"shared".as_slice()),
            ("GZGA200001/autorun.exe", pe.as_slice()),
            ("GZGA200001/GZGA200001", b"marker".as_slice()),
            ("Agaju/autorun.exe", pe.as_slice()),
            ("Agaju/data.bin", b"game2".as_slice()),
        ] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data).unwrap();
        }
        archive.finish().unwrap();
        let mut lib = Library::open(root.join("library")).unwrap();
        let id = lib.import_zip(&archive_path).unwrap().id.clone();
        assert!(lib.is_demo_card(&id));
        let entries = lib.split_demo_card(&id).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(lib.get(&id).is_none());
        for e in &entries {
            assert!(e.executable_path(lib.root()).is_file());
            assert!(e
                .extracted_dir(lib.root())
                .join("common/data.bin")
                .is_file());
            assert_eq!(e.executable, PathBuf::from("extracted/autorun.exe"));
            let other = if e.id == "agaju" {
                "GZGA200001"
            } else {
                "Agaju"
            };
            assert!(!e.extracted_dir(lib.root()).join(other).exists());
        }
        assert_ne!(entries[0].id, entries[1].id);
        lib.remove(&entries[0].id).unwrap();
        assert!(entries[1].executable_path(lib.root()).is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn catalogue_upgrades_id_placeholders_but_preserves_custom_names_and_save_paths() {
        let root = tmpdir("title_catalogue_migration");
        let mut lib = Library::open(&root).unwrap();
        let mut game = entry_with_install_dir(None);
        game.id = "demo_chicane".into();
        game.source_cab = "demo-card:Demo.zip".into();
        game.executable = "extracted/GZGA200016/Autorun.exe".into();
        game.display_name = "Gzga200016".into();
        let exe = game.executable_path(&root);
        write_pe_importing(&exe, &[]);
        lib.library.games.push(game.clone());
        lib.save().unwrap();
        let mut loaded = Library::open(&root).unwrap();
        let e = loaded.get("demo_chicane").unwrap();
        assert_eq!(e.display_name, "Chicane");
        assert_eq!(e.executable, game.executable);
        assert_eq!(e.save_prefix, game.save_prefix);
        loaded
            .rename_game("demo_chicane", "My custom Chicane")
            .unwrap();
        let reloaded = Library::open(&root).unwrap();
        assert_eq!(
            reloaded.get("demo_chicane").unwrap().display_name,
            "My custom Chicane"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn navigator_and_skystriker_imports_use_catalogue_names_and_keep_custom_renames() {
        use std::io::Write;
        let root = tmpdir("navigator_skystriker_names");
        fs::create_dir_all(&root).unwrap();
        let fixture = root.join("fixture.exe");
        write_pe_importing(&fixture, &[]);
        let pe = fs::read(fixture).unwrap();
        for (id, title) in [
            ("GZAP200001", "Gizmondo Navigator (UK)"),
            ("GZAP250006", "Gizmondo Navigator (USA West Coast)"),
            ("GZGA200096", "Skystriker"),
        ] {
            let path = root.join(format!("{id}.zip"));
            let mut archive = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            archive
                .start_file(
                    format!("{id}/Autorun.exe"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(&pe).unwrap();
            archive
                .start_file(
                    format!("{id}/{id}"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(b"serial").unwrap();
            archive.finish().unwrap();
            let library_root = root.join(id);
            let mut lib = Library::open(&library_root).unwrap();
            let entry = lib.import_zip(&path).unwrap().clone();
            assert_eq!(entry.id, id);
            assert_eq!(entry.display_name, title);
            assert!(is_gizmondo_game(&entry, &library_root));
            let manifest: GameEntry = serde_json::from_slice(
                &fs::read(library_root.join("games").join(id).join("game.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(manifest.display_name, title);
            let mut reopened = Library::open(&library_root).unwrap();
            assert_eq!(reopened.get(id).unwrap().display_name, title);
            reopened.rename_game(id, "Mon titre personnel").unwrap();
            assert_eq!(
                reopened.import_zip(&path).unwrap().display_name,
                "Mon titre personnel"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepared_flat_card_imports_use_archive_title_id() {
        use std::io::Write;
        let root = tmpdir("prepared_flat_card_names");
        fs::create_dir_all(&root).unwrap();
        let fixture = root.join("fixture.exe");
        write_pe_importing(&fixture, &[]);
        let pe = fs::read(fixture).unwrap();
        for (id, title) in [
            ("GZAP200001", "Gizmondo Navigator (UK)"),
            ("GZAP250006", "Gizmondo Navigator (USA West Coast)"),
            ("GZGA200096", "Skystriker"),
            ("GZGA900018", "Johnny Whatever (august 2005)"),
        ] {
            let path = root.join(format!("{}.zip", id.to_ascii_lowercase()));
            let mut archive = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            archive
                .start_file("Autorun.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(&pe).unwrap();
            archive.finish().unwrap();
            let mut lib = Library::open(root.join(id)).unwrap();
            let pending = lib.prepare_import(&path).unwrap();
            assert_eq!(pending.entries[0].id, id);
            assert_eq!(pending.entries[0].display_name, title);
            assert!(lib.games().is_empty());
            let imported = lib.apply_prepared_import(pending, false).unwrap();
            assert_eq!(imported[0].display_name, title);
            lib.rename_game(id, "Mon titre").unwrap();
            let pending = lib.prepare_import(&path).unwrap();
            let imported = lib.apply_prepared_import(pending, true).unwrap();
            assert_eq!(imported[0].display_name, "Mon titre");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn navigator_old_default_is_updated_without_replacing_a_personal_name() {
        let root = tmpdir("navigator_name_migration");
        let mut lib = Library::open(&root).unwrap();
        let mut entry = entry_with_install_dir(None);
        entry.id = "GZAP200001".into();
        entry.display_name = "Copilot UK".into();
        entry.executable = "extracted/CoPilot.exe".into();
        write_pe_importing(&entry.executable_path(&root), &[]);
        lib.library.games.push(entry);
        lib.save().unwrap();
        let mut loaded = Library::open(&root).unwrap();
        assert_eq!(
            loaded.get("GZAP200001").unwrap().display_name,
            "Gizmondo Navigator (UK)"
        );
        loaded.rename_game("GZAP200001", "Mon Navigator").unwrap();
        assert_eq!(
            Library::open(&root)
                .unwrap()
                .get("GZAP200001")
                .unwrap()
                .display_name,
            "Mon Navigator"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn catalogue_corrects_old_variant_dates_without_renaming_custom_titles() {
        let root = tmpdir("variant_date_migration");
        let mut lib = Library::open(&root).unwrap();
        for (id, old_name) in [
            ("GZGA900069", "Catapult (may 2005)"),
            ("GZGA800056", "Agaju (october 2005)"),
        ] {
            let mut entry = entry_with_install_dir(None);
            entry.id = id.into();
            entry.display_name = old_name.into();
            entry.executable = "extracted/autorun.exe".into();
            write_pe_importing(&entry.executable_path(&root), &[]);
            lib.library.games.push(entry);
        }
        lib.save().unwrap();
        let mut loaded = Library::open(&root).unwrap();
        assert_eq!(
            loaded.get("GZGA900069").unwrap().display_name,
            "Catapult (august 2005)"
        );
        assert_eq!(
            loaded.get("GZGA800056").unwrap().display_name,
            "Agaju (august 2005)"
        );
        loaded.rename_game("GZGA800056", "My Agaju demo").unwrap();
        assert_eq!(
            Library::open(&root)
                .unwrap()
                .get("GZGA800056")
                .unwrap()
                .display_name,
            "My Agaju demo"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn generic_alt_suffix_mounts_assets_and_isolates_flash_without_a_catalogue_entry() {
        let root = tmpdir("generic_alt_suffix");
        let table: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../data/gizmondo-titles.json")).unwrap();
        let mut ids: Vec<&str> = table
            .keys()
            .filter(|id| {
                id.starts_with("GZGA7") || id.starts_with("GZGA8") || id.starts_with("GZGA9")
            })
            .map(String::as_str)
            .collect();
        assert_eq!(ids.len(), 12);
        ids.extend(["GZGA900123", "GZGA600123"]);
        for id in ids {
            let original = format!("GZGA2{}", &id[5..]);
            let mut game = entry_with_install_dir(None);
            game.id = id.into();
            game.display_name = "Custom title".into();
            game.executable = "extracted/autorun.exe".into();
            game.install_dirs = vec![format!("\\SD Card\\{id}\\")];
            let extracted = game.extracted_dir(&root);
            fs::create_dir_all(extracted.join(id)).unwrap();
            fs::create_dir_all(extracted.join("data")).unwrap();
            fs::write(extracted.join(id).join(&original), [1, 2, 3, 4]).unwrap();
            fs::write(extracted.join("data/asset.bin"), b"assets").unwrap();
            let mounts = game.install_mounts(&root);
            for card in ["SD Card", "Storage Card"] {
                let prefix = format!("\\{card}\\{original}\\");
                let (_, target) = mounts.iter().find(|(p, _)| p == &prefix).unwrap();
                assert_eq!(fs::read(target.join("data/asset.bin")).unwrap(), b"assets");
                assert_eq!(mounts.iter().filter(|(p, _)| p == &prefix).count(), 1);
            }
            assert_eq!(
                game.gizmondo_flash_dir(&root),
                game.save_dir(&root).join("flash")
            );
            game.id = format!("legacy_{id}");
            assert!(game
                .install_mounts(&root)
                .iter()
                .any(|(p, _)| p == &format!("\\SD Card\\{original}\\")));
            assert_eq!(
                game.gizmondo_flash_dir(&root),
                game.save_dir(&root).join("flash")
            );
        }
        for id in [
            "GZGA200049",
            "GZGA270049",
            "GZGA280045",
            "GZGA90012",
            "GZGA90012x",
            "GZAP900049",
            "GZGA999999",
        ] {
            assert_eq!(gizmondo_titles::original_card_id(id), None);
        }
        assert_eq!(
            gizmondo_titles::original_card_id("gzga900049").as_deref(),
            Some("GZGA200049")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn alternative_flash_disks_do_not_share_standard_configs_or_each_other() {
        let root = tmpdir("alternative_flash_disks");
        let mut game = entry_with_install_dir(None);
        game.id = "GZGA200015".into();
        let standard = game.gizmondo_flash_dir(&root);
        assert_eq!(standard, root.join("flash"));
        let config = Path::new("mygames/gzga200015 colors/config.cfg");
        fs::create_dir_all(standard.join(config).parent().unwrap()).unwrap();
        fs::write(standard.join(config), b"standard configuration").unwrap();
        for id in ["GZGA800015", "GZGA900015", "GZGA800016", "GZGA900056"] {
            game.id = id.into();
            let isolated = game.gizmondo_flash_dir(&root);
            assert_eq!(isolated, game.save_dir(&root).join("flash"));
            assert!(!isolated.join(config).exists());
            fs::create_dir_all(isolated.join(config).parent().unwrap()).unwrap();
            fs::write(isolated.join(config), id.as_bytes()).unwrap();
        }
        game.id = "GZGA800015".into();
        game.display_name = "My renamed demo".into();
        assert_eq!(
            fs::read(game.gizmondo_flash_dir(&root).join(config)).unwrap(),
            b"GZGA800015"
        );
        game.id = "old_archive_id".into();
        game.install_dirs = vec!["\\SD Card\\gzga800015\\".into()];
        assert_eq!(
            game.gizmondo_flash_dir(&root),
            game.save_dir(&root).join("flash")
        );
        game.install_dirs = vec!["\\SD Card\\GZGA200015\\".into()];
        assert_eq!(game.gizmondo_flash_dir(&root), standard);
        game.id = "GZGA999999".into();
        assert_eq!(game.gizmondo_flash_dir(&root), standard);
        assert_eq!(
            fs::read(standard.join(config)).unwrap(),
            b"standard configuration"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn original_sdk_marker_aliases_preserve_alternative_identity_and_real_directories() {
        let root = tmpdir("alt_original_marker_alias");
        let mut game = entry_with_install_dir(None);
        game.id = "GZGA800015".into();
        game.executable = "extracted/Autorun.exe".into();
        game.install_dirs = vec!["\\SD Card\\GZGA800015\\".into()];
        let extracted = game.extracted_dir(&root);
        fs::create_dir_all(&extracted).unwrap();
        fs::write(extracted.join("GZGA200015"), [1, 2, 3, 4]).unwrap();
        fs::create_dir_all(extracted.join("GZGA200099")).unwrap();
        fs::write(extracted.join("GZGA200099/GZGA200099"), [1, 2, 3, 4]).unwrap();
        fs::write(extracted.join("GZGA900015.txt"), b"not a marker").unwrap();
        let mounts = game.install_mounts(&root);
        assert!(mounts.contains(&("\\SD Card\\GZGA800015\\".into(), extracted.clone())));
        for card in ["SD Card", "Storage Card"] {
            assert!(mounts.contains(&(format!("\\{card}\\GZGA200015\\"), extracted.clone())));
            assert!(mounts.contains(&(
                format!("\\{card}\\GZGA200099\\"),
                extracted.join("GZGA200099")
            )));
        }
        assert_eq!(mounts.len(), 5);
        assert_eq!(game.id, "GZGA800015");
        game.executable = "extracted/bin/Autorun.exe".into();
        game.install_dirs.push("\\SD Card\\GZGA200015\\".into());
        fs::create_dir_all(extracted.join("bin")).unwrap();
        fs::write(extracted.join("bin/GZGA200015"), [1, 2, 3, 4]).unwrap();
        let nested = game.install_mounts(&root);
        assert!(nested.contains(&("\\SD Card\\GZGA200015\\".into(), extracted.join("bin"))));
        assert!(nested.contains(&("\\Storage Card\\GZGA200015\\".into(), extracted.join("bin"))));
        assert!(nested.contains(&(
            "\\SD Card\\GZGA200099\\".into(),
            extracted.join("GZGA200099")
        )));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn demo_card_detection_requires_supported_sibling_pair() {
        let root = tmpdir("demo_card_pair");
        let launcher = root.join("autorun.exe");
        write_stub_pe(&launcher, MACHINE_ARM, 0x0102);
        let hog = root.join("multiboot.hog");
        assert!(demo_card_launcher(&[launcher.clone()], &root).is_none());
        fs::write(&hog, b"WART3.00").unwrap();
        let other = root.join("Other/multiboot.hog");
        fs::create_dir_all(other.parent().unwrap()).unwrap();
        fs::write(&other, b"WART3.00").unwrap();
        assert!(demo_card_launcher(&[launcher.clone(), other], &root).is_none());
        assert_eq!(
            demo_card_launcher(&[launcher.clone(), hog.clone()], &root),
            Some(launcher.clone())
        );
        write_stub_pe(&launcher, MACHINE_X86, 0x0102);
        assert!(demo_card_launcher(&[launcher.clone(), hog.clone()], &root).is_none());
        write_stub_pe(&launcher, MACHINE_ARM, IMAGE_FILE_DLL | 0x0102);
        assert!(demo_card_launcher(&[launcher, hog], &root).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    const MACHINE_ARM: u16 = 0x01c0;
    const MACHINE_X86: u16 = 0x014c;

    /// Write an ARM PE32 whose import directory names `dlls`, each with
    /// one ordinal import — enough for `pocket_pe` to report the DLL,
    /// which is what tells a hardware-renderer build from a software
    /// one.
    #[test]
    fn gizmondo_zip_prefers_shallow_autorun_to_the_largest_executable() {
        use std::io::Write;
        for launcher in ["AuToRuN.ExE", "Card/AuToRuN.ExE", "Card/Tools/AuToRuN.ExE"] {
            let root = tempfile::tempdir().unwrap();
            let pe = root.path().join("fixture.exe");
            write_pe_importing(&pe, &[]);
            let image = fs::read(pe).unwrap();
            let archive = root.path().join("unmarked.zip");
            let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
            zip.start_file(
                "Bundle/Reader.exe",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(&image).unwrap();
            zip.write_all(&[0; 128]).unwrap();
            zip.start_file(launcher, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&image).unwrap();
            zip.finish().unwrap();
            for platform in [GamePlatform::Gizmondo, GamePlatform::PocketPc] {
                let mut library = Library::open(root.path().join(format!("{platform:?}"))).unwrap();
                let mut pending = library.prepare_import(&archive).unwrap();
                let id = pending.platform_choices()[0].0.clone();
                assert!(pending.choose_platform(&id, platform));
                let games = library.apply_prepared_import(pending, false).unwrap();
                let expected = if platform == GamePlatform::Gizmondo
                    && Path::new(launcher).components().count() <= 2
                {
                    launcher
                } else {
                    "Bundle/Reader.exe"
                };
                assert_eq!(games[0].executable, Path::new("extracted").join(expected));
            }
        }
    }

    #[test]
    fn compatibility_update_zip_platform_choice_persists_and_known_cards_skip_the_question() {
        use std::io::Write;
        for platform in [GamePlatform::Gizmondo, GamePlatform::PocketPc] {
            let root = tempfile::tempdir().unwrap();
            let pe = root.path().join("fixture.exe");
            write_pe_importing(&pe, &[]);
            let archive = root.path().join("unmarked.zip");
            let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
            zip.start_file("Autorun.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&fs::read(pe).unwrap()).unwrap();
            zip.finish().unwrap();
            let library_path = root.path().join("library");
            let mut lib = Library::open(&library_path).unwrap();
            let mut pending = lib.prepare_import(&archive).unwrap();
            let choices = pending.platform_choices();
            assert_eq!(choices.len(), 1);
            assert!(lib.games().is_empty());
            assert!(pending.choose_platform(&choices[0].0, platform));
            assert!(pending.platform_choices().is_empty());
            let entries = lib.apply_prepared_import(pending, false).unwrap();
            assert_eq!(entries[0].platform, Some(platform));
            assert_eq!(
                is_gizmondo_game(&entries[0], &library_path),
                platform == GamePlatform::Gizmondo
            );
            let reopened = Library::open(&library_path).unwrap();
            assert_eq!(reopened.games()[0].platform, Some(platform));
            let pending = reopened.prepare_import(&archive).unwrap();
            assert!(pending.platform_choices().is_empty()); // explicit prior choice is retained
            let entries = lib.apply_prepared_import(pending, true).unwrap();
            assert_eq!(entries[0].platform, Some(platform));
            let marked = update_fixture(root.path(), b"data");
            let pending = lib.prepare_import(marked).unwrap();
            assert!(pending.platform_choices().is_empty());
            // The same preparation mechanism for CAB/EXE sources does not ask.
            let pe = root.path().join("plain.exe");
            write_pe_importing(&pe, &[]);
            assert!(lib
                .prepare_import(pe)
                .unwrap()
                .platform_choices()
                .is_empty());
        }
    }

    pub(super) fn write_pe_importing(path: &Path, dlls: &[&str]) {
        const LFANEW: u32 = 0x80;
        const OPTIONAL_HEADER_SIZE: u16 = 0xe0;
        const SECTION_RVA: u32 = 0x1000;
        const RAW_OFFSET: u32 = 0x200;

        // `.idata`: a null-terminated descriptor array, then per DLL a
        // one-entry lookup table and the name string.
        let descriptors_len = 20 * (dlls.len() as u32 + 1);
        let mut idata = vec![0u8; descriptors_len as usize];
        let rva = |offset: usize| SECTION_RVA + offset as u32;
        for (index, dll) in dlls.iter().enumerate() {
            let thunk_offset = idata.len();
            // `IMAGE_ORDINAL_FLAG | 1`, then the terminator.
            idata.extend_from_slice(&0x8000_0001u32.to_le_bytes());
            idata.extend_from_slice(&0u32.to_le_bytes());
            let name_offset = idata.len();
            idata.extend_from_slice(dll.as_bytes());
            idata.push(0);
            let descriptor = &mut idata[index * 20..index * 20 + 20];
            descriptor[0..4].copy_from_slice(&rva(thunk_offset).to_le_bytes());
            descriptor[12..16].copy_from_slice(&rva(name_offset).to_le_bytes());
            descriptor[16..20].copy_from_slice(&rva(thunk_offset).to_le_bytes());
        }

        let mut buf = vec![0u8; LFANEW as usize];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&LFANEW.to_le_bytes());
        buf.extend_from_slice(b"PE\0\0");
        let mut coff = vec![0u8; 20];
        coff[0..2].copy_from_slice(&MACHINE_ARM.to_le_bytes());
        coff[2..4].copy_from_slice(&1u16.to_le_bytes()); // one section
        coff[16..18].copy_from_slice(&OPTIONAL_HEADER_SIZE.to_le_bytes());
        // `IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_32BIT_MACHINE`.
        coff[18..20].copy_from_slice(&0x0102u16.to_le_bytes());
        buf.extend_from_slice(&coff);
        let mut optional = vec![0u8; OPTIONAL_HEADER_SIZE as usize];
        optional[0..2].copy_from_slice(&0x010bu16.to_le_bytes()); // PE32
        optional[16..20].copy_from_slice(&SECTION_RVA.to_le_bytes()); // entry point
        optional[28..32].copy_from_slice(&0x0001_0000u32.to_le_bytes()); // image base
        optional[32..36].copy_from_slice(&0x1000u32.to_le_bytes()); // section align
        optional[36..40].copy_from_slice(&0x0200u32.to_le_bytes()); // file align
        optional[56..60].copy_from_slice(&0x2000u32.to_le_bytes()); // size of image
        optional[60..64].copy_from_slice(&RAW_OFFSET.to_le_bytes()); // size of headers
        optional[68..70].copy_from_slice(&9u16.to_le_bytes()); // WinCE GUI subsystem
        optional[92..96].copy_from_slice(&16u32.to_le_bytes()); // data directories
        optional[104..108].copy_from_slice(&SECTION_RVA.to_le_bytes()); // data dir 1: imports
        optional[108..112].copy_from_slice(&descriptors_len.to_le_bytes()); // its size
        buf.extend_from_slice(&optional);
        let mut section = vec![0u8; 40];
        section[0..7].copy_from_slice(b".idata\0");
        section[8..12].copy_from_slice(&(idata.len() as u32).to_le_bytes());
        section[12..16].copy_from_slice(&SECTION_RVA.to_le_bytes());
        section[16..20].copy_from_slice(&(idata.len() as u32).to_le_bytes());
        section[20..24].copy_from_slice(&RAW_OFFSET.to_le_bytes());
        section[36..40].copy_from_slice(&0xc000_0040u32.to_le_bytes()); // init data R/W
        buf.extend_from_slice(&section);
        buf.resize(RAW_OFFSET as usize, 0);
        buf.extend_from_slice(&idata);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, &buf).unwrap();
    }

    /// The three builds Call of Duty 2's cabinet installs, plus the
    /// driver it carries for the GoForce one.
    fn write_cod2_install(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        write_pe_importing(&dir.join("cod2.exe"), &["coredll.dll"]);
        write_pe_importing(
            &dir.join("cod2_gles.exe"),
            &["coredll.dll", "libGLES_CL.dll"],
        );
        write_pe_importing(
            &dir.join("cod2_goforce.exe"),
            &["coredll.dll", "libGLES_CM.dll"],
        );
        fs::write(dir.join("libGLES_CM.dll"), b"MZ").unwrap();
    }

    /// The synthetic PEs above have to be readable by the same parser
    /// production code uses, or the tests below prove nothing.
    #[test]
    fn the_test_pe_builder_writes_an_import_directory_pocket_pe_can_read() {
        let dir = tmpdir("pe_builder");
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("game.exe");
        write_pe_importing(&exe, &["coredll.dll", "libGLES_CM.dll"]);
        let image = pocket_pe::load_file(&exe).expect("synthetic PE should parse");
        let dlls: Vec<String> = image
            .imports
            .iter()
            .map(|import| import.dll.to_ascii_lowercase())
            .collect();
        assert_eq!(dlls, ["coredll.dll", "libgles_cm.dll"]);
        assert!(is_guest_exe(&exe));
    }

    #[test]
    fn a_cabinet_that_ships_a_hardware_renderer_build_launches_it() {
        let dir = tmpdir("renderer_build_pick");
        write_cod2_install(&dir);
        assert_eq!(
            accelerated_renderer_build(&dir.join("cod2.exe")),
            Some(dir.join("cod2_goforce.exe")),
        );
    }

    /// Two accelerated builds, one bundled driver: the cabinet carries
    /// `libGLES_CM.dll` for the GoForce build, while the Intel 2700G
    /// build binds to a `libGLES_CL.dll` that only that device's ROM
    /// has. Both work under PocketHLE, so the bundled pairing decides
    /// and the choice stays deterministic.
    #[test]
    fn the_driver_the_cabinet_ships_decides_between_two_hardware_builds() {
        let dir = tmpdir("renderer_build_shipped_driver");
        write_cod2_install(&dir);
        fs::remove_file(dir.join("libGLES_CM.dll")).unwrap();
        fs::write(dir.join("libGLES_CL.dll"), b"MZ").unwrap();
        assert_eq!(
            accelerated_renderer_build(&dir.join("cod2.exe")),
            Some(dir.join("cod2_gles.exe")),
        );
    }

    #[test]
    fn a_library_entry_launches_the_hardware_renderer_build() {
        let root = tmpdir("renderer_build_entry");
        let mut entry = entry_with_install_dir(Some("\\Program Files\\COD2"));
        entry.id = "cod2soinstaller".to_string();
        entry.executable = PathBuf::from("extracted/cod2.exe");
        let extracted = root.join(entry.relative_dir()).join("extracted");
        write_cod2_install(&extracted);
        assert_eq!(entry.launch_path(&root), extracted.join("cod2_goforce.exe"));
        assert_eq!(
            entry.guest_exe_path().as_deref(),
            Some("\\Program Files\\COD2\\cod2.exe"),
        );
    }

    #[test]
    fn renderer_variant_respects_the_hardware_profile_and_explicit_choice() {
        use gpu_profile::{GpuCompatibilityProfile as Driver, PocketPcProfile};
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut game = entry_with_install_dir(None);
        game.executable = "extracted/cod2.exe".into();
        let dir = game.extracted_dir(root);
        write_cod2_install(&dir);
        for bundled in [GLES_CM_DLL, GLES_CL_DLL] {
            game.settings.pocketpc_profile = PocketPcProfile::UNICORN;
            for (driver, expected) in [
                (Driver::Intel2700g, "cod2_gles.exe"),
                (Driver::NvidiaGoforce5500, "cod2_goforce.exe"),
            ] {
                game.settings.gpu_compatibility_profile = driver;
                game.settings.import_executable_selected = false;
                assert_eq!(game.launch_path(root), dir.join(expected));
                game.settings.import_executable_selected = true;
                assert_eq!(game.launch_path(root), dir.join("cod2.exe"));
            }
            game.settings.gpu_compatibility_profile = Driver::Generic;
            for profile in PocketPcProfile::all() {
                game.settings.pocketpc_profile = profile;
                let expected = match profile {
                    PocketPcProfile::UNICORN if bundled == GLES_CL_DLL => "cod2_gles.exe",
                    PocketPcProfile::UNICORN | PocketPcProfile::XDA_FLAME => "cod2_goforce.exe",
                    PocketPcProfile::AXIM => "cod2_gles.exe",
                    _ => "cod2.exe",
                };
                game.settings.import_executable_selected = false;
                assert_eq!(game.launch_path(root), dir.join(expected), "{profile:?}");
                game.settings.import_executable_selected = true;
                assert_eq!(game.launch_path(root), dir.join("cod2.exe"));
            }
            if bundled == GLES_CM_DLL {
                fs::rename(dir.join("libGLES_CM.dll"), dir.join("libGLES_CL.dll")).unwrap();
            }
        }
        // The loader must still diagnose a 3D-only target on a 2D device.
        game.executable = "extracted/cod2_gles.exe".into();
        game.settings.pocketpc_profile = PocketPcProfile::SA1110;
        for explicit in [false, true] {
            game.settings.import_executable_selected = explicit;
            assert_eq!(game.launch_path(root), dir.join("cod2_gles.exe"));
        }
    }

    #[test]
    fn renderer_variants_do_not_switch_between_arm_and_mips() {
        use gpu_profile::PocketPcProfile;
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut game = entry_with_install_dir(None);
        game.executable = "extracted/game.exe".into();
        let dir = game.extracted_dir(root);
        let target = game.executable_path(root);
        let sibling = dir.join("game_mips_hw.exe");
        write_pe_importing(&target, &["coredll.dll"]);
        write_pe_importing(&sibling, &[GLES_CM_DLL]);
        let make_mips = |path: &Path| {
            let mut pe = fs::read(path).unwrap();
            pe[0x84..0x86].copy_from_slice(&pocket_pe::machine::MIPS_R4000.to_le_bytes());
            fs::write(path, pe).unwrap();
        };
        make_mips(&sibling);
        game.settings.pocketpc_profile = PocketPcProfile::XDA_FLAME;
        assert_eq!(game.launch_path(root), target);
        game.executable = "extracted/game_mips.exe".into();
        let mips = game.executable_path(root);
        write_pe_importing(&mips, &["coredll.dll"]);
        make_mips(&mips);
        game.settings.pocketpc_profile = PocketPcProfile::SA1110;
        assert_eq!(
            game.effective_pocketpc_profile(root),
            PocketPcProfile::UNICORN
        );
        assert_eq!(game.launch_path(root), sibling);
    }

    #[test]
    fn switching_launch_executable_persists_the_choice_and_graphics_label() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut library = Library::open(root).unwrap();
        let mut entry = entry_with_install_dir(Some("\\Program Files\\COD2"));
        entry.id = "switch-executable".into();
        entry.executable = "extracted/cod2.exe".into();
        let directory = root.join(entry.relative_dir());
        write_cod2_install(&directory.join("extracted"));
        seed_installed_entry(&mut library, entry.clone());

        let game = library.get(&entry.id).unwrap();
        assert_eq!(
            analysis::game_graphics_api(game, root),
            Some("OpenGL ES CM")
        );
        let intel = Path::new("extracted/cod2_gles.exe");
        assert!(library
            .launch_executables(&entry.id)
            .unwrap()
            .iter()
            .any(|path| path.as_path() == intel));
        library.switch_launch_executable(&entry.id, intel).unwrap();

        let reopened = Library::open(root).unwrap();
        let game = reopened.get(&entry.id).unwrap();
        assert_eq!(game.launch_path(root), directory.join(intel));
        assert_eq!(
            analysis::game_graphics_api(game, root),
            Some("OpenGL ES 1.0 CL")
        );
        assert_eq!(
            game.settings.gpu_compatibility_profile,
            gpu_profile::GpuCompatibilityProfile::Intel2700g
        );
        let manifest: GameEntry =
            serde_json::from_slice(&fs::read(directory.join("game.json")).unwrap()).unwrap();
        assert_eq!(manifest.executable.as_path(), intel);

        let software = Path::new("extracted/cod2.exe");
        library
            .switch_launch_executable(&entry.id, software)
            .unwrap();
        assert_eq!(
            library.get(&entry.id).unwrap().launch_path(root),
            directory.join(software)
        );
    }

    /// Everything else keeps the shortcut target: a build that already
    /// draws through a driver, a cabinet with a single executable, a
    /// sibling that wants a driver we do not implement, and an unrelated
    /// tool installed next to the game.
    #[test]
    fn a_shortcut_target_without_a_renderer_sibling_is_left_alone() {
        let dir = tmpdir("renderer_build_left_alone");
        write_cod2_install(&dir);
        assert_eq!(
            accelerated_renderer_build(&dir.join("cod2_goforce.exe")),
            None,
        );

        let single = tmpdir("renderer_build_single");
        fs::create_dir_all(&single).unwrap();
        write_pe_importing(&single.join("game.exe"), &["coredll.dll"]);
        assert_eq!(accelerated_renderer_build(&single.join("game.exe")), None);

        let foreign = tmpdir("renderer_build_foreign_driver");
        fs::create_dir_all(&foreign).unwrap();
        write_pe_importing(&foreign.join("game.exe"), &["coredll.dll"]);
        write_pe_importing(&foreign.join("game_d3dm.exe"), &["d3dm.dll"]);
        write_pe_importing(&foreign.join("tools3d.exe"), &["libGLES_CM.dll"]);
        assert_eq!(accelerated_renderer_build(&foreign.join("game.exe")), None);
    }

    #[test]
    fn a_dll_handed_in_as_a_game_is_rejected_as_a_library() {
        // The user picks `pegcards.dll` in the import dialog. It is a
        // real ARM PE the game needs, so the machine check passes and
        // the old importer accepted it as a game that then could not
        // start. The DLL characteristic bit has to be what decides.
        let root = tmpdir("import_dll_rejected");
        let src = tmpdir("import_dll_rejected_src");
        fs::create_dir_all(&src).unwrap();
        let dll = src.join("pegcards.dll");
        write_stub_pe(&dll, MACHINE_ARM, IMAGE_FILE_DLL);

        let mut lib = Library::open(&root).unwrap();
        match lib.import_exe(&dll) {
            Err(LibraryError::IsLibrary(name)) => assert_eq!(name, "pegcards.dll"),
            other => panic!("expected IsLibrary, got {other:?}"),
        }
        // Nothing may be left behind for a rejected import.
        assert!(!root.join("games").join("pegcards").exists());
    }

    #[test]
    fn pocketpc_import_launches_selected_executable_and_uses_its_profile() {
        use std::io::Write;

        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("fixture.exe");
        let archive = root.path().join("pocketpc.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        for (name, imports) in [
            ("Autorun.exe", &[][..]),
            ("hardware.exe", &["libGLES_CL.dll"][..]),
        ] {
            write_pe_importing(&exe, imports);
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&fs::read(&exe).unwrap()).unwrap();
        }
        zip.finish().unwrap();
        let mut library = Library::open(root.path().join("library")).unwrap();

        let mut gizmondo = library.prepare_import(&archive).unwrap();
        let id = gizmondo.platform_choices()[0].0.clone();
        assert!(gizmondo.choose_platform(&id, GamePlatform::Gizmondo));
        assert!(gizmondo.executable_choices().is_empty());

        let mut prepared = library.prepare_import(&archive).unwrap();
        assert!(prepared.choose_platform(&id, GamePlatform::PocketPc));
        let candidates = &prepared.executable_choices()[0].executables;
        let selected = candidates
            .iter()
            .position(|path| path.ends_with("hardware.exe"))
            .unwrap();
        assert!(prepared.choose_executable(&id, selected));
        let entries = library.apply_prepared_import(prepared, false).unwrap();
        let entry = &entries[0];
        assert!(entry.launch_path(library.root()).ends_with("hardware.exe"));
        assert_eq!(
            entry.settings.gpu_compatibility_profile,
            gpu_profile::GpuCompatibilityProfile::Intel2700g
        );
        library
            .update_settings(&id, GameSettings::default())
            .unwrap();
        assert!(
            library
                .get(&id)
                .unwrap()
                .settings
                .import_executable_selected
        );
    }

    #[test]
    fn driver_import_sets_profile_and_reimport_preserves_manual_choice() {
        use super::gpu_profile::GpuCompatibilityProfile;

        for (dll, expected) in [
            ("libGLES_CL.dll", GpuCompatibilityProfile::Intel2700g),
            ("libGLESv2.dll", GpuCompatibilityProfile::Adreno200),
        ] {
            let root = tempfile::tempdir().unwrap();
            let exe = root.path().join("game.exe");
            write_pe_importing(&exe, &["COREDLL.dll", dll]);
            let mut library = Library::open(root.path().join("library")).unwrap();

            let prepared = library.prepare_import(&exe).unwrap();
            let entries = library.apply_prepared_import(prepared, false).unwrap();
            assert_eq!(entries[0].settings.gpu_compatibility_profile, expected);

            let settings = &mut library.get_mut(&entries[0].id).unwrap().settings;
            settings.gpu_compatibility_profile = GpuCompatibilityProfile::Generic;
            library.save().unwrap();

            let prepared = library.prepare_import(&exe).unwrap();
            let entries = library.apply_prepared_import(prepared, true).unwrap();
            assert_eq!(
                entries[0].settings.gpu_compatibility_profile,
                GpuCompatibilityProfile::Generic
            );
        }
    }

    #[test]
    fn importing_an_exe_brings_its_satellite_libraries_along() {
        // Solitaire's layout: the executable plus the resource-only DLL
        // holding every card face. The emulator resolves the DLL by
        // name in the executable's own directory, so the import has to
        // put them back in one directory or the game draws nothing.
        let root = tmpdir("import_exe_companions");
        let src = tmpdir("import_exe_companions_src");
        fs::create_dir_all(&src).unwrap();
        let exe = src.join("solitare.exe");
        write_stub_pe(&exe, MACHINE_ARM, 0);
        write_stub_pe(&src.join("pegcards.dll"), MACHINE_ARM, IMAGE_FILE_DLL);
        // An unrelated host DLL in the same folder must not come along.
        write_stub_pe(&src.join("msvcrt.dll"), MACHINE_X86, IMAGE_FILE_DLL);

        let mut lib = Library::open(&root).unwrap();
        let entry = lib.import_exe(&exe).unwrap().clone();
        assert_eq!(entry.id, "solitare");
        assert_eq!(
            entry.companions,
            vec![PathBuf::from("extracted/pegcards.dll")]
        );

        let extracted = root.join("games").join("solitare").join("extracted");
        assert!(extracted.join("solitare.exe").is_file());
        assert!(extracted.join("pegcards.dll").is_file());
        assert!(!extracted.join("msvcrt.dll").exists());
    }

    #[test]
    fn an_x86_exe_is_still_rejected_as_the_wrong_architecture() {
        let root = tmpdir("import_x86_rejected");
        let src = tmpdir("import_x86_rejected_src");
        fs::create_dir_all(&src).unwrap();
        let exe = src.join("setup.exe");
        write_stub_pe(&exe, MACHINE_X86, 0);

        let mut lib = Library::open(&root).unwrap();
        assert!(matches!(
            lib.import_exe(&exe),
            Err(LibraryError::NotArmPe(_))
        ));
    }

    #[test]
    fn recognizes_nsis_installer_as_an_importable_container() {
        let installer =
            Path::new("/home/.z/chat-uploads/My_Little_Tank_for_Pocket_PC_v1.1-5971193d8ec0.exe");
        if installer.is_file() {
            assert!(is_nsis_installer(installer));
        }
    }

    #[test]
    fn guest_exe_and_dll_sniffing_disagree_only_on_the_dll_bit() {
        let dir = tmpdir("sniff_dll_bit");
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("game.exe");
        let dll = dir.join("cards.dll");
        write_stub_pe(&exe, MACHINE_ARM, 0);
        write_stub_pe(&dll, MACHINE_ARM, IMAGE_FILE_DLL);

        assert!(is_guest_exe(&exe));
        assert!(!is_guest_dll(&exe));
        assert!(is_guest_dll(&dll));
        // The important half: a satellite DLL must never be picked as
        // an entry point by the archive scans.
        assert!(!is_guest_exe(&dll));

        // A truncated file is neither.
        let stub = dir.join("tiny.exe");
        fs::write(&stub, b"MZ").unwrap();
        assert!(!is_guest_exe(&stub));
        assert!(!is_guest_dll(&stub));
    }

    #[test]
    fn resource_companion_cabs_are_selected_by_game_family() {
        let root = tmpdir("resource_companion_selection");
        fs::create_dir_all(&root).unwrap();
        for name in ["wwp.CAB", "wwp-res.CAB", "wwp-2003.CAB", "other-res.CAB"] {
            fs::write(root.join(name), []).unwrap();
        }
        let found = find_resource_companion_cabs(&root.join("wwp.CAB")).unwrap();
        assert_eq!(found, vec![root.join("wwp-res.CAB")]);
    }

    #[test]
    fn catalogue_metadata_matches_loaded_resources_without_mapping_large_bss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game.exe");
        write_pe_importing(&path, &["coredll.dll", "libGLES_CM.dll"]);
        let mut bytes = fs::read(&path).unwrap();
        bytes.resize(0x600, 0);
        let put = |data: &mut Vec<u8>, offset: usize, value: u32| {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes())
        };
        put(&mut bytes, 0x178 + 8, 0x400);
        put(&mut bytes, 0x178 + 16, 0x400);
        put(&mut bytes, 0x98 + 112, 0x1100);
        put(&mut bytes, 0x98 + 116, 0x100);
        bytes[0x300 + 12..0x300 + 14].copy_from_slice(&1u16.to_le_bytes());
        put(&mut bytes, 0x300 + 16, 0x8000_0060);
        put(&mut bytes, 0x300 + 20, 0x8000_0018);
        bytes[0x318 + 12..0x318 + 14].copy_from_slice(&1u16.to_le_bytes());
        put(&mut bytes, 0x318 + 16, 0x8000_0070);
        put(&mut bytes, 0x318 + 20, 0x8000_0030);
        bytes[0x330 + 14..0x330 + 16].copy_from_slice(&1u16.to_le_bytes());
        put(&mut bytes, 0x330 + 16, 1033);
        put(&mut bytes, 0x330 + 20, 0x48);
        put(&mut bytes, 0x348, 0x1200);
        put(&mut bytes, 0x34c, 2);
        for (at, name) in [(0x360, "CEUX"), (0x370, "HI_RES_AWARE")] {
            let text: Vec<_> = name.encode_utf16().collect();
            bytes[at..at + 2].copy_from_slice(&(text.len() as u16).to_le_bytes());
            for (i, ch) in text.into_iter().enumerate() {
                bytes[at + 2 + i * 2..at + 4 + i * 2].copy_from_slice(&ch.to_le_bytes());
            }
        }
        for flag in [0u16, 1] {
            bytes[0x400..0x402].copy_from_slice(&flag.to_le_bytes());
            let metadata = pocket_pe::file_metadata(&bytes).unwrap();
            let image = pocket_pe::load_bytes(&bytes).unwrap();
            assert_eq!(metadata.machine, image.machine);
            assert_eq!(
                format!("{:?}", metadata.imports),
                format!("{:?}", image.imports)
            );
            assert_eq!(metadata.high_resolution_aware, flag == 1);
            assert_eq!(
                ScreenPref::Portrait.resolve_image(Some(&image)),
                if flag == 1 { (480, 640) } else { (240, 320) }
            );
        }
        // A real image of this size would allocate 512 MiB during ordinary load.
        put(&mut bytes, 0x178 + 8, 0x2000_0000);
        assert!(
            pocket_pe::file_metadata(&bytes)
                .unwrap()
                .high_resolution_aware
        );
        // Missing raw section bytes must not fabricate a high-resolution marker.
        bytes.truncate(0x500);
        assert!(
            !pocket_pe::file_metadata(&bytes)
                .unwrap()
                .high_resolution_aware
        );
    }

    #[test]
    fn auto_vga_launcher_keeps_its_display_for_an_unmarked_child() {
        for (width, height) in [(640, 480), (480, 640)] {
            let child = ScreenPref::Portrait.for_child_display(width, height);
            assert_eq!(child.resolve_image(None), (width, height));
            for explicit in ScreenPref::ALL
                .into_iter()
                .filter(|p| *p != ScreenPref::Portrait)
            {
                assert_eq!(explicit.for_child_display(width, height), explicit);
            }
        }
        assert_eq!(
            ScreenPref::Portrait.for_child_display(240, 320),
            ScreenPref::Portrait
        );
    }

    #[test]
    fn native_resolution_uses_the_resource_value_and_preserves_explicit_overrides() {
        use pocket_pe::resources::{ResourceEntry, ResourceKey};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("any-name.exe");
        write_pe_importing(&path, &[]);
        let mut image = pocket_pe::load_file(&path).unwrap();
        assert_eq!(ScreenPref::Portrait.resolve_image(Some(&image)), (240, 320));
        let resource = ResourceEntry {
            ty: ResourceKey::Name("CEUX".into()),
            name: ResourceKey::Name("HI_RES_AWARE".into()),
            native_leaves: Vec::new(),
            data_rva: image.sections[0].virtual_address,
            size: 2,
            codepage: 0,
        };
        image.resources.push(resource);
        image.sections[0].data[..2].copy_from_slice(&[1, 0]);
        assert_eq!(ScreenPref::Portrait.resolve_image(Some(&image)), (480, 640));
        for pref in [
            ScreenPref::Qvga,
            ScreenPref::Landscape,
            ScreenPref::VgaLandscape,
            ScreenPref::Hpc,
            ScreenPref::Wqvga,
            ScreenPref::WqvgaLandscape,
            ScreenPref::Wvga,
            ScreenPref::WvgaLandscape,
        ] {
            assert_eq!(pref.resolve_image(Some(&image)), pref.size());
        }
        image.sections[0].data[..2].copy_from_slice(&[0, 0]);
        assert_eq!(ScreenPref::Portrait.resolve_image(Some(&image)), (240, 320));
        assert_eq!(ScreenPref::Portrait.resolve_image(None), (240, 320));
    }

    #[test]
    fn wqvga_screen_preferences_round_trip_with_native_dimensions() {
        for (pref, name, size) in [
            (ScreenPref::Hvga, "hvga", (320, 480)),
            (ScreenPref::Wqvga, "wqvga", (240, 400)),
            (ScreenPref::WqvgaLandscape, "wqvga_landscape", (400, 240)),
        ] {
            let json = serde_json::to_string(&pref).unwrap();
            assert_eq!(json, format!("\"{name}\""));
            assert_eq!(serde_json::from_str::<ScreenPref>(&json).unwrap(), pref);
            assert_eq!(pref.size(), size);
        }
    }

    #[test]
    fn the_handheld_pc_screen_preference_is_480x320() {
        assert_eq!(ScreenPref::Hpc.size(), (480, 320));
        // Round-trips through the manifest, so an existing library
        // keeps the setting across a restart.
        let json = serde_json::to_string(&ScreenPref::Hpc).unwrap();
        assert_eq!(
            serde_json::from_str::<ScreenPref>(&json).unwrap(),
            ScreenPref::Hpc
        );
    }
}

impl LauncherConfig {
    /// One fix per call: used at launch and for explicit Eiffel-mode refresh only.
    pub fn simulated_gps_position(&self) -> Option<(f64, f64)> {
        if !self.gps_fixed_enabled {
            return None;
        }
        if !self.gps_fixed_random {
            return Some((self.gps_fixed_latitude, self.gps_fixed_longitude));
        }
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        Some(eiffel_position(seed))
    }
}

fn eiffel_position(mut seed: u64) -> (f64, f64) {
    fn unit(seed: &mut u64) -> f64 {
        *seed = seed.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = *seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        ((z ^ (z >> 31)) >> 11) as f64 / ((1u64 << 53) as f64)
    }
    let radius = 800.0 * unit(&mut seed).sqrt();
    let bearing = std::f64::consts::TAU * unit(&mut seed);
    let angular = radius / 6_371_000.0;
    let lat = 48.8584_f64.to_radians();
    let lon = 2.2945_f64.to_radians();
    let target_lat = (lat.sin() * angular.cos() + lat.cos() * angular.sin() * bearing.cos()).asin();
    let target_lon = lon
        + (bearing.sin() * angular.sin() * lat.cos())
            .atan2(angular.cos() - lat.sin() * target_lat.sin());
    (target_lat.to_degrees(), target_lon.to_degrees())
}

#[cfg(test)]
mod simulated_gps_tests {
    use super::*;
    #[test]
    fn eiffel_fixes_stay_inside_800_metres_and_manual_values_survive() {
        for seed in 0..1000 {
            let (lat, lon) = eiffel_position(seed);
            let dlat = (lat - 48.8584).to_radians();
            let dlon = (lon - 2.2945).to_radians();
            let a = (dlat / 2.).sin().powi(2)
                + lat.to_radians().cos()
                    * 48.8584_f64.to_radians().cos()
                    * (dlon / 2.).sin().powi(2);
            assert!(2. * 6_371_000. * a.sqrt().asin() <= 800.0001);
        }
        let mut c = LauncherConfig::default();
        assert!(c.simulated_gps_position().is_none());
        c.gps_fixed_enabled = true;
        c.gps_fixed_latitude = 12.;
        c.gps_fixed_longitude = 34.;
        assert_eq!(c.simulated_gps_position(), Some((12., 34.)));
    }
}

/// Use a real label BMP beside the game binary. Reject oversized inputs before decoding.
fn cartridge_artwork(game_dir: &Path, exe: &Path) -> Option<PathBuf> {
    // CoPilot can select a bootstrap EXE above its GZAP application folder,
    // or an EXE below the card BMP. Search only that install's ancestors and
    // a unique immediate GZAP folder; never borrow art from another app card.
    let extracted = game_dir.join("extracted");
    let mut directories = vec![exe.parent()?.to_path_buf()];
    if exe.starts_with(&extracted) {
        let mut parent = exe.parent()?;
        while parent != extracted {
            parent = parent.parent()?;
            directories.push(parent.to_path_buf());
        }
    }
    let mut candidates = Vec::new();
    for directory in directories {
        let mut card_dirs = Vec::new();
        let mut bitmaps = Vec::new();
        for entry in fs::read_dir(&directory)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
            if path.is_dir() && name.starts_with("GZAP") && is_gizmondo_title_id(&name) {
                card_dirs.push(path);
            } else if path.is_file()
                && path
                    .extension()
                    .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("bmp"))
            {
                bitmaps.push(path);
            }
        }
        bitmaps.sort();
        candidates.extend(bitmaps);
        if card_dirs.len() == 1 {
            let mut card_bitmaps: Vec<_> = fs::read_dir(&card_dirs[0])
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .extension()
                            .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("bmp"))
                })
                .collect();
            card_bitmaps.sort();
            candidates.extend(card_bitmaps);
        }
    }
    for path in candidates {
        if fs::metadata(&path).ok()?.len() > 16 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.len() < 26 || &bytes[..2] != b"BM" {
            continue;
        }
        let width = i32::from_le_bytes(bytes[18..22].try_into().ok()?).unsigned_abs();
        let height = i32::from_le_bytes(bytes[22..26].try_into().ok()?).unsigned_abs();
        if width == 0 || height == 0 || width > 2048 || height > 2048 {
            continue;
        }
        let Ok(image) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Bmp) else {
            continue;
        };
        if image
            .save_with_format(game_dir.join("cartridge.png"), image::ImageFormat::Png)
            .is_err()
        {
            continue;
        }
        return Some(PathBuf::from("cartridge.png"));
    }
    None
}

fn import_tree_files(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    fn visit(root: &Path, depth: usize, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
        if depth > 32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Import directory nesting exceeds 32 levels",
            ));
        }
        for item in fs::read_dir(root)? {
            let item = item?;
            let kind = item.file_type()?;
            if !pocket_cab::plain_path_below(root, &item.path(), kind.is_dir()) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Import contains a link or special file",
                ));
            }
            if kind.is_dir() {
                visit(&item.path(), depth + 1, files)?;
            } else if kind.is_file() {
                files.push(item.path());
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    visit(root, 0, &mut files)?;
    files.sort();
    Ok(files)
}

impl LauncherConfig {
    pub fn preset_text(&self, gizmondo: bool) -> Result<String, String> {
        let hex = self.device_identity_hex(gizmondo).0;
        if !hex.len().is_multiple_of(2) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid stored Preset ID".into());
        }
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        if gizmondo {
            if !bytes.len().is_multiple_of(2) {
                return Err("Preset ID is not UTF-16LE text".into());
            }
            let mut words: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            if words.last() == Some(&0) {
                words.pop();
            }
            if words.contains(&0) {
                return Err("Preset ID contains an embedded NUL".into());
            }
            String::from_utf16(&words).map_err(|_| "Preset ID is not UTF-16LE text".into())
        } else {
            if !bytes.is_ascii() || bytes.contains(&0) {
                return Err("Preset ID is not ASCII text".into());
            }
            String::from_utf8(bytes).map_err(|e| e.to_string())
        }
    }

    pub fn set_preset_text(&mut self, gizmondo: bool, text: &str) -> Result<(), String> {
        if text.contains('\0') {
            return Err("Enter a device name without NUL characters".into());
        }
        let bytes: Vec<u8> = if gizmondo {
            text.encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(u16::to_le_bytes)
                .collect()
        } else {
            if !text.is_ascii() {
                return Err("The WinCE device name must contain ASCII characters".into());
            }
            text.as_bytes().to_vec()
        };
        if bytes.len() > 4096 {
            return Err("Device name is too long".into());
        }
        let hex = bytes.iter().map(|b| format!("{b:02X}")).collect();
        if gizmondo {
            self.gizmondo_preset_id = hex;
        } else {
            self.device_preset_id = hex;
        }
        Ok(())
    }

    /// Gizmondo IDs replace, rather than merge with, the general WinCE profile.
    pub fn device_identity_hex(&self, gizmondo: bool) -> (&str, &str) {
        if gizmondo {
            (&self.gizmondo_preset_id, &self.gizmondo_platform_id)
        } else {
            (&self.device_preset_id, &self.device_platform_id)
        }
    }
}

#[cfg(test)]
mod device_identity_config_tests {
    use super::*;
    #[test]
    fn readable_presets_roundtrip_without_changing_guest_bytes() {
        let mut c = LauncherConfig::default();
        assert_eq!(c.preset_text(true).unwrap(), "Gizmondo");
        assert_eq!(c.preset_text(false).unwrap(), "PocketHLE-WinCE");
        c.set_preset_text(false, "").unwrap();
        assert_eq!(c.preset_text(false).unwrap(), "");
        c.set_preset_text(false, "PocketHLE-WinCE").unwrap();
        let original = c.gizmondo_preset_id.clone();
        c.set_preset_text(true, "Gizmondo").unwrap();
        assert_eq!(c.gizmondo_preset_id, original);
        c.set_preset_text(true, "Console é 🚗").unwrap();
        assert_eq!(c.preset_text(true).unwrap(), "Console é 🚗");
        assert!(c.set_preset_text(false, "é").is_err());
        assert!(c.set_preset_text(true, "bad\0name").is_err());
        c.gizmondo_preset_id = "00D8".into();
        assert!(c.preset_text(true).is_err());
    }

    #[test]
    fn gizmondo_dump_default_migrates_once_without_changing_wince_or_future_edits() {
        let dir = tempfile::tempdir().unwrap();
        let config = serde_json::json!({"device_platform_id":"00112233445566778899AABBCCDDEEFF", "gizmondo_platform_id":"112233445566778899AABBCCDDEEFF00"});
        std::fs::write(dir.path().join(CONFIG_FILE_NAME), config.to_string()).unwrap();
        let mut lib = Library::open(dir.path()).unwrap();
        assert_eq!(
            lib.config().gizmondo_platform_id,
            "AD0D71F3E65E5B9A47E4773478FA926B"
        );
        assert_eq!(
            lib.config().device_platform_id,
            "00112233445566778899AABBCCDDEEFF"
        );
        lib.config_mut().gizmondo_platform_id = "ABCDEF".into();
        lib.save().unwrap();
        assert_eq!(
            Library::open(dir.path())
                .unwrap()
                .config()
                .gizmondo_platform_id,
            "ABCDEF"
        );
    }

    #[test]
    fn old_config_defaults_and_profile_overrides_survive_roundtrip() {
        let mut c: LauncherConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(c.gizmondo_preset_id, "470069007A006D006F006E0064006F000000");
        assert!(c.device_platform_id.is_empty());
        c.device_platform_id = "01020304".into();
        c.gizmondo_platform_id = "AABBCCDD".into();
        let c: LauncherConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(
            c.device_identity_hex(false),
            (c.device_preset_id.as_str(), "01020304")
        );
        assert_eq!(
            c.device_identity_hex(true),
            (c.gizmondo_preset_id.as_str(), "AABBCCDD")
        );
    }
}

#[cfg(test)]
mod pocketpc_game_identity_tests {
    use super::*;
    #[test]
    fn old_settings_inherit_and_custom_values_roundtrip() {
        let old: GameSettings = serde_json::from_str("{}").unwrap();
        assert!(
            old.pocketpc_owner_name.is_empty()
                && old.pocketpc_device_name.is_empty()
                && old.pocketpc_device_id.is_empty()
        );
        let custom = GameSettings {
            pocketpc_owner_name: "Élodie".into(),
            pocketpc_device_name: "MyPDA".into(),
            pocketpc_device_id: "0011aAFF".into(),
            ..Default::default()
        };
        custom.validate_pocketpc_identity().unwrap();
        let again: GameSettings =
            serde_json::from_value(serde_json::to_value(&custom).unwrap()).unwrap();
        assert_eq!(again.pocketpc_owner_name, custom.pocketpc_owner_name);
        assert_eq!(again.pocketpc_device_name, custom.pocketpc_device_name);
        assert_eq!(again.pocketpc_device_id, custom.pocketpc_device_id);
    }
    #[test]
    fn malformed_identity_values_are_rejected() {
        for id in ["xyz", "1", "00-ff"] {
            assert!(GameSettings {
                pocketpc_device_id: id.into(),
                ..Default::default()
            }
            .validate_pocketpc_identity()
            .is_err());
        }
        assert!(GameSettings {
            pocketpc_device_name: "é".into(),
            ..Default::default()
        }
        .validate_pocketpc_identity()
        .is_err());
        assert!(GameSettings {
            pocketpc_owner_name: "a\0b".into(),
            ..Default::default()
        }
        .validate_pocketpc_identity()
        .is_err());
    }
}

#[cfg(test)]
mod resource_destination_tests {
    use super::resource_install_dir_matches as matches;
    #[test]
    fn data_only_cab_uses_payload_not_cpu_annotation() {
        use pocket_cab::{CabFile, WinCeInstallFile, WinCeInstallHeader};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.001");
        std::fs::write(&path, b"resource data").unwrap();
        let files = [CabFile {
            short_name: "data.001".into(),
            size: 13,
            extracted_path: path.clone(),
        }];
        let mut header = WinCeInstallHeader {
            structured: true,
            arch: Some(2577),
            files: vec![WinCeInstallFile {
                file_id: 1,
                source: ".001".into(),
                destination: r"\Program Files\Example\Tracks\Extra.dat".into(),
            }],
            ..Default::default()
        };
        for arch in [0, 2577, 4000, 10003] {
            header.arch = Some(arch);
            assert!(super::data_only_cab(&header, &files));
        }
        let setup = dir.path().join("setup.999");
        std::fs::write(&setup, b"MZ setup callback").unwrap();
        let mut with_setup = files.to_vec();
        with_setup.push(CabFile {
            short_name: "setup.999".into(),
            size: 17,
            extracted_path: setup,
        });
        assert!(super::data_only_cab(&header, &with_setup));
        // PE bytes disguised as generated numeric filenames must never be a data-only pack.
        std::fs::write(&path, b"MZ executable payload").unwrap();
        assert!(!super::data_only_cab(&header, &files));
        std::fs::write(&path, b"resource data").unwrap();
        header.files[0].destination = r"\Program Files\Example\Extra.dll".into();
        assert!(!super::data_only_cab(&header, &files));
        header.structured = false;
        assert!(!super::data_only_cab(&header, &files));
    }

    #[test]
    fn bundled_data_cab_preserves_child_folder() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("data.001");
        std::fs::write(&source, b"asset").unwrap();
        let file = pocket_cab::CabFile {
            short_name: "data.001".into(),
            extracted_path: source,
            size: 5,
        };
        let mut header = pocket_cab::WinCeInstallHeader {
            install_dir: Some(r"\Apps\Example\media\".into()),
            files: vec![pocket_cab::WinCeInstallFile {
                source: ".001".into(),
                file_id: 1,
                destination: r"\Apps\Example\media\data.bin".into(),
            }],
            ..Default::default()
        };
        super::align_resource_root(r"\apps\example\", &mut header);
        pocket_cab::materialise_install_header_names(temp.path(), &[file], &header).unwrap();
        assert_eq!(
            std::fs::read(temp.path().join("media/data.bin")).unwrap(),
            b"asset"
        );
        assert!(!temp.path().join("data.bin").exists());
    }

    #[test]
    fn install_registration_preserves_explicit_cab_values() {
        let header = pocket_cab::WinCeInstallHeader {
            provider: Some("Example Publisher".into()),
            app_name: Some("Example App".into()),
            install_dir: Some(r"\Program Files\Example\".into()),
            ..Default::default()
        };
        let mut registry = Vec::new();
        super::register_cab_install_dir(&mut registry, &header);
        assert_eq!(registry.len(), 2);
        assert_eq!(
            registry[0].key,
            r"HKLM\Software\Apps\Example Publisher Example App"
        );
        assert_eq!(
            registry[0].string.as_deref(),
            Some(r"\Program Files\Example")
        );
        assert_eq!(registry[1].name, "InstlDir");
        assert_eq!(registry[1].string, registry[0].string);
        registry[0].key.make_ascii_uppercase();
        registry[0].name.make_ascii_lowercase();
        registry[0].string = Some(r"\Storage Card\Example".into());
        super::register_cab_install_dir(&mut registry, &header);
        assert_eq!(registry.len(), 2);
        assert_eq!(
            registry[0].string.as_deref(),
            Some(r"\Storage Card\Example")
        );
    }

    #[test]
    fn data_packs_match_roots_and_descendants_without_matching_siblings() {
        assert!(matches(r"\Games\Example\", r"\games\EXAMPLE\"));
        assert!(matches(r"\Games\Example", r"\Games\Example\campaign\"));
        assert!(!matches(r"\Games\Example", r"\Games\Example Two\campaign"));
        assert!(!matches(r"\Games\Example", r"\Games\Example\..\Other"));
        assert!(!matches(r"\Games\Example", r"Games\Example"));
        assert!(!matches(r"\", r"\Games\Example"));
    }
}

#[cfg(test)]
#[test]
fn raw_pocketpc_preset_override_validates_and_round_trips() {
    let mut settings: GameSettings = serde_json::from_str("{}").unwrap();
    assert!(settings.pocketpc_preset_id.is_empty());
    assert!(!settings.pocketpc_gapi_columns);
    assert!(settings.pocketpc_oem_info.is_empty());
    assert!(settings.pocketpc_random_seed.is_empty());
    settings.pocketpc_random_seed = "5".into();
    settings.pocketpc_oem_info = "PDA é".into();
    settings.pocketpc_platform_type = "PocketPC".into();
    settings.pocketpc_gapi_columns = true;
    settings.pocketpc_preset_id = "00112233445566778899".into();
    assert!(settings.validate_pocketpc_identity().is_ok());
    let restored: GameSettings =
        serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    assert_eq!(restored.pocketpc_preset_id, settings.pocketpc_preset_id);
    assert_eq!(restored.pocketpc_oem_info, settings.pocketpc_oem_info);
    assert_eq!(restored.pocketpc_random_seed, "5");
    for bad in ["-1", "+1", "4294967296", " 5", "hello"] {
        settings.pocketpc_random_seed = bad.into();
        assert!(settings.validate_pocketpc_identity().is_err());
    }
    settings.pocketpc_random_seed = "5".into();
    assert_eq!(
        restored.pocketpc_platform_type,
        settings.pocketpc_platform_type
    );
    assert!(restored.pocketpc_gapi_columns);
    settings.pocketpc_oem_info = "bad\0name".into();
    assert!(settings.validate_pocketpc_identity().is_err());
    settings.pocketpc_oem_info = "ok".into();
    for invalid in ["0", "GG", "AA BB"] {
        settings.pocketpc_preset_id = invalid.into();
        assert!(settings.validate_pocketpc_identity().is_err());
    }
}

#[test]
fn android_directional_control_size_is_global_and_round_trips() {
    let mut config: LauncherConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(
        config.android_pocketpc_controls_size,
        PocketPcControlsSize::Normal
    );
    config.android_pocketpc_controls_size = PocketPcControlsSize::Big;
    let json = serde_json::to_value(&config).unwrap();
    assert_eq!(json["android_pocketpc_controls_size"], "big");
    let restored: LauncherConfig = serde_json::from_value(json).unwrap();
    assert_eq!(
        restored.android_pocketpc_controls_size,
        PocketPcControlsSize::Big
    );
    assert!(!serde_json::to_value(GameSettings::default())
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("android_pocketpc_controls_size"));
}

#[cfg(test)]
#[test]
fn egl_surface_format_migrates_legacy_settings_and_round_trips() {
    let inherited: GameSettings = serde_json::from_str("{}").unwrap();
    use EglSurfaceFormat::{Auto, Rgb565Only, Rgba8888Only};

    assert_eq!(inherited.egl_surface_format, Auto);
    for (legacy, expected) in [(false, Auto), (true, Rgba8888Only)] {
        let json = format!(r#"{{"pocketpc_egl_rgba8888_only":{legacy}}}"#);
        let settings: GameSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(settings.egl_surface_format, expected);
    }
    for format in [Auto, Rgb565Only, Rgba8888Only] {
        let settings = GameSettings {
            egl_surface_format: format,
            pocketpc_gapi_columns: true,
            ..Default::default()
        };
        let restored: GameSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored, settings);
    }
}
