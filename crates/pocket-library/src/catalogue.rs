//! On-disk catalogue and launcher preferences, with coordinated publication.

use super::{default_schema_version, GameEntry, Library, LibraryError};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct LibraryFile {
    #[serde(default = "default_schema_version")]
    pub(super) schema_version: u32,
    #[serde(default)]
    pub(super) games: Vec<GameEntry>,
}

impl Library {
    /// Persist local game edits and changed preferences under the same lock.
    pub fn save(&self) -> Result<(), LibraryError> {
        let _lock = lock_catalogue(&self.root)?;
        let revision = serde_json::to_value(&self.library)?;
        let saved = self.saved_catalogue().clone();
        let desired = serde_json::to_value(&self.config)?;
        let config = self.pending_config(&self.saved_config(), &desired)?;
        if revision != saved {
            self.check_current_catalogue()?;
            let old: LibraryFile = serde_json::from_value(saved)?;
            let manifests = self.changed_manifests(&old, &self.library)?;
            self.publish_metadata(&self.library, &manifests, config.as_ref())?;
        } else if let Some(config) = &config {
            write_json(&self.config_path(), config)?;
        }
        *self.saved_config() = desired;
        Ok(())
    }

    /// Merge local preference changes with the profile on disk.
    pub fn save_config(&self) -> Result<(), LibraryError> {
        let _lock = lock_catalogue(&self.root)?;
        let desired = serde_json::to_value(&self.config)?;
        let mut original = self.saved_config();
        if let Some(config) = self.pending_config(&original, &desired)? {
            write_json(&self.config_path(), &config)?;
        }
        *original = desired;
        Ok(())
    }

    /// Apply edits from a frontend whose settings screen spans several native calls.
    pub fn save_config_changes(
        &self,
        original: &serde_json::Value,
        desired: &super::LauncherConfig,
    ) -> Result<(), LibraryError> {
        let _lock = lock_catalogue(&self.root)?;
        let original: super::LauncherConfig = serde_json::from_value(original.clone())?;
        if let Some(config) = self.pending_config(
            &serde_json::to_value(original)?,
            &serde_json::to_value(desired)?,
        )? {
            write_json(&self.config_path(), &config)?;
        }
        Ok(())
    }

    fn config_path(&self) -> std::path::PathBuf {
        self.root.join(self.profile.config_file_name())
    }

    fn pending_config(
        &self,
        original: &serde_json::Value,
        desired: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>, LibraryError> {
        if original == desired {
            return Ok(None);
        }
        let path = self.config_path();
        let mut current: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        let normalized: super::LauncherConfig = serde_json::from_value(current.clone())?;
        let normalized = serde_json::to_value(normalized)?;
        let object = current
            .as_object_mut()
            .expect("a launcher config is a JSON object");
        for (key, value) in desired
            .as_object()
            .expect("a launcher config is a JSON object")
        {
            if original.get(key) == Some(value) {
                continue;
            }
            if normalized.get(key) != original.get(key) && normalized.get(key) != Some(value) {
                return Err(LibraryError::ConfigChanged(key.clone()));
            }
            object.insert(key.clone(), value.clone());
        }
        Ok(Some(current))
    }

    pub(super) fn saved_config(&self) -> std::sync::MutexGuard<'_, serde_json::Value> {
        self.saved_config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn changed_manifests<'a>(
        &self,
        original: &LibraryFile,
        next: &'a LibraryFile,
    ) -> Result<Vec<&'a GameEntry>, LibraryError> {
        next.games
            .iter()
            .zip(&original.games)
            .try_fold(Vec::new(), |mut changed, (game, old)| {
                if game.id != old.id || game.relative_dir() != old.relative_dir() {
                    return Err(LibraryError::InvalidSettings(
                        "use library import or removal to change game storage".into(),
                    ));
                }
                if serde_json::to_value(game)? != serde_json::to_value(old)? {
                    changed.push(game);
                }
                Ok(changed)
            })
    }

    pub(super) fn publish_metadata(
        &self,
        next: &LibraryFile,
        manifests: &[&GameEntry],
        config: Option<&serde_json::Value>,
    ) -> Result<(), LibraryError> {
        let paths: Vec<_> = manifests
            .iter()
            .map(|game| self.root.join(game.relative_dir()).join("game.json"))
            .collect();
        let catalogue = self.root.join("library.json");
        let mut files = paths.clone();
        files.push(catalogue);
        if config.is_some() {
            files.push(self.config_path());
        }
        let undo = super::transaction::Undo::new(&self.root, None, &[], &files)?;
        undo.begin(&self.root)?;
        let operation = (|| {
            for (path, game) in paths.iter().zip(manifests) {
                write_json(path, game)?;
            }
            if let Some(config) = config {
                write_json(&self.config_path(), config)?;
            }
            self.write_catalogue(next)
        })();
        undo.finish(&self.root, operation)?;
        *self.saved_catalogue() = serde_json::to_value(next)?;
        Ok(())
    }

    pub(super) fn saved_catalogue(&self) -> std::sync::MutexGuard<'_, serde_json::Value> {
        self.saved_catalogue
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn check_current_catalogue(&self) -> Result<(), LibraryError> {
        let persisted = read_catalogue(&self.root.join("library.json"))?;
        if serde_json::to_value(persisted)? != *self.saved_catalogue() {
            return Err(LibraryError::CatalogueChanged);
        }
        Ok(())
    }

    pub(super) fn lock_current_catalogue(&self) -> Result<fs::File, LibraryError> {
        let lock = lock_catalogue(&self.root)?;
        self.check_current_catalogue()?;
        Ok(lock)
    }

    pub(super) fn write_catalogue(&self, catalogue: &LibraryFile) -> Result<(), LibraryError> {
        write_json(&self.root.join("library.json"), catalogue)
    }
}

// Keep the lock at a stable path when library.json is atomically replaced.
pub(super) const CATALOGUE_LOCK_FILE: &str = ".pockethle-catalogue.lock";

pub(super) fn lock_catalogue(root: &Path) -> Result<fs::File, LibraryError> {
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(CATALOGUE_LOCK_FILE))?;
    #[cfg(target_os = "android")]
    lock_with_flock(&file)?;
    #[cfg(not(target_os = "android"))]
    file.lock()?;
    super::transaction::recover(root)?;
    Ok(file)
}

// Rust 1.90's std::fs::File::lock does not implement Android. Use an
// exclusive lock on the same open file, which releases it when it is dropped.
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
fn lock_with_flock(file: &fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    loop {
        // SAFETY: the borrowed File keeps this descriptor live during flock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub(super) fn read_catalogue(path: &Path) -> Result<LibraryFile, LibraryError> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|source| LibraryError::InvalidCatalogue {
        path: path.to_owned(),
        source,
    })
}

pub(super) fn read_or_default<T>(path: &Path) -> Result<T, LibraryError>
where
    T: Default + serde::de::DeserializeOwned,
{
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<T>(&bytes) {
            Ok(v) => Ok(v),
            Err(e) => {
                log::warn!(
                    "could not parse {}: {e}; falling back to default",
                    path.display()
                );
                Ok(T::default())
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(LibraryError::Io(e)),
    }
}

pub(super) fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), LibraryError> {
    write_bytes(path, &serde_json::to_vec_pretty(value)?)
}

pub(super) fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), LibraryError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    // Close the writer before publication: another Windows writer must be able
    // to replace the installed file immediately, without an open handle here.
    let temp = temp.into_temp_path();
    // Concurrent MoveFileExW replacements can still race on the destination.
    // Serialize only publication on Windows; the temporary writes stay separate.
    #[cfg(windows)]
    let _publication = {
        static PUBLICATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
        PUBLICATION
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    };
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[test]
fn concurrent_json_publication_uses_independent_temporary_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalogue.json");
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for index in 0..4 {
            let (path, barrier) = (&path, &barrier);
            scope.spawn(move || {
                let value = vec![index; 4096];
                barrier.wait();
                for _ in 0..12 {
                    write_json(path, &value).unwrap();
                }
            });
        }
    });
    let value: Vec<u32> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(value.len(), 4096);
    assert!(value.iter().all(|&number| number == value[0]));
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn android_flock_excludes_other_catalogue_handles_until_drop() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(CATALOGUE_LOCK_FILE);
    let first = fs::File::create(&path).unwrap();
    let second = fs::File::options()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();

    lock_with_flock(&first).unwrap();
    assert!(matches!(
        second.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(first);
    second.try_lock().unwrap();
}
