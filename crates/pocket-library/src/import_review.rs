//! Stage imports, collect frontend decisions and check confirmation.
//! The pending import owns its temporary directory until cancellation or
//! transfer to Library::publish_staged_imports.

use super::{
    archive_path, extract_icon_png, gizmondo_profile, import_installer_choice, installer,
    is_gizmondo_game, is_guest_exe, launch_executables_in, save_data, sniff_pe,
    stage_cabinet_choices, stage_installer_cabinets, windows_ce, write_json, GameEntry,
    GamePlatform, ImportExecutableChoice, ImportReview, InstallerCabinetChoice, Library,
    LibraryError, PreparedImport, ScreenPref,
};
use std::fs;
use std::path::{Path, PathBuf};

// The catalogue transaction validator checks the staging directory name.
fn pending_directory(root: &Path) -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(".pending-import-")
        .tempdir_in(root.join("games"))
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
        // A failed attempt must leave the original choices available for retry.
        let selected = pending_directory(&self.target_root)?;
        let mut provisional = Library::open_with_profile(selected.path(), self.profile)?;
        provisional.config = target.config.clone();
        import_installer_choice(&mut provisional, choice)?;
        let entries = provisional.games().to_vec();
        let mut updates = Vec::new();
        for entry in &entries {
            if let Some(previous) = target.previous_import(&entry.id, &entry.source_cab)? {
                updates.push(previous);
            }
        }
        self.executable_choices = import_executable_choices(selected.path(), &entries, &updates);
        self.package_screen = ScreenPref::package_label(&choice.name, self.package_screen);
        self.staging = selected;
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
        let staging = pending_directory(&self.root)?;
        let mut provisional = Library::open_with_profile(staging.path(), self.profile)?;
        provisional.config = self.config.clone();
        let mut signature = Vec::with_capacity(8);
        fs::File::open(path)?.take(8).read_to_end(&mut signature)?;
        let ext = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let zip_source = signature.len() >= 4 && signature.starts_with(b"PK") || ext == "zip";
        let compound = signature.starts_with(super::installer::COMPOUND_MAGIC);
        if ext == "msi" && !compound {
            return Err(LibraryError::InvalidInstaller {
                path: path.to_owned(),
                reason: "Invalid Windows Installer file signature".into(),
            });
        }
        let rar_source = signature.starts_with(b"Rar!") || ext == "rar";
        let installer_cabinets = if zip_source || rar_source {
            let extract = if zip_source {
                archive_path::extract_zip
            } else {
                archive_path::extract_rar
            };
            let archive =
                archive_path::StagedArchive::new(&provisional, |dest| extract(path, dest))?;
            if archive.written.iter().any(|file| is_guest_exe(file)) {
                provisional.import_archive_single(path, archive)?;
                None
            } else {
                let cabinets = installer::extract_members(&archive.extracted_dir, &archive.written)
                    .map_err(|reason| LibraryError::InvalidInstaller {
                        path: path.to_owned(),
                        reason,
                    })?;
                if cabinets.is_empty() {
                    return Err(LibraryError::NoExecutable);
                }
                Some(stage_cabinet_choices(cabinets, staging.path(), self)?)
            }
        } else if signature.starts_with(b"MSCF")
            || compound
            || (signature.starts_with(b"MZ")
                && !sniff_pe(path)
                    .ok()
                    .flatten()
                    .is_some_and(|pe| pe.is_supported_guest()))
        {
            stage_installer_cabinets(path, staging.path(), self)?
        } else {
            None
        };
        let mut package_screen = ScreenPref::from_package_path(path);
        if let Some(choices) = installer_cabinets.as_ref().filter(|c| c.len() > 1) {
            return Ok(PreparedImport {
                target_root: self.root.clone(),
                profile: self.profile,
                zip_source: false,
                package_screen,
                entries: Vec::new(),
                updates: Vec::new(),
                cabinet_choices: choices.clone(),
                executable_choices: Vec::new(),
                staging,
            });
        }
        let portable_zip = zip_source && installer_cabinets.is_none();
        if let Some(choices) = installer_cabinets {
            let choice = choices
                .first()
                .ok_or_else(|| LibraryError::NoPocketPcCab(path.display().to_string()))?;
            package_screen = ScreenPref::package_label(&choice.name, package_screen);
            import_installer_choice(&mut provisional, choice)?;
        } else if !zip_source && !rar_source {
            if signature.starts_with(b"MSCF") || ext == "cab" {
                provisional.import_cab(path)?;
            } else if ext == "vhd" {
                provisional.import_vhd(path)?;
            } else {
                provisional.import_exe(path)?;
            }
        }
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
            zip_source: portable_zip,
            package_screen,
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
                if let Some(screen) = pending.package_screen {
                    if entry.settings.screen == ScreenPref::Portrait
                        && !entry.is_windows_ce()
                        && !is_gizmondo_game(&entry, pending.staging.path())
                    {
                        entry.settings.screen = screen;
                    }
                }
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

#[cfg(test)]
mod tests;
