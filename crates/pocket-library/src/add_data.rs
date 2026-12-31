//! Per-game data additions. Prepare first, confirm conflicts, then publish while
//! sessions are stopped. Staging never modifies the installed game.
use anyhow::{bail, ensure, Context, Result};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::Library;

mod folders;
pub use folders::{create_folder, list_folders};

const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;
pub(crate) const MAX_ENTRIES: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteMode {
    NoOverwrite,
    Merge,
    ReplaceFolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    ApplicationFolder,
    MyDocuments,
    DeviceRoot,
    SdCard,
    FlashDisk,
    FlashDisk2,
    Windows,
}

impl Destination {
    pub fn label(self) -> &'static str {
        match self {
            Self::ApplicationFolder => "Application Folder",
            Self::MyDocuments => "My Documents",
            Self::DeviceRoot => "Device Root",
            Self::SdCard => "SD Card",
            Self::FlashDisk => "Flash Disk",
            Self::FlashDisk2 => "Flash Disk2",
            Self::Windows => "Windows",
        }
    }
}

impl Destination {
    fn gizmondo_volume(self) -> Option<crate::gizmondo_profile::Volume> {
        use crate::gizmondo_profile::{CARD, FLASH, FLASH2, WINDOWS};
        match self {
            Self::FlashDisk => Some(FLASH),
            Self::ApplicationFolder | Self::FlashDisk2 => Some(FLASH2),
            Self::Windows => Some(WINDOWS),
            Self::SdCard => Some(CARD),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct PreparedData {
    game_id: String,
    target: PathBuf,
    destination: Destination,
    folder: String,
    staging: tempfile::TempDir,
    conflicts: Vec<String>,
    replacement: Option<md5::Digest>,
    executables: Vec<String>,
    executable: Option<String>,
}

impl PreparedData {
    pub fn executables(&self) -> &[String] {
        &self.executables
    }

    pub fn choose_executable(&mut self, executable: Option<&str>) -> Result<()> {
        if let Some(path) = executable {
            ensure!(
                self.executables.iter().any(|candidate| candidate == path),
                "Executable is not part of this addition"
            );
        }
        self.executable = executable.map(str::to_owned);
        Ok(())
    }

    pub fn selected_game_id(&self) -> Option<&str> {
        self.executable.as_ref().map(|_| self.game_id.as_str())
    }

    pub fn destination(&self) -> &Path {
        &self.target
    }

    /// Guest-facing folder name, independent of host storage and overlays.
    pub fn destination_label(&self) -> String {
        let root = self.destination.label();
        if self.folder.is_empty() {
            root.to_owned()
        } else {
            format!("{root}/{}", self.folder)
        }
    }

    /// Only confirmed conflicts in fully readable folders can be cleared. Device roots are excluded.
    pub fn can_replace_folder(&self) -> bool {
        self.replacement.is_some()
    }

    pub fn conflicts(&self) -> &[String] {
        &self.conflicts
    }

    /// No game writes occur until this explicit commit. A changed conflict set
    /// invalidates consent rather than silently overwriting additional files.
    pub fn apply(self, library: &mut Library, overwrite: bool) -> Result<()> {
        self.apply_with_mode(
            library,
            if overwrite {
                WriteMode::Merge
            } else {
                WriteMode::NoOverwrite
            },
        )
    }

    pub fn apply_with_mode(self, library: &mut Library, mode: WriteMode) -> Result<()> {
        ensure!(
            mode != WriteMode::ReplaceFolder || self.can_replace_folder(),
            "Folder replacement is unavailable for this selection"
        );
        let _lock = library.lock_current_catalogue()?;
        let location = folders::resolve(library, &self.game_id, self.destination, &self.folder)?;
        ensure!(
            location.target == self.target,
            "Game directory changed; select the data again"
        );
        let content = self.staging.path().join("content");
        let conflicts = location.conflicts(&content)?;
        ensure!(
            conflicts == self.conflicts,
            "Game files changed; select the data again"
        );
        ensure!(
            mode != WriteMode::NoOverwrite || conflicts.is_empty(),
            "Existing files require overwrite confirmation"
        );
        let result = transaction(self.staging, |staging, backup, journal| {
            create_target(&self.target, journal)?;
            if mode == WriteMode::ReplaceFolder {
                let game = library.get(&self.game_id).context("Game not found")?;
                if self.executable.is_none() {
                    if let Ok(executable) = game.launch_path(library.root()).canonicalize() {
                        if let Ok(relative) = executable.strip_prefix(self.target.canonicalize()?) {
                            ensure!(
                                content.join(relative).is_file(),
                                "Choose an imported executable or merge to keep the current one"
                            );
                        }
                    }
                }
                // Check the actual displaced files before publishing. Any mismatch
                // restores them through the same journal as a failed write.
                let displaced = folder_digest(&self.target, Some((backup, journal)))?;
                ensure!(
                    Some(displaced) == self.replacement,
                    "Folder changed; select the data again"
                );
            }
            publish(&content, &self.target, backup, journal)?;
            let Some(selected) = &self.executable else {
                return Ok(None);
            };
            let mut executable = self.target.clone();
            for component in crate::backup::safe_path(selected)?.components() {
                executable = child(&executable, component.as_os_str())?;
            }
            ensure!(executable.is_file(), "Selected executable is missing");
            let game = library.get(&self.game_id).context("Game not found")?;
            let game_directory = library.root().join(game.relative_dir());
            let game_directory = game_directory.as_path();
            // Compare paths in the same form. Windows canonical paths use a
            // verbatim prefix, and the library root can be reached via an alias.
            let relative = executable
                .canonicalize()?
                .strip_prefix(game_directory.canonicalize()?)
                .context("Selected executable is outside its game directory")?
                .to_path_buf();
            let mut catalogue = library.library.clone();
            let game = catalogue
                .games
                .iter_mut()
                .find(|game| game.id == self.game_id)
                .context("Game not found")?;
            game.executable = relative;
            game.settings.import_executable_selected = true;
            crate::apply_import_gpu_default(game, game_directory);
            stage_catalogue(library, &catalogue, &self.game_id, staging, backup, journal)?;
            Ok(Some(catalogue))
        })?;
        if let Some(catalogue) = result {
            *library.saved_catalogue() = serde_json::to_value(&catalogue)?;
            library.library = catalogue;
        }
        Ok(())
    }
}

fn transaction<T>(
    staging: tempfile::TempDir,
    operation: impl FnOnce(&Path, &Path, &mut Vec<Change>) -> Result<T>,
) -> Result<T> {
    let backup = staging.path().join("backup");
    fs::create_dir(&backup)?;
    let mut journal = Vec::new();
    let result = operation(staging.path(), &backup, &mut journal);
    if let Err(error) = &result {
        if let Err(rollback) = rollback(&mut journal) {
            let recovery = staging.keep();
            bail!(
                "{error:#}; rollback failed: {rollback:#}. Recovery files retained at {}",
                recovery.display()
            );
        }
    }
    result
}

fn stage_catalogue(
    library: &Library,
    catalogue: &crate::LibraryFile,
    id: &str,
    staging: &Path,
    backup: &Path,
    journal: &mut Vec<Change>,
) -> Result<()> {
    let game = catalogue
        .games
        .iter()
        .find(|entry| entry.id == id)
        .context("Game not found")?;
    let game_json = staging.join("game.json");
    fs::write(&game_json, serde_json::to_vec_pretty(game)?)?;
    let library_json = staging.join("library.json");
    fs::write(&library_json, serde_json::to_vec_pretty(catalogue)?)?;
    let game_destination = child(
        &library.root().join(game.relative_dir()),
        "game.json".as_ref(),
    )?;
    ensure!(
        !game_destination.exists() || game_destination.is_file(),
        "Invalid game manifest"
    );
    replace(&game_json, &game_destination, backup, journal)?;
    let library_destination = child(library.root(), "library.json".as_ref())?;
    ensure!(library_destination.is_file(), "Invalid library catalogue");
    replace(&library_json, &library_destination, backup, journal)
}

/// Import a removable card into a profile's writable SD Card directory.
/// The caller confirms replacing any existing card before starting the import.
pub fn import_gtshell_card(
    library: &mut Library,
    id: &str,
    source: &Path,
    name: &str,
) -> Result<PathBuf> {
    let game = library
        .get(id)
        .filter(|game| game.is_gizmondo_shell())
        .context("Unknown GTShell profile")?;
    let directory = library.root().join(game.relative_dir());
    let destination = target(library, id, Destination::SdCard)?;
    ensure!(
        !destination.exists() || destination.is_dir(),
        "Invalid SD Card directory"
    );
    let staging = tempfile::Builder::new()
        .prefix(".add-data-")
        .tempdir_in(directory)?;
    let mut content = staging.path().join("content");
    fs::create_dir(&content)?;
    let extension = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("");
    if extension.eq_ignore_ascii_case("zip") {
        unpack(source, &content)?;
        // A launcher pack may wrap its card in a single named folder.
        if let [entry] = sorted_entries(&content)?.as_slice() {
            let directory = entry.path();
            if entry.file_type()?.is_dir()
                && (entry.file_name().eq_ignore_ascii_case("SD Card")
                    || child(&directory, "autorun.exe".as_ref())?.is_file()
                    || child(&directory, "application.exe".as_ref())?.is_file())
            {
                content = directory;
            }
        }
    } else if extension.eq_ignore_ascii_case("vhd") {
        let files = crate::vhd::extract(source, &content)?;
        ensure!(
            files.iter().all(
                |path| path
                    .strip_prefix(&content)
                    .is_ok_and(|relative| relative.components().all(|part| {
                        !pocket_kernel::vfs::Vfs::is_overlay_storage_component(
                            &part.as_os_str().to_string_lossy(),
                        )
                    }))
            ),
            "The SD card contains a reserved filesystem directory"
        );
    } else {
        bail!("Select an SD card ZIP or a fixed FAT VHD");
    }
    ensure!(
        fs::read_dir(&content)?.next().transpose()?.is_some(),
        "The SD card is empty"
    );
    let _lock = library.lock_current_catalogue()?;
    ensure!(
        target(library, id, Destination::SdCard)? == destination,
        "SD Card directory changed"
    );
    let mut catalogue = library.library.clone();
    let game = catalogue
        .games
        .iter_mut()
        .find(|entry| entry.id == id)
        .context("Game not found")?;
    let relative = destination.strip_prefix(library.root())?.to_owned();
    game.settings.storage_card_dir = Some(relative.clone());
    transaction(staging, |staging, backup, journal| {
        create_target(
            destination.parent().context("Missing SD Card parent")?,
            journal,
        )?;
        replace(&content, &destination, backup, journal)?;
        stage_catalogue(library, &catalogue, id, staging, backup, journal)
    })?;
    *library.saved_catalogue() = serde_json::to_value(&catalogue)?;
    library.library = catalogue;
    Ok(relative)
}

/// `name` is the original filename, independently of an Android cache path.
/// ZIP extraction preserves every archive directory; it never strips a wrapper.
pub fn prepare(
    library: &Library,
    id: &str,
    source: &Path,
    name: &str,
    extract: bool,
) -> Result<PreparedData> {
    prepare_at(
        library,
        id,
        source,
        name,
        extract,
        Destination::ApplicationFolder,
    )
}

pub fn prepare_at(
    library: &Library,
    id: &str,
    source: &Path,
    name: &str,
    extract: bool,
    destination: Destination,
) -> Result<PreparedData> {
    prepare_in(library, id, source, name, extract, destination, "")
}

pub fn prepare_in(
    library: &Library,
    id: &str,
    source: &Path,
    name: &str,
    extract: bool,
    destination: Destination,
    folder: &str,
) -> Result<PreparedData> {
    let location = folders::resolve(library, id, destination, folder)?;
    let game = library.get(id).context("Game not found")?;
    let directory = library.root().join(game.relative_dir());
    let staging = tempfile::Builder::new()
        .prefix(".add-data-")
        .tempdir_in(directory)?;
    let content = staging.path().join("content");
    fs::create_dir(&content)?;
    if extract {
        unpack(source, &content)?;
    } else {
        let relative = crate::backup::safe_path(name)?;
        ensure!(
            relative.components().count() == 1,
            "Select a single filename"
        );
        ensure!(fs::metadata(source)?.is_file(), "Select a file");
        pocket_host_fs::copy_data(source, content.join(relative))?;
    }
    let conflicts = location.conflicts(&content)?;
    fn collect(dir: &Path, root: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in sorted_entries(dir)? {
            if entry.file_type()?.is_dir() {
                collect(&entry.path(), root, out)?;
            } else if entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            {
                out.push(
                    entry
                        .path()
                        .strip_prefix(root)?
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
        Ok(())
    }
    let mut executables = Vec::new();
    if !game.is_gizmondo_shell()
        && (destination == Destination::ApplicationFolder
            || (destination == Destination::DeviceRoot && game.is_windows_ce()))
    {
        collect(&content, &content, &mut executables)?;
    }
    let replacement = if !conflicts.is_empty()
        && (destination != Destination::DeviceRoot || !folder.is_empty())
    {
        // An unreadable sibling must not prevent a non-destructive merge.
        folder_digest(&location.target, None).ok()
    } else {
        None
    };
    Ok(PreparedData {
        replacement,
        game_id: id.into(),
        target: location.target,
        destination,
        folder: folder.into(),
        staging,
        conflicts,
        executables,
        executable: None,
    })
}

pub fn is_zip(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

fn target(library: &Library, id: &str, destination: Destination) -> Result<PathBuf> {
    let game = library.get(id).context("Game not found")?;
    let games = library.root().join(game.storage_category());
    let directory = library.root().join(game.relative_dir());
    let extracted = game.extracted_dir(library.root());
    for path in [&games, &directory, &extracted] {
        let ty = fs::symlink_metadata(path)?.file_type();
        ensure!(
            ty.is_dir() && !ty.is_symlink(),
            "Game directory must not be a link: {}",
            path.display()
        );
    }
    ensure!(
        directory.parent() == Some(games.as_path()),
        "Invalid game directory"
    );
    if game.is_gizmondo_shell() {
        let volume = destination
            .gizmondo_volume()
            .context("Select a Gizmondo volume")?;
        let mut path = child(&directory, "saves".as_ref())?;
        for component in Path::new(volume.data).components() {
            path = child(&path, component.as_os_str())?;
        }
        return Ok(path);
    }
    ensure!(
        !matches!(
            destination,
            Destination::FlashDisk | Destination::FlashDisk2 | Destination::Windows
        ),
        "Select a Gizmondo shell profile for this volume"
    );
    if game.is_windows_ce() {
        let mut target = child(&directory, std::ffi::OsStr::new("saves"))?;
        target = child(&target, std::ffi::OsStr::new("fs"))?;
        let suffix = ce_suffix(game, destination)?;
        for part in suffix.components() {
            let std::path::Component::Normal(name) = part else {
                bail!("Invalid CE destination");
            };
            target = child(&target, name)?;
        }
        return Ok(target);
    }
    if destination == Destination::DeviceRoot {
        ensure!(
            !crate::is_gizmondo_game(game, library.root()),
            "Device Root is for Pocket PC and Windows CE"
        );
        // Use the exact host spelling used at launch, even before first boot.
        let root = library.root().canonicalize()?;
        let store = root.join(pocket_kernel::vfs::POCKETPC_OBJECT_STORE);
        match fs::symlink_metadata(&store) {
            Ok(_) => ensure!(
                pocket_cab::plain_path_below(&root, &store, true),
                "Invalid Pocket PC object store"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        return Ok(store);
    }
    if destination == Destination::ApplicationFolder {
        return Ok(extracted.canonicalize()?);
    }
    let directory = directory.canonicalize()?;
    let saves = child(&directory, std::ffi::OsStr::new("saves"))?;
    ensure!(!saves.exists() || saves.is_dir(), "Invalid saves directory");
    if destination == Destination::SdCard {
        ensure!(
            crate::is_gizmondo_game(game, library.root()),
            "SD Card is for Gizmondo games"
        );
        return Ok(saves);
    }
    if !game.my_documents_uses_separate_directory(library.root()) {
        return Ok(saves);
    }
    let documents = child(&saves, std::ffi::OsStr::new("my-documents"))?;
    ensure!(
        !documents.exists() || documents.is_dir(),
        "Invalid My Documents directory"
    );
    Ok(documents)
}

fn ce_suffix(game: &crate::GameEntry, destination: Destination) -> Result<PathBuf> {
    Ok(match destination {
        Destination::DeviceRoot => PathBuf::new(),
        Destination::MyDocuments => PathBuf::from("My Documents"),
        Destination::SdCard
        | Destination::FlashDisk
        | Destination::FlashDisk2
        | Destination::Windows => bail!("Select a Gizmondo profile for this volume"),
        Destination::ApplicationFolder => game
            .executable
            .strip_prefix("extracted")
            .or_else(|_| game.executable.strip_prefix("saves/fs"))
            .map_err(|_| anyhow::anyhow!("Invalid CE executable"))?
            .parent()
            .context("Missing executable folder")?
            .to_path_buf(),
    })
}

/// Resolve like the guest's case-insensitive filesystem on every host. Refuse
/// ambiguous host trees and links instead of following them outside the game.
pub(crate) fn child(parent: &Path, name: &std::ffi::OsStr) -> Result<PathBuf> {
    ensure!(
        !pocket_kernel::vfs::Vfs::is_overlay_storage_component(&name.to_string_lossy()),
        "Reserved filesystem directory"
    );
    let mut matches = Vec::new();
    if parent.is_dir() {
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(&name.to_string_lossy())
            {
                matches.push(entry.path());
            }
        }
    }
    ensure!(
        matches.len() <= 1,
        "Ambiguous filename in {}",
        parent.display()
    );
    let path = matches.pop().unwrap_or_else(|| parent.join(name));
    match fs::symlink_metadata(&path) {
        Ok(meta) => ensure!(
            (meta.is_dir() || meta.is_file()) && !is_reparse_point(&meta),
            "Links and special files are not supported: {}",
            path.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(path)
}

// Windows junctions can look like ordinary directories.
pub(crate) fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn unpack(source: &Path, content: &Path) -> Result<()> {
    unpack_subtree(source, content, None)
}

pub(crate) fn unpack_subtree(source: &Path, content: &Path, prefix: Option<&Path>) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(source)?)?;
    ensure!(
        !zip.has_duplicate_names(),
        "Duplicate ZIP path in central directory"
    );
    ensure!(zip.len() <= MAX_ENTRIES, "Too many ZIP entries");
    let mut seen = std::collections::HashSet::new();
    let mut total = 0u64;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let name = entry.name()?.replace('\\', "/");
        let relative = crate::backup::safe_path(&name)?;
        let relative = if let Some(prefix) = prefix {
            match relative.strip_prefix(prefix) {
                Ok(path) if !path.as_os_str().is_empty() => path,
                _ => continue,
            }
        } else {
            relative.as_path()
        };
        ensure!(
            seen.insert(name.trim_end_matches('/').to_ascii_lowercase()),
            "Duplicate ZIP path: {name}"
        );
        if let Some(mode) = entry.unix_mode() {
            ensure!(
                matches!(mode & 0o170000, 0 | 0o100000 | 0o040000),
                "ZIP links and special files are not supported"
            );
        }
        total = total.checked_add(entry.size()).context("ZIP too large")?;
        ensure!(total <= MAX_BYTES, "ZIP exceeds 64 GiB uncompressed");
        let mut path = content.to_path_buf();
        let parts: Vec<_> = relative.components().collect();
        for (i, part) in parts.iter().enumerate() {
            path = child(&path, part.as_os_str())?;
            if i + 1 < parts.len() || entry.is_dir() {
                fs::create_dir_all(&path)?;
            }
        }
        if !entry.is_dir() {
            let expected = entry.size();
            let mut output = File::options().write(true).create_new(true).open(&path)?;
            let copied = std::io::copy(
                &mut entry.by_ref().take(expected.saturating_add(1)),
                &mut output,
            )?;
            ensure!(copied == expected, "Invalid ZIP entry size: {name}");
        }
    }
    Ok(())
}

// Frame names, types and lengths so that a rename, empty directory or
// same-length edit invalidates consent. Stream file data with bounded depth.
fn folder_digest(
    root: &Path,
    mut displace_to: Option<(&Path, &mut Vec<Change>)>,
) -> Result<md5::Digest> {
    struct Inventory {
        hash: md5::Context,
        entries: usize,
        bytes: u64,
    }
    impl Inventory {
        fn visit(&mut self, path: &Path, name: &std::ffi::OsStr, depth: usize) -> Result<()> {
            ensure!(
                depth <= 128 && self.entries < MAX_ENTRIES,
                "Folder too large"
            );
            self.entries += 1;
            let meta = fs::symlink_metadata(path)?;
            ensure!(!is_reparse_point(&meta), "Cannot replace linked data");
            let name = name.as_encoded_bytes();
            self.hash.consume(name.len().to_le_bytes());
            self.hash.consume(name);
            if meta.is_dir() {
                self.hash.consume(b"D");
                for child in sorted_entries(path)? {
                    self.visit(&child.path(), &child.file_name(), depth + 1)?;
                }
                self.hash.consume(0usize.to_le_bytes());
            } else {
                ensure!(
                    meta.is_file() && meta.len() <= MAX_BYTES - self.bytes,
                    "Invalid or oversized data file"
                );
                self.hash.consume(b"F");
                self.hash.consume(meta.len().to_le_bytes());
                let mut file = File::open(path)?.take(meta.len() + 1);
                let read = std::io::copy(&mut file, &mut self.hash)?;
                ensure!(read == meta.len(), "File changed during inspection");
                self.bytes += read;
            }
            Ok(())
        }
    }

    let mut inventory = Inventory {
        hash: md5::Context::new(),
        entries: 0,
        bytes: 0,
    };
    if root.try_exists()? {
        for entry in sorted_entries(root)? {
            let name = entry.file_name();
            if pocket_kernel::vfs::Vfs::is_overlay_storage_component(&name.to_string_lossy()) {
                continue;
            }
            let mut path = entry.path();
            if let Some((backup, journal)) = &mut displace_to {
                displace(&path, backup, journal)?;
                let Some(Change::Replacement {
                    backup: Some(saved),
                    ..
                }) = journal.last()
                else {
                    bail!("Folder changed; select the data again");
                };
                path = saved.clone();
            }
            inventory.visit(&path, &name, 1)?;
        }
    }
    Ok(inventory.hash.compute())
}

fn sorted_entries(path: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(path)?
        .take(MAX_ENTRIES + 1)
        .collect::<std::io::Result<Vec<_>>>()?;
    ensure!(entries.len() <= MAX_ENTRIES, "Too many directory entries");
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}

fn find_conflicts(content: &Path, target: &Path) -> Result<Vec<String>> {
    fn visit(source: &Path, dest: &Path, root: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in sorted_entries(source)? {
            let path = child(dest, &entry.file_name())?;
            if path.exists() {
                if entry.file_type()?.is_dir() && path.is_dir() {
                    visit(&entry.path(), &path, root, out)?;
                } else {
                    out.push(path.strip_prefix(root)?.to_string_lossy().into_owned());
                }
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(content, target, target, &mut out)?;
    out.sort();
    Ok(out)
}

enum Change {
    Directory(PathBuf),
    Replacement {
        target: PathBuf,
        backup: Option<PathBuf>,
    },
}

fn create_target(path: &Path, journal: &mut Vec<Change>) -> Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let parent = path.parent().context("Missing data destination parent")?;
    create_target(parent, journal)?;
    fs::create_dir(path)?;
    journal.push(Change::Directory(path.to_owned()));
    Ok(())
}

fn publish(source: &Path, dest: &Path, backups: &Path, journal: &mut Vec<Change>) -> Result<()> {
    for entry in sorted_entries(source)? {
        let path = child(dest, &entry.file_name())?;
        if entry.file_type()?.is_dir() && path.is_dir() {
            publish(&entry.path(), &path, backups, journal)?;
            continue;
        }
        replace(&entry.path(), &path, backups, journal)?;
    }
    Ok(())
}

fn replace(source: &Path, path: &Path, backups: &Path, journal: &mut Vec<Change>) -> Result<()> {
    displace(path, backups, journal)?;
    fs::rename(source, path)?;
    Ok(())
}

fn displace(path: &Path, backups: &Path, journal: &mut Vec<Change>) -> Result<()> {
    let backup = if path.exists() {
        let saved = backups.join(journal.len().to_string());
        fs::rename(path, &saved)?;
        Some(saved)
    } else {
        None
    };
    journal.push(Change::Replacement {
        target: path.to_path_buf(),
        backup,
    });
    Ok(())
}

fn rollback(journal: &mut Vec<Change>) -> Result<()> {
    for change in journal.iter().rev() {
        match change {
            Change::Directory(path) => fs::remove_dir(path)?,
            Change::Replacement { target, backup } => {
                if target.is_dir() {
                    fs::remove_dir_all(target)?;
                } else if target.exists() {
                    fs::remove_file(target)?;
                }
                if let Some(backup) = backup {
                    fs::rename(backup, target)?;
                }
            }
        }
    }
    journal.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn library() -> (tempfile::TempDir, Library, PathBuf) {
        library_for(crate::GamePlatform::PocketPc)
    }

    fn library_for(platform: crate::GamePlatform) -> (tempfile::TempDir, Library, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let category = crate::GamePlatform::storage_category(Some(platform));
        let dir = root.path().join(category).join("test/extracted");
        fs::create_dir_all(&dir).unwrap();
        let entry = serde_json::json!({"id":"test", "display_name":"Test", "platform":platform, "executable":"extracted/game.exe", "source_cab":"game.cab"});
        fs::write(
            root.path().join("library.json"),
            serde_json::json!({"games":[entry]}).to_string(),
        )
        .unwrap();
        let library = Library::open(root.path()).unwrap();
        (root, library, dir)
    }

    fn zip(root: &Path, entries: &[(&str, &[u8])]) -> PathBuf {
        let source = root.join("data.zip");
        let mut zip = zip::ZipWriter::new(File::create(&source).unwrap());
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        source
    }

    #[test]
    fn new_folders_are_navigable_and_cannot_replace_files_or_escape() {
        let (root, mut lib, _) = library();
        let dest = Destination::DeviceRoot;
        for name in [
            "",
            "..",
            "a/b",
            "a\\b",
            "c:",
            "aux",
            "bad.",
            "a*",
            ".pockethle-whiteouts",
        ] {
            assert!(create_folder(&lib, "test", dest, "", name).is_err());
        }
        let parent = create_folder(&lib, "test", dest, "", "User Data").unwrap();
        assert!(create_folder(&lib, "test", dest, "", "user data").is_err());
        let leaf = create_folder(&lib, "test", dest, &parent, "Maps").unwrap();
        assert_eq!(leaf, "User Data/Maps");
        assert_eq!(
            list_folders(&lib, "test", dest, "user data").unwrap(),
            ["Maps"]
        );
        let source = root.path().join("level.dat");
        fs::write(&source, b"level").unwrap();
        prepare_in(&lib, "test", &source, "level.dat", false, dest, &leaf)
            .unwrap()
            .apply(&mut lib, false)
            .unwrap();
        assert!(create_folder(&lib, "test", dest, &leaf, "LEVEL.DAT").is_err());
        let file = root
            .path()
            .join(pocket_kernel::vfs::POCKETPC_OBJECT_STORE)
            .join(&leaf)
            .join("level.dat");
        assert_eq!(fs::read(file).unwrap(), b"level");
    }

    #[test]
    fn pocket_pc_device_root_browses_and_merges_without_replacing_the_root() {
        let (root, mut lib, extracted) = library();
        let store = root.path().join(pocket_kernel::vfs::POCKETPC_OBJECT_STORE);
        let dest = Destination::DeviceRoot;
        assert!(list_folders(&lib, "test", dest, "").unwrap().is_empty());
        let source = zip(
            root.path(),
            &[("Data/Maps/old", b"v1"), ("tool.exe", b"data")],
        );
        let prepare =
            |lib: &Library| prepare_at(lib, "test", &source, "data.zip", true, dest).unwrap();
        let mut pending = prepare(&lib);
        assert!(pending.executables().is_empty());
        assert!(pending.choose_executable(Some("tool.exe")).is_err());
        assert!(!store.exists());
        pending.apply(&mut lib, false).unwrap();
        assert_eq!(list_folders(&lib, "test", dest, "").unwrap(), ["Data"]);
        assert_eq!(list_folders(&lib, "test", dest, "data").unwrap(), ["Maps"]);
        assert!(!extracted.join("tool.exe").exists());
        zip(root.path(), &[("data/maps/old", b"v2")]);
        let pending = prepare(&lib);
        assert_eq!(pending.conflicts().len(), 1);
        assert!(!pending.can_replace_folder());
        assert!(pending
            .apply_with_mode(&mut lib, WriteMode::ReplaceFolder)
            .is_err());
        let maps = store.join("Data/Maps");
        assert_eq!(fs::read(maps.join("old")).unwrap(), b"v1");
        prepare(&lib).apply(&mut lib, true).unwrap();
        assert_eq!(fs::read(maps.join("old")).unwrap(), b"v2");
        zip(root.path(), &[("Data", b"file")]);
        assert!(prepare_at(&lib, "test", &source, "data.zip", true, dest).is_err());
        for path in ["..", ".", "/", "Data/..", "Data//Maps"] {
            assert!(list_folders(&lib, "test", dest, path).is_err());
        }
        fs::write(maps.join("obsolete"), b"remove").unwrap();
        zip(root.path(), &[("old", b"v3")]);
        let pending =
            prepare_in(&lib, "test", &source, "data.zip", true, dest, "data/maps").unwrap();
        assert!(pending.can_replace_folder());
        pending
            .apply_with_mode(&mut lib, WriteMode::ReplaceFolder)
            .unwrap();
        assert!(!maps.join("obsolete").exists());
        assert_eq!(fs::read(maps.join("old")).unwrap(), b"v3");
        assert_eq!(fs::read(store.join("tool.exe")).unwrap(), b"data");
    }

    #[test]
    fn pocket_pc_documents_override_shared_files_without_modifying_them() {
        let (root, mut lib, _) = library();
        let shared = root.path().join(pocket_kernel::vfs::POCKETPC_OBJECT_STORE);
        let docs = lib
            .get("test")
            .unwrap()
            .save_dir(root.path())
            .join("my-documents");
        let archive = zip(root.path(), &[("My Documents/settings.ini", b"shared")]);
        prepare_at(
            &lib,
            "test",
            &archive,
            "data.zip",
            true,
            Destination::DeviceRoot,
        )
        .unwrap()
        .apply(&mut lib, false)
        .unwrap();
        let mut vfs = pocket_kernel::vfs::Vfs::new();
        vfs.mount_filesystem("\\", &shared);
        vfs.mount_isolated_save_dir(r"\My Documents", &docs);
        let file = r"\My Documents\settings.ini";
        let original = shared.join("My Documents/settings.ini");
        assert_eq!(vfs.resolve(file).unwrap(), original);
        let source = root.path().join("settings.ini");
        fs::write(&source, b"private").unwrap();
        prepare_at(
            &lib,
            "test",
            &source,
            "settings.ini",
            false,
            Destination::MyDocuments,
        )
        .unwrap()
        .apply(&mut lib, false)
        .unwrap();
        assert_eq!(vfs.resolve(file).unwrap(), docs.join("settings.ini"));
        assert_eq!(fs::read(original).unwrap(), b"shared");
    }

    #[test]
    fn device_root_rejects_gizmondo_profiles() {
        for platform in [
            crate::GamePlatform::Gizmondo,
            crate::GamePlatform::GizmondoShell,
        ] {
            let (_root, lib, _) = library_for(platform);
            assert!(list_folders(&lib, "test", Destination::DeviceRoot, "").is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn device_root_rechecks_links_before_committing() {
        use std::os::unix::fs::symlink;
        let (root, mut lib, dir) = library();
        let store = root.path().join(pocket_kernel::vfs::POCKETPC_OBJECT_STORE);
        let dest = Destination::DeviceRoot;
        symlink(&dir, &store).unwrap();
        assert!(list_folders(&lib, "test", dest, "").is_err());
        fs::remove_file(&store).unwrap();
        fs::create_dir_all(store.join("Data")).unwrap();
        let source = root.path().join("source");
        fs::write(&source, b"data").unwrap();
        let pending = prepare_in(&lib, "test", &source, "new", false, dest, "Data").unwrap();
        fs::remove_dir(store.join("Data")).unwrap();
        symlink(&dir, store.join("Data")).unwrap();
        assert!(create_folder(&lib, "test", dest, "Data", "new").is_err());
        assert!(!dir.join("new").exists());
        assert!(pending.apply(&mut lib, false).is_err());
        assert!(!dir.join("new").exists());
    }

    #[test]
    fn replacement_rechecks_unrelated_files_and_rolls_back() {
        let (root, mut lib, _) = library();
        let dest = Destination::DeviceRoot;
        let dir = root
            .path()
            .join(pocket_kernel::vfs::POCKETPC_OBJECT_STORE)
            .join("Data");
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::write(dir.join("old"), b"v1").unwrap();
        let source = zip(root.path(), &[("old", b"v2")]);
        let prepare = |lib: &Library| {
            prepare_in(lib, "test", &source, "data.zip", true, dest, "Data").unwrap()
        };
        for name in ["new", "nested/save", "nested/save"] {
            let pending = prepare(&lib);
            assert!(pending.can_replace_folder());
            let bytes = if dir.join(name).exists() {
                b"bb"
            } else {
                b"aa"
            };
            fs::write(dir.join(name), bytes).unwrap();
            assert!(pending
                .apply_with_mode(&mut lib, WriteMode::ReplaceFolder)
                .is_err());
            assert_eq!(fs::read(dir.join(name)).unwrap(), bytes);
            assert_eq!(fs::read(dir.join("old")).unwrap(), b"v1");
        }
        let pending = prepare(&lib);
        fs::write(dir.join("new"), b"keep").unwrap();
        pending.apply(&mut lib, true).unwrap();
        assert_eq!(fs::read(dir.join("new")).unwrap(), b"keep");
        assert_eq!(fs::read(dir.join("old")).unwrap(), b"v2");
    }

    #[test]
    fn replace_folder_only_clears_the_selected_writable_directory() {
        let (root, mut library, extracted) = library_for(crate::GamePlatform::GizmondoShell);
        let card = extracted.parent().unwrap().join("saves/cards/sd-card");
        let selected = card.join("folder");
        fs::create_dir_all(selected.join("old")).unwrap();
        fs::write(selected.join("Data.bin"), b"old").unwrap();
        fs::write(selected.join("old/keep-out"), b"removed").unwrap();
        fs::write(card.join("sibling"), b"kept").unwrap();
        fs::create_dir_all(extracted.join("SD Card/folder")).unwrap();
        fs::write(extracted.join("SD Card/folder/stock"), b"read-only").unwrap();
        let source = zip(root.path(), &[("data.bin", b"new"), ("other", b"new")]);
        let pending = prepare_in(
            &library,
            "test",
            &source,
            "data.zip",
            true,
            Destination::SdCard,
            "folder",
        )
        .unwrap();
        pending
            .apply_with_mode(&mut library, WriteMode::ReplaceFolder)
            .unwrap();
        assert_eq!(fs::read(selected.join("data.bin")).unwrap(), b"new");
        assert!(!selected.join("old").exists());
        assert!(card.join("sibling").is_file());
        assert!(extracted.join("SD Card/folder/stock").is_file());
    }

    #[test]
    fn card_import_uses_writable_card_and_keeps_old_card_on_invalid_input() {
        let (root, mut library, extracted) = library_for(crate::GamePlatform::GizmondoShell);
        let card = extracted.parent().unwrap().join("saves/cards/sd-card");
        fs::create_dir_all(&card).unwrap();
        fs::write(card.join("old"), b"old card").unwrap();
        let invalid = zip(root.path(), &[("../escape", b"bad zip")]);
        assert!(import_gtshell_card(&mut library, "test", &invalid, "card.zip").is_err());
        assert!(card.join("old").is_file());
        let source = zip(
            root.path(),
            &[
                ("Revolution/Autorun.exe", b"app"),
                ("Revolution/Games/data", b"data"),
            ],
        );
        import_gtshell_card(&mut library, "test", &source, "card.zip").unwrap();
        let reopened = Library::open(root.path()).unwrap();
        assert_eq!(
            reopened
                .get("test")
                .unwrap()
                .gizmondo_storage_card_root(root.path()),
            card
        );
        assert!(card.join("Autorun.exe").is_file());
        assert!(card.join("Games/data").is_file());
        assert!(!card.join("old").exists());
        assert!(!card.join("Revolution").exists());
    }

    #[test]
    fn file_is_staged_and_cancel_or_missing_consent_never_writes_game() {
        let (root, mut lib, dir) = library();
        fs::write(dir.join("Data.bin"), b"old").unwrap();
        let source = root.path().join("source");
        fs::write(&source, b"new").unwrap();
        let pending = prepare(&lib, "test", &source, "data.bin", false).unwrap();
        assert_eq!(pending.conflicts(), &["Data.bin"]);
        assert_eq!(fs::read(dir.join("Data.bin")).unwrap(), b"old");
        drop(pending); // Cancel.
        assert_eq!(fs::read(dir.join("Data.bin")).unwrap(), b"old");
        assert!(prepare(&lib, "test", &source, "data.bin", false)
            .unwrap()
            .apply(&mut lib, false)
            .is_err());
        assert_eq!(fs::read(dir.join("Data.bin")).unwrap(), b"old");
        prepare(&lib, "test", &source, "data.bin", false)
            .unwrap()
            .apply(&mut lib, true)
            .unwrap();
        assert_eq!(fs::read(dir.join("Data.bin")).unwrap(), b"new");
        // Windows resolves either spelling to the same file. Inspect the
        // stored name to verify that replacing data preserves its casing.
        assert!(fs::read_dir(&dir)
            .unwrap()
            .all(|entry| entry.unwrap().file_name().to_str() != Some("data.bin")));
    }

    #[test]
    fn my_documents_preserves_zip_folders_without_offering_executables() {
        let (root, mut lib, extracted) = library();
        let source = zip(
            root.path(),
            &[("test/game.exe", b"data"), ("test/racer.gba", b"rom")],
        );
        let pending = prepare_at(
            &lib,
            "test",
            &source,
            "data.zip",
            true,
            Destination::MyDocuments,
        )
        .unwrap();
        let documents = extracted.parent().unwrap().join("saves/my-documents");
        assert!(pending.executables().is_empty());
        assert!(!documents.exists());
        pending.apply(&mut lib, false).unwrap();
        assert_eq!(fs::read(documents.join("test/racer.gba")).unwrap(), b"rom");
        assert_eq!(fs::read(documents.join("test/game.exe")).unwrap(), b"data");
        assert!(!extracted.join("test").exists());
        let pending = prepare_at(
            &lib,
            "test",
            &source,
            "data.zip",
            true,
            Destination::MyDocuments,
        )
        .unwrap();
        assert_eq!(pending.conflicts().len(), 2);
        assert!(pending.apply(&mut lib, false).is_err());
    }

    #[test]
    fn selected_subfolder_is_required_and_zip_paths_stay_inside_it() {
        let (root, mut lib, dir) = library();
        fs::create_dir_all(dir.join("Assets/Maps")).unwrap();
        fs::write(dir.join("Assets/ignore.txt"), b"file").unwrap();
        let destination = Destination::ApplicationFolder;
        assert_eq!(
            list_folders(&lib, "test", destination, "").unwrap(),
            ["Assets"]
        );
        assert_eq!(
            list_folders(&lib, "test", destination, "assets").unwrap(),
            ["Maps"]
        );
        let archive = zip(root.path(), &[("Pack/level.dat", b"level")]);
        for invalid in ["../outside", "Assets/ignore.txt", "Assets/Missing"] {
            assert!(prepare_in(
                &lib,
                "test",
                &archive,
                "data.zip",
                true,
                destination,
                invalid
            )
            .is_err());
        }
        let pending = prepare_in(
            &lib,
            "test",
            &archive,
            "data.zip",
            true,
            destination,
            "assets/maps",
        )
        .unwrap();
        assert_eq!(
            pending.destination_label(),
            "Application Folder/assets/maps"
        );
        pending.apply(&mut lib, false).unwrap();
        assert_eq!(
            fs::read(dir.join("Assets/Maps/Pack/level.dat")).unwrap(),
            b"level"
        );
        assert!(!dir.join("Pack").exists());
        assert!(list_folders(&lib, "test", Destination::SdCard, "").is_err());
    }

    #[test]
    fn gizmondo_card_browse_and_write_share_the_guest_mount() {
        let (root, mut lib, card) = library_for(crate::GamePlatform::Gizmondo);
        fs::create_dir(card.join("Levels")).unwrap();
        fs::write(card.join("Levels/demo.exe"), b"original").unwrap();
        let dest = Destination::SdCard;
        assert_eq!(
            list_folders(&lib, "test", dest, "").unwrap(),
            ["Game", "Levels"]
        );
        assert_eq!(
            list_folders(&lib, "test", dest, "Game").unwrap(),
            ["Levels"]
        );
        let source = root.path().join("source");
        fs::write(&source, b"updated").unwrap();
        let pending = prepare_in(
            &lib,
            "test",
            &source,
            "demo.exe",
            false,
            dest,
            "game/levels",
        )
        .unwrap();
        assert!(pending.executables().is_empty());
        assert_eq!(pending.conflicts(), &["demo.exe"]);
        assert!(pending.apply(&mut lib, false).is_err());
        prepare_in(
            &lib,
            "test",
            &source,
            "demo.exe",
            false,
            dest,
            "game/levels",
        )
        .unwrap()
        .apply(&mut lib, true)
        .unwrap();
        assert_eq!(fs::read(card.join("Levels/demo.exe")).unwrap(), b"original");
        let game = lib.get("test").unwrap();
        let mut vfs = pocket_kernel::vfs::Vfs::default();
        for (prefix, lower, upper) in game.gizmondo_card_layers(root.path()) {
            vfs.mount_read_only(&prefix, lower);
            vfs.mount_save_dir(&prefix, upper);
        }
        for alias in ["SD Card", "Storage Card"] {
            assert_eq!(
                vfs.read_file_bytes(&format!(r"\{alias}\Game\Levels\demo.exe"), 64)
                    .unwrap(),
                b"updated"
            );
        }
    }

    #[test]
    fn ce_document_browser_merges_image_and_writable_directories() {
        let (root, mut lib, image) = library_for(crate::GamePlatform::WindowsCe);
        let saves = lib.get("test").unwrap().save_dir(root.path()).join("fs");
        fs::create_dir_all(image.join("My Documents/Original")).unwrap();
        fs::create_dir_all(saves.join("My Documents/Private")).unwrap();
        let dest = Destination::MyDocuments;
        assert_eq!(
            list_folders(&lib, "test", dest, "").unwrap(),
            ["Original", "Private"]
        );
        assert!(create_folder(&lib, "test", dest, "", "ORIGINAL").is_err());
        create_folder(&lib, "test", dest, "Original", "Private").unwrap();
        assert!(saves.join("My Documents/Original/Private").is_dir());
        assert!(!image.join("My Documents/Original/Private").exists());
        let source = root.path().join("source");
        fs::write(&source, b"document").unwrap();
        prepare_in(&lib, "test", &source, "note.txt", false, dest, "Original")
            .unwrap()
            .apply(&mut lib, false)
            .unwrap();
        assert_eq!(
            fs::read(saves.join("My Documents/Original/note.txt")).unwrap(),
            b"document"
        );
        assert!(!image.join("My Documents/Original/note.txt").exists());
    }

    #[test]
    fn zip_copy_and_extraction_preserve_structure_and_merge_unrelated_files() {
        let (root, mut lib, dir) = library();
        fs::create_dir(dir.join("assets")).unwrap();
        fs::write(dir.join("assets/keep"), b"keep").unwrap();
        fs::write(dir.join("assets/old"), b"old").unwrap();
        let source = zip(
            root.path(),
            &[("assets/old", b"new"), ("assets/sub/new", b"added")],
        );
        let pending = prepare(&lib, "test", &source, "DATA.ZIP", true).unwrap();
        assert_eq!(
            pending
                .conflicts()
                .iter()
                .map(|name| PathBuf::from(name.as_str()))
                .collect::<Vec<_>>(),
            vec![PathBuf::from("assets/old")]
        );
        assert!(!dir.join("assets/sub").exists());
        pending.apply(&mut lib, true).unwrap();
        assert_eq!(fs::read(dir.join("assets/keep")).unwrap(), b"keep");
        assert_eq!(fs::read(dir.join("assets/old")).unwrap(), b"new");
        assert_eq!(fs::read(dir.join("assets/sub/new")).unwrap(), b"added");
        prepare(&lib, "test", &source, "DATA.ZIP", false)
            .unwrap()
            .apply(&mut lib, false)
            .unwrap();
        assert_eq!(
            fs::read(dir.join("DATA.ZIP")).unwrap(),
            fs::read(source).unwrap()
        );
    }

    #[test]
    fn file_directory_conflicts_require_consent_before_any_installation() {
        let (root, mut lib, dir) = library();
        fs::write(dir.join("assets"), b"file").unwrap();
        fs::create_dir(dir.join("replace")).unwrap();
        fs::write(dir.join("replace/old"), b"old").unwrap();
        let source = zip(root.path(), &[("assets/new", b"new"), ("replace", b"file")]);
        let pending = prepare(&lib, "test", &source, "data.zip", true).unwrap();
        assert_eq!(pending.conflicts(), &["assets", "replace"]);
        pending.apply(&mut lib, true).unwrap();
        assert_eq!(fs::read(dir.join("assets/new")).unwrap(), b"new");
        assert_eq!(fs::read(dir.join("replace")).unwrap(), b"file");
    }

    #[test]
    fn changed_conflicts_invalidate_confirmation_including_new_collisions() {
        let (root, mut lib, dir) = library();
        let source = zip(root.path(), &[("one", b"1"), ("two", b"2")]);
        let pending = prepare(&lib, "test", &source, "data.zip", true).unwrap();
        fs::write(dir.join("two"), b"other").unwrap();
        assert!(pending.apply(&mut lib, true).is_err());
        assert!(!dir.join("one").exists());
        assert_eq!(fs::read(dir.join("two")).unwrap(), b"other");
    }

    #[test]
    fn unsafe_or_ambiguous_zip_never_writes_destination() {
        for names in [
            vec!["../outside"],
            vec!["/absolute"],
            vec!["C:/drive"],
            vec!["NUL"],
            vec!["a", "A"],
            vec!["a", "a/b"],
        ] {
            let (root, lib, dir) = library();
            let entries: Vec<_> = names
                .iter()
                .map(|name| (*name, b"data".as_slice()))
                .collect();
            let source = zip(root.path(), &entries);
            assert!(
                prepare(&lib, "test", &source, "data.zip", true).is_err(),
                "{names:?}"
            );
            assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        }
    }

    #[test]
    fn failed_publish_rolls_back_files_and_replaced_directories() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("dest");
        let source = root.path().join("source");
        let backup = root.path().join("backup");
        for path in [&dest, &source, &backup] {
            fs::create_dir(path).unwrap();
        }
        fs::create_dir(dest.join("a")).unwrap();
        fs::write(dest.join("a/old"), b"old").unwrap();
        fs::write(source.join("a"), b"new").unwrap();
        let mut journal = Vec::new();
        publish(&source, &dest, &backup, &mut journal).unwrap();
        let nested = dest.join("new/folder");
        create_target(&nested, &mut journal).unwrap();
        rollback(&mut journal).unwrap();
        assert_eq!(fs::read(dest.join("a/old")).unwrap(), b"old");
        assert!(!dest.join("new").exists());
    }

    #[test]
    fn executable_choice_updates_both_manifests_and_reopens() {
        let (root, mut lib, dir) = library();
        let source = zip(
            root.path(),
            &[("bin/new.exe", b"exe"), ("other.EXE", b"other")],
        );
        let mut pending = prepare(&lib, "test", &source, "data.zip", true).unwrap();
        assert_eq!(pending.executables(), &["bin/new.exe", "other.EXE"]);
        assert!(pending.choose_executable(Some("outside.exe")).is_err());
        pending.choose_executable(Some("bin/new.exe")).unwrap();
        pending.apply(&mut lib, false).unwrap();
        assert_eq!(
            lib.get("test").unwrap().executable,
            PathBuf::from("extracted/bin/new.exe")
        );
        let manifest: crate::GameEntry =
            serde_json::from_slice(&fs::read(dir.parent().unwrap().join("game.json")).unwrap())
                .unwrap();
        assert_eq!(manifest.executable, lib.get("test").unwrap().executable);
        let reopened = Library::open(root.path()).unwrap();
        assert_eq!(
            reopened.get("test").unwrap().executable,
            manifest.executable
        );
    }

    #[test]
    fn single_executable_is_optional_and_preserves_original_filename() {
        let (root, mut lib, dir) = library();
        let source = root.path().join("source.tmp");
        fs::write(&source, b"exe").unwrap();
        let pending = prepare(&lib, "test", &source, "My Game.EXE", false).unwrap();
        assert_eq!(pending.executables(), &["My Game.EXE"]);
        pending.apply(&mut lib, false).unwrap();
        assert_eq!(
            lib.get("test").unwrap().executable,
            PathBuf::from("extracted/game.exe")
        );
        assert_eq!(fs::read(dir.join("My Game.EXE")).unwrap(), b"exe");
        let mut pending = prepare(&lib, "test", &source, "New.EXE", false).unwrap();
        pending.choose_executable(Some("New.EXE")).unwrap();
        pending.apply(&mut lib, false).unwrap();
        assert_eq!(
            lib.get("test").unwrap().executable,
            PathBuf::from("extracted/New.EXE")
        );
    }

    #[cfg(unix)]
    #[test]
    fn executable_choice_is_relative_when_library_root_is_aliased() {
        let (root, _, _) = library();
        let alias_dir = tempfile::tempdir().unwrap();
        let alias = alias_dir.path().join("library");
        std::os::unix::fs::symlink(root.path(), &alias).unwrap();
        let mut library = Library::open(&alias).unwrap();
        let source = zip(root.path(), &[("bin/new.exe", b"exe")]);
        let mut pending = prepare(&library, "test", &source, "data.zip", true).unwrap();
        pending.choose_executable(Some("bin/new.exe")).unwrap();
        pending.apply(&mut library, false).unwrap();
        assert_eq!(
            library.get("test").unwrap().executable,
            PathBuf::from("extracted/bin/new.exe")
        );
    }

    #[test]
    fn metadata_failure_restores_game_data_and_first_manifest() {
        let (root, mut lib, dir) = library();
        let game_json = dir.parent().unwrap().join("game.json");
        fs::write(&game_json, b"original manifest").unwrap();
        fs::write(dir.join("new.exe"), b"old exe").unwrap();
        let source = zip(root.path(), &[("new.exe", b"new exe"), ("added", b"new")]);
        let mut pending = prepare(&lib, "test", &source, "data.zip", true).unwrap();
        pending.choose_executable(Some("new.exe")).unwrap();
        // Force rejection at the second metadata write, after the first has been
        // published. This also verifies rollback of both replaced and new files.
        fs::remove_file(root.path().join("library.json")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.path().join("missing"),
            root.path().join("library.json"),
        )
        .unwrap();
        #[cfg(not(unix))]
        {
            fs::create_dir(root.path().join("library.json")).unwrap();
            fs::write(root.path().join("library.json/no-remove"), b"x").unwrap();
        }
        // A directory is not a valid manifest either; production rejects it.
        assert!(pending.apply(&mut lib, true).is_err());
        assert_eq!(fs::read(&game_json).unwrap(), b"original manifest");
        assert_eq!(fs::read(dir.join("new.exe")).unwrap(), b"old exe");
        assert!(!dir.join("added").exists());
        assert_eq!(
            lib.get("test").unwrap().executable,
            PathBuf::from("extracted/game.exe")
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_destinations_are_rejected() {
        let (root, lib, dir) = library();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.join("link")).unwrap();
        let source = zip(root.path(), &[("link/new", b"new")]);
        assert!(prepare(&lib, "test", &source, "data.zip", true).is_err());
        assert!(!outside.path().join("new").exists());
    }
}
