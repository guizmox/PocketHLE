use super::{child, find_conflicts, sorted_entries, target, Destination, Library};
use anyhow::{ensure, Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

struct Layer {
    /// Mount point relative to the selected destination, using guest spelling.
    prefix: Vec<String>,
    upper: PathBuf,
    lower: Option<PathBuf>,
}

pub(super) struct Location {
    pub(super) target: PathBuf,
    device_root: bool,
    visible: Vec<PathBuf>,
    mount_children: Vec<String>,
}

impl Location {
    pub(super) fn conflicts(&self, content: &Path) -> Result<Vec<String>> {
        let mut conflicts = BTreeMap::new();
        for path in &self.visible {
            for name in find_conflicts(content, path)? {
                // Merge must not clear a directory by replacing it with a file.
                ensure!(
                    !self.device_root || !path.join(&name).is_dir(),
                    "Cannot replace a device directory with a file: {name}"
                );
                conflicts.entry(name.to_ascii_lowercase()).or_insert(name);
            }
        }
        Ok(conflicts.into_values().collect())
    }
}

/// Create one child in the writable layer and return its relative browser path.
/// A folder created here survives cancellation of the subsequent file import.
pub fn create_folder(
    library: &Library,
    id: &str,
    destination: Destination,
    folder: &str,
    name: &str,
) -> Result<String> {
    ensure!(
        !name.trim().is_empty()
            && !name.contains(['/', '\\', '<', '>', '"', '|', '?', '*'])
            && !name.chars().any(char::is_control)
            && name.encode_utf16().count() <= 255,
        "Invalid folder name"
    );
    crate::backup::safe_path(name).context("Invalid folder name")?;
    let _lock = library.lock_current_catalogue()?;
    let parent = resolve(library, id, destination, folder)?;
    ensure!(
        !parent
            .mount_children
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(name)),
        "Folder already exists"
    );
    for layer in &parent.visible {
        ensure!(
            !child(layer, name.as_ref())?.try_exists()?,
            "File or folder already exists"
        );
    }
    let path = child(&parent.target, name.as_ref())?;
    let mut journal = Vec::new();
    if let Err(error) = super::create_target(&parent.target, &mut journal)
        .and_then(|()| fs::create_dir(path).context("Could not create folder"))
    {
        super::rollback(&mut journal).context("Could not roll back folder creation")?;
        return Err(error);
    }
    Ok(if folder.is_empty() {
        name.into()
    } else {
        format!("{}/{name}", folder.trim_end_matches('/'))
    })
}

/// List existing subdirectories in the selected destination. A folder path
/// uses forward slashes relative to the destination; the empty path is its root.
pub fn list_folders(
    library: &Library,
    id: &str,
    destination: Destination,
    folder: &str,
) -> Result<Vec<String>> {
    let location = resolve(library, id, destination, folder)?;
    let mut directories = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for path in &location.visible {
        if !path.is_dir() {
            continue;
        }
        for entry in sorted_entries(path)? {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if pocket_kernel::vfs::Vfs::is_overlay_storage_component(&name) {
                continue;
            }
            let key = name.to_ascii_lowercase();
            if seen.insert(key.clone())
                && entry.file_type()?.is_dir()
                && !super::is_reparse_point(&entry.metadata()?)
                && crate::backup::safe_path(&name).is_ok()
            {
                directories.insert(key, name);
            }
        }
    }
    for name in location.mount_children {
        directories.entry(name.to_ascii_lowercase()).or_insert(name);
    }
    Ok(directories.into_values().collect())
}

pub(super) fn resolve(
    library: &Library,
    id: &str,
    destination: Destination,
    folder: &str,
) -> Result<Location> {
    let parts: Vec<_> = if folder.is_empty() {
        Vec::new()
    } else {
        crate::backup::safe_path(folder)?;
        folder.trim_end_matches('/').split('/').collect()
    };
    let mut layers = layers(library, id, destination)?;
    layers.sort_by_key(|layer| std::cmp::Reverse(layer.prefix.len()));

    let mut primary = None;
    let mut is_mount = false;
    let mut visible = Vec::new();
    let mut mount_children = Vec::new();
    for layer in layers {
        if parts.len() < layer.prefix.len() {
            if matches_prefix(&parts, &layer.prefix[..parts.len()]) {
                mount_children.push(layer.prefix[parts.len()].clone());
            }
            continue;
        }
        if !matches_prefix(&parts, &layer.prefix) {
            continue;
        }
        let suffix = &parts[layer.prefix.len()..];
        is_mount |= suffix.is_empty();
        let upper = descendants(&layer.upper, suffix)?;
        let lower = layer
            .lower
            .map(|path| descendants(&path, suffix))
            .transpose()?;
        primary.get_or_insert_with(|| upper.clone());
        for path in std::iter::once(upper).chain(lower) {
            if path.exists() {
                if visible.is_empty() {
                    ensure!(path.is_dir(), "Destination folder is a file");
                }
                if path.is_dir() {
                    visible.push(path);
                }
            }
        }
    }
    let target = primary.context("Invalid data destination")?;
    ensure!(
        !target.exists() || target.is_dir(),
        "Destination folder is a file"
    );
    ensure!(
        is_mount || !visible.is_empty() || !mount_children.is_empty(),
        "Destination folder no longer exists"
    );
    Ok(Location {
        device_root: destination == Destination::DeviceRoot && parts.is_empty(),
        target,
        visible,
        mount_children,
    })
}

fn matches_prefix(path: &[&str], prefix: &[String]) -> bool {
    path.iter()
        .zip(prefix)
        .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

fn descendants(base: &Path, suffix: &[&str]) -> Result<PathBuf> {
    let mut path = base.to_owned();
    for name in suffix {
        path = child(&path, name.as_ref())?;
    }
    Ok(path)
}

fn layers(library: &Library, id: &str, destination: Destination) -> Result<Vec<Layer>> {
    let upper = target(library, id, destination)?;
    let game = library.get(id).context("Game not found")?;
    if game.is_gizmondo_shell() {
        let volume = destination
            .gizmondo_volume()
            .context("Select a Gizmondo volume")?;
        let lower = if destination == Destination::SdCard {
            game.gizmondo_storage_card_root(library.root())
        } else {
            child(&game.extracted_dir(library.root()), volume.archive.as_ref())?
        };
        let lower = if lower == upper {
            None
        } else {
            read_only_directory(lower)?
        };
        return Ok(vec![Layer {
            prefix: Vec::new(),
            upper,
            lower,
        }]);
    }
    if destination == Destination::SdCard {
        return game
            .gizmondo_card_layers(library.root())
            .into_iter()
            .filter_map(|(prefix, lower, backing)| {
                let mut parts = prefix.split(['\\', '/']).filter(|part| !part.is_empty());
                parts.next()?.eq_ignore_ascii_case("SD Card").then(|| {
                    let prefix = parts.map(str::to_owned).collect();
                    let relative = backing.strip_prefix(game.save_dir(library.root()))?;
                    let mut backing = upper.clone();
                    for component in relative.components() {
                        let std::path::Component::Normal(name) = component else {
                            anyhow::bail!("Invalid SD Card directory");
                        };
                        backing = child(&backing, name)?;
                        ensure!(
                            !backing.exists() || backing.is_dir(),
                            "Invalid SD Card directory"
                        );
                    }
                    // Installed or explicitly attached card assets are read-only.
                    let lower = read_only_directory(lower)?;
                    Ok(Layer {
                        prefix,
                        upper: backing,
                        lower,
                    })
                })
            })
            .collect();
    }
    let lower = if game.is_windows_ce() {
        let suffix = super::ce_suffix(game, destination)?;
        let mut path = game.extracted_dir(library.root());
        for component in suffix.components() {
            let std::path::Component::Normal(name) = component else {
                anyhow::bail!("Invalid CE destination");
            };
            path = child(&path, name)?;
        }
        read_only_directory(path)?
    } else {
        None
    };
    Ok(vec![Layer {
        prefix: Vec::new(),
        upper,
        lower,
    }])
}

fn read_only_directory(path: PathBuf) -> Result<Option<PathBuf>> {
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => Ok(Some(path)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
