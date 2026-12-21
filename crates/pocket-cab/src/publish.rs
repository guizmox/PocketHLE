//! Publish a completed export or installer resource without replacing an existing file.
use std::{
    fs::{self, File},
    io::{self, Read, Seek},
    path::Path,
};
use tempfile::NamedTempFile;

/// Prefer an atomic move. Some filesystems reject both no-replace renames
/// and hard links. There the new file is visible while it is being copied.
/// Do not use this for transactional database updates.
pub fn persist_new(file: NamedTempFile, destination: &Path) -> io::Result<()> {
    match file.persist_noclobber(destination) {
        Ok(_) => Ok(()),
        Err(mut failure)
            if matches!(
                failure.error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
            ) =>
        {
            let input = failure.file.as_file_mut();
            input.rewind()?;
            copy_new(input, destination)
        }
        Err(failure) => Err(failure.error),
    }
}

fn copy_new(input: &mut impl Read, destination: &Path) -> io::Result<()> {
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Keep the staging file's private default for exported PIM data.
        options.mode(0o600);
    }
    let mut output = options.write(true).create_new(true).open(destination)?;
    let result = io::copy(input, &mut output).and_then(|_| output.sync_all());
    if result.is_err() {
        drop(output);
        if let Err(error) = fs::remove_file(destination) {
            log::warn!(
                "Cannot remove incomplete file {}: {error}",
                destination.display()
            );
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_copy_preserves_existing_files_and_removes_partial_output() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("export");
        let mut interrupted = b"partial".as_slice().chain(FailedRead);
        assert!(copy_new(&mut interrupted, &path).is_err());
        assert!(!path.exists());
        copy_new(&mut b"original".as_slice(), &path)?;
        assert_eq!(
            copy_new(&mut b"replacement".as_slice(), &path)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(path)?, b"original");
        Ok(())
    }

    struct FailedRead;
    impl Read for FailedRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read failed"))
        }
    }
}
