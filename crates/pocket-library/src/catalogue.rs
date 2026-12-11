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
    /// Persist local catalogue edits, if any, and this handle's settings.
    /// A stale catalogue edit returns a conflict instead of replacing newer data.
    pub fn save(&self) -> Result<(), LibraryError> {
        let _lock = lock_catalogue(&self.root)?;
        if serde_json::to_value(&self.library)? != *self.saved_catalogue() {
            self.check_current_catalogue()?;
            self.write_catalogue(&self.library)?;
        }
        self.write_config()
    }

    /// Persist this launcher's preferences independently of the game catalogue.
    pub fn save_config(&self) -> Result<(), LibraryError> {
        let _lock = lock_catalogue(&self.root)?;
        self.write_config()
    }

    fn write_config(&self) -> Result<(), LibraryError> {
        write_json(
            &self.root.join(self.profile.config_file_name()),
            &self.config,
        )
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
        let revision = serde_json::to_value(catalogue)?;
        write_json(&self.root.join("library.json"), catalogue)?;
        *self.saved_catalogue() = revision;
        Ok(())
    }
}

// Keep the lock at a stable path when library.json is atomically replaced.
pub(super) const CATALOGUE_LOCK_FILE: &str = ".pockethle-catalogue.lock";

pub(super) fn lock_catalogue(root: &Path) -> std::io::Result<fs::File> {
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(CATALOGUE_LOCK_FILE))?;
    file.lock()?;
    Ok(file)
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
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(&bytes)?;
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
