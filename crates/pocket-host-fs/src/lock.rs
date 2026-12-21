//! Exclusive locks on stable host files, independent of the data files replaced during a commit.

use std::{fs::File, io, path::Path};

pub enum Mode {
    Blocking,
    NonBlocking,
}

/// Keep the returned file open for the entire transaction. Contention in
/// nonblocking mode returns [io::ErrorKind::WouldBlock].
pub fn acquire(path: &Path, mode: Mode) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    lock(&file, mode)?;
    Ok(file)
}

// Rust 1.90 does not implement File locking on Android. Exercise the same
// flock backend on Linux, including retries after signal interruption.
#[cfg(any(target_os = "android", target_os = "linux"))]
fn lock(file: &File, mode: Mode) -> io::Result<()> {
    use rustix::fs::{flock, FlockOperation};
    let op = match mode {
        Mode::Blocking => FlockOperation::LockExclusive,
        Mode::NonBlocking => FlockOperation::NonBlockingLockExclusive,
    };
    rustix::io::retry_on_intr(|| flock(file, op)).map_err(Into::into)
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn lock(file: &File, mode: Mode) -> io::Result<()> {
    match mode {
        Mode::Blocking => file.lock(),
        Mode::NonBlocking => file.try_lock().map_err(Into::into),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Mode::{Blocking, NonBlocking};

    #[test]
    fn both_modes_exclude_other_handles_until_drop() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.lock");
        std::fs::write(&path, b"preserve")?;
        for mode in [Blocking, NonBlocking] {
            let guard = acquire(&path, mode)?;
            assert_eq!(
                acquire(&path, NonBlocking).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            drop(guard);
            drop(acquire(&path, NonBlocking)?);
        }
        assert_eq!(std::fs::read(path)?, b"preserve");
        Ok(())
    }

    #[test]
    fn missing_parent_is_not_contention() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("missing/test.lock");
        for mode in [Blocking, NonBlocking] {
            assert_eq!(
                acquire(&path, mode).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
        Ok(())
    }
}
