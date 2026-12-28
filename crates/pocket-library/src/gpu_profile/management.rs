//! Settings are pinned for a run. A deleted device must immediately disappear
//! from new selections, even before the next process picks up imported files.
use super::{catalog, PocketPcProfile, ProfileFile};
use crate::{catalogue, Library};
use std::{
    path::Path,
    sync::{Mutex, OnceLock},
};

static REMOVED: Mutex<Vec<PocketPcProfile>> = Mutex::new(Vec::new());

pub(super) fn choices() -> Vec<PocketPcProfile> {
    let removed = REMOVED.lock().unwrap_or_else(|e| e.into_inner());
    catalog()
        .pocket_pc()
        .iter()
        .copied()
        .map(PocketPcProfile)
        .filter(|p| !removed.contains(p))
        .collect()
}

pub(super) fn removed(profile: PocketPcProfile) -> bool {
    REMOVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&profile)
}

pub fn initialize_profiles(root: &Path) -> &'static [String] {
    static WARNINGS: OnceLock<Vec<String>> = OnceLock::new();
    WARNINGS.get_or_init(|| {
        // Recover interrupted changes before resolving device references.
        let guard = std::fs::create_dir_all(root)
            .map_err(|e| e.to_string())
            .and_then(|_| catalogue::lock_catalogue(root).map_err(|e| e.to_string()));
        let warnings = match guard {
            Ok(_lock) => pocket_profiles::initialize(root).to_vec(),
            Err(e) => vec![format!("Cannot load hardware profiles: {e}")],
        };
        for w in &warnings {
            log::warn!("{w}");
        }
        warnings
    })
}

// All file operations share the library lock with removal and backup.
pub fn import_profile(root: &Path, kind: &str, data: &[u8]) -> Result<(), String> {
    let _lock = catalogue::lock_catalogue(root).map_err(|e| e.to_string())?;
    pocket_profiles::import_profile(root, kind, data)
}

pub fn export_profile(root: &Path, kind: &str, id: &str) -> Result<Vec<u8>, String> {
    let _lock = catalogue::lock_catalogue(root).map_err(|e| e.to_string())?;
    pocket_profiles::export_profile(root, kind, id)
}

pub fn export_profile_to(root: &Path, kind: &str, id: &str, path: &Path) -> Result<(), String> {
    let _lock = catalogue::lock_catalogue(root).map_err(|e| e.to_string())?;
    pocket_profiles::export_profile_to(root, kind, id, path)
}

pub fn profile_files(root: &Path) -> Result<Vec<ProfileFile>, String> {
    let _lock = catalogue::lock_catalogue(root).map_err(|e| e.to_string())?;
    let mut files = pocket_profiles::profile_files(root)?;
    if root
        .join("library.json")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        let library =
            catalogue::read_catalogue(&root.join("library.json")).map_err(|e| e.to_string())?;
        for file in files
            .iter_mut()
            .filter(|file| file.kind == "devices" && !file.builtin)
        {
            let games: Vec<_> = library
                .games
                .iter()
                .filter(|g| g.settings.pocketpc_profile.id().as_str() == file.id)
                .map(|g| g.display_name.as_str())
                .collect();
            if !games.is_empty() {
                file.warning = format!(
                    "These games will switch to Unicorn ARM CPU: {}",
                    games.join(", ")
                );
            }
        }
    }
    Ok(files)
}

pub fn delete_profile(root: &Path, kind: &str, id: &str) -> Result<(), String> {
    Library::open(root)
        .map_err(|e| e.to_string())?
        .delete_profile(kind, id)
}

impl Library {
    pub fn delete_profile(&mut self, kind: &str, id: &str) -> Result<(), String> {
        let _lock = self.lock_current_catalogue().map_err(|e| e.to_string())?;
        let Some(path) = pocket_profiles::prepare_removal(&self.root, kind, id)? else {
            return Ok(());
        };
        if kind != "devices" {
            return std::fs::remove_file(path).map_err(|e| e.to_string());
        }
        let profile = PocketPcProfile(id.parse()?);
        let mut next = self.library.clone();
        for game in &mut next.games {
            if game.settings.pocketpc_profile == profile {
                game.settings.pocketpc_profile = PocketPcProfile::UNICORN;
            }
        }
        let changed = self
            .changed_manifests(&self.library, &next)
            .map_err(|e| e.to_string())?;
        if changed.is_empty() {
            std::fs::remove_file(path).map_err(|e| e.to_string())?;
        } else {
            self.publish_with_removal(&next, &changed, None, Some(&path))
                .map_err(|e| e.to_string())?;
            self.library = next;
        }
        if profile.device().is_some() {
            REMOVED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(profile);
        }
        Ok(())
    }
}
