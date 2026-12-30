//! Publish staged installations as one catalogue update.
//! Both direct and reviewed imports converge here. The catalogue lock covers
//! the final copy of saves, snapshots and sync data through journal completion
//! and the in-memory update. Recovery lives in transaction.rs.

use super::{
    apply_import_gpu_default, cartridge_artwork, extract_icon_png, gizmondo_profile,
    has_gizmondo_marker, import_tree_files, is_gizmondo_title_id, is_guest_exe, save_data,
    snapshot_slot, transaction, write_json, GameEntry, Library, LibraryError, LibraryFile,
};
use std::fs;
use std::path::{Path, PathBuf};

impl Library {
    pub(super) fn publish_direct_import(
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

    pub(super) fn preserve_import_preferences(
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

    /// Publish one catalog update only after all game files are ready. Existing
    /// installations stay recoverable until that update succeeds.
    pub(super) fn publish_staged_imports(
        &mut self,
        staging: tempfile::TempDir,
        prepared: Vec<(GameEntry, PathBuf, Option<GameEntry>)>,
        removed: Option<GameEntry>,
    ) -> Result<Vec<GameEntry>, LibraryError> {
        self.publish_staged_imports_with(staging, prepared, removed, Self::write_catalogue)
    }

    pub(super) fn publish_staged_imports_with(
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
}
