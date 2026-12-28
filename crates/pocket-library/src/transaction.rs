//! Undo a catalogue publication interrupted before its journal was removed.

use super::catalogue::{read_optional, write_bytes, write_json};
use super::LibraryError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

pub(super) const JOURNAL: &str = ".pockethle-catalogue-undo.json";

#[derive(Deserialize, Serialize)]
pub(super) struct Undo {
    version: u8,
    staging: Option<PathBuf>,
    moves: Vec<(PathBuf, PathBuf)>,
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
}

impl Undo {
    pub(super) fn new(
        root: &Path,
        staging: Option<&Path>,
        moves: &[(PathBuf, PathBuf)],
        files: &[PathBuf],
    ) -> Result<Self, LibraryError> {
        let absolute_root = std::path::absolute(root)?;
        let relative = |path: &Path| {
            std::path::absolute(path)?
                .strip_prefix(&absolute_root)
                .map(Path::to_owned)
                .map_err(|_| invalid_journal())
        };
        let undo = Self {
            version: 1,
            staging: staging.map(relative).transpose()?,
            moves: moves
                .iter()
                .map(|(from, to)| Ok((relative(from)?, relative(to)?)))
                .collect::<Result<_, LibraryError>>()?,
            files: files
                .iter()
                .map(|path| {
                    let relative = relative(path)?;
                    validate_path(root, &relative)?;
                    Ok((relative, read_optional(path)?))
                })
                .collect::<Result<_, LibraryError>>()?,
        };
        undo.validate(root)?;
        Ok(undo)
    }

    pub(super) fn begin(&self, root: &Path) -> Result<(), LibraryError> {
        write_json(&root.join(JOURNAL), self)
    }

    pub(super) fn finish(
        self,
        root: &Path,
        operation: Result<(), LibraryError>,
    ) -> Result<(), LibraryError> {
        let operation =
            operation.and_then(|()| fs::remove_file(root.join(JOURNAL)).map_err(Into::into));
        if let Err(error) = operation {
            self.rollback(root)
                .map_err(|failure| LibraryError::ImportRecovery {
                    path: root.join(JOURNAL),
                    source: Box::new(failure),
                })?;
            return Err(error);
        }
        self.clean_staging(root);
        Ok(())
    }

    fn validate(&self, root: &Path) -> Result<(), LibraryError> {
        let game_dir = |path: &Path| {
            path.components().count() == 2
                && (path.starts_with("games")
                    || path.starts_with("apps")
                    || path.starts_with("winceos"))
        };
        if self.version != 1 {
            return Err(invalid_journal());
        }
        if let Some(staging) = &self.staging {
            let name = staging
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if !matches!(staging.parent().and_then(Path::to_str), Some("" | "games"))
                || !name.starts_with('.')
                || !name.contains("-import-") && !name.starts_with(".remove-game-")
            {
                return Err(invalid_journal());
            }
            validate_path(root, staging)?;
        }
        for (from, to) in &self.moves {
            let staged = |path: &Path| {
                self.staging
                    .as_ref()
                    .is_some_and(|staging| path != staging && path.starts_with(staging))
            };
            if !(game_dir(from) && staged(to) || staged(from) && game_dir(to)) {
                return Err(invalid_journal());
            }
            validate_path(root, from)?;
            validate_path(root, to)?;
        }
        for (file, _) in &self.files {
            let device = file.parent() == Some(Path::new("profiles/devices"))
                && file
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
            if !device
                && !matches!(
                    file.to_str(),
                    Some("library.json" | "config.json" | "config-steamdeck.json")
                )
                && !(file.file_name().is_some_and(|name| name == "game.json")
                    && file.parent().is_some_and(game_dir))
            {
                return Err(invalid_journal());
            }
            validate_path(root, file)?;
        }
        Ok(())
    }

    fn rollback(&self, root: &Path) -> Result<(), LibraryError> {
        self.validate(root)?;
        for (from, to) in self.moves.iter().rev() {
            let from = root.join(from);
            let to = root.join(to);
            // Staged inputs remain available until the journal is removed,
            // so this is also safe after an interrupted replay.
            if !from.try_exists()? {
                fs::rename(to, from)?;
            }
        }
        for (path, old) in &self.files {
            let path = root.join(path);
            if read_optional(&path)?.as_ref() == old.as_ref() {
                continue;
            }
            match old {
                Some(bytes) => write_bytes(&path, bytes)?,
                None => fs::remove_file(path)?,
            }
        }
        fs::remove_file(root.join(JOURNAL))?;
        self.clean_staging(root);
        Ok(())
    }

    fn clean_staging(&self, root: &Path) {
        if let Some(staging) = &self.staging {
            let path = root.join(staging);
            if let Err(error) = fs::remove_dir_all(&path) {
                log::warn!(
                    "could not clean catalogue staging {}: {error}",
                    path.display()
                );
            }
        }
    }
}

pub(super) fn recover(root: &Path) -> Result<(), LibraryError> {
    let path = root.join(JOURNAL);
    validate_path(root, Path::new(JOURNAL))?;
    if let Some(bytes) = read_optional(&path)? {
        let result = serde_json::from_slice::<Undo>(&bytes)
            .map_err(LibraryError::from)
            .and_then(|undo| undo.rollback(root));
        result.map_err(|error| LibraryError::ImportRecovery {
            path,
            source: Box::new(error),
        })?;
    }
    Ok(())
}

fn validate_path(root: &Path, relative: &Path) -> Result<(), LibraryError> {
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(invalid_journal());
        };
        path.push(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Err(invalid_journal()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn invalid_journal() -> LibraryError {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid catalogue transaction path or version",
    )
    .into()
}
