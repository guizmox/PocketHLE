//! An exclusive, nonblocking lock held for the lifetime of the open profile file.
use anyhow::{bail, Context, Result};
use std::{fs::File, io};

pub(super) fn acquire(file: &File) -> Result<()> {
    match try_lock(file) {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => bail!("ActSync library busy"),
        result => result.context("Cannot lock ActSync library"),
    }
}

// Rust 1.90's File::try_lock returns Unsupported on Android. Use the same
// flock operation on Linux so host tests exercise the Android code path.
#[cfg(any(target_os = "android", target_os = "linux"))]
fn try_lock(file: &File) -> io::Result<()> {
    use rustix::fs::{flock, FlockOperation::NonBlockingLockExclusive};
    Ok(rustix::io::retry_on_intr(|| {
        flock(file, NonBlockingLockExclusive)
    })?)
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn try_lock(file: &File) -> io::Result<()> {
    file.try_lock().map_err(io::Error::from)
}
