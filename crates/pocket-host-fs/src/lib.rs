//! Host storage operations shared by installers, the library and the emulator.
pub mod lock;
mod publish;

pub use publish::persist_new;

use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

/// Copy guest data without applying source permissions to the host filesystem.
/// Stage beside the destination so a short read or failed write cannot replace it.
pub fn copy_data(source: impl AsRef<Path>, destination: impl AsRef<Path>) -> io::Result<u64> {
    let source = File::open(source)?;
    let metadata = source.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    copy_exact(source, metadata.len(), destination.as_ref())
}

fn copy_exact(source: impl Read, size: u64, destination: &Path) -> io::Result<u64> {
    let parent = destination.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let mut input = source.take(size);
    let copied = io::copy(&mut input, &mut staged)?;
    if copied != size || input.into_inner().read(&mut [0])? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file size changed during copy",
        ));
    }
    staged.persist(destination).map_err(|e| e.error)?;
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn incomplete_copies_leave_the_previous_file_intact() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("data");
        fs::write(&path, b"previous")?;
        for size in [2, 4] {
            assert!(copy_exact(&b"abc"[..], size, &path).is_err());
            assert_eq!(fs::read(&path)?, b"previous");
            assert_eq!(dir.path().read_dir()?.count(), 1);
        }
        Ok(())
    }

    #[test]
    fn read_only_source_produces_writable_guest_data() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("source");
        let target = dir.path().join("target");
        use std::io::Write;
        let mut options = File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o400);
        }
        options
            .write(true)
            .create_new(true)
            .open(&source)?
            .write_all(b"data")?;
        assert_eq!(copy_data(&source, &target)?, 4);
        assert_eq!(fs::read(&target)?, b"data");
        fs::write(&target, b"edit")?;
        assert_eq!(fs::read(&source)?, b"data");
        Ok(())
    }
}
