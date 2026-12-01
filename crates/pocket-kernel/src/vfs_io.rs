//! Bounded guest-file reads and replacing renames share the VFS contracts.
use super::*;
impl Vfs {
    pub fn replace_file(&self, destination: &str, source: &str) -> Result<(), u32> {
        let ram_source = self.is_ram_path(source);
        if ram_source != self.is_ram_path(destination) {
            return Err(17); // ERROR_NOT_SAME_DEVICE
        }
        let shared = self.shared.clone();
        let mut state = shared.0.lock().map_err(|_| 29u32)?;
        let source_key = self.file_key(source, true)?;
        let destination_key = self.file_key(destination, true)?;
        if source_key == destination_key {
            return Err(87);
        }
        if busy(&mut state, &source_key) || busy(&mut state, &destination_key) {
            return Err(32);
        }
        if [&source_key, &destination_key].iter().any(|key| {
            state
                .attributes
                .get(*key)
                .is_some_and(|attributes| attributes & 1 != 0)
        }) {
            return Err(5);
        }
        if ram_source {
            let source = self.ram_key(source).ok_or(87u32)?;
            let destination = self.ram_key(destination).ok_or(87u32)?;
            if source.is_empty() || destination.is_empty() {
                return Err(5);
            }
            let ram = self.ram.as_ref().ok_or(5u32)?;
            let mut store = ram.files.lock().map_err(|_| 29u32)?;
            if store.dirs.contains_key(&destination) {
                return Err(5);
            }
            let parent = destination
                .rsplit_once('/')
                .map(|pair| pair.0)
                .unwrap_or("");
            if !parent.is_empty() && !store.dirs.contains_key(parent) {
                return Err(3);
            }
            let file = store.files.get(&source).cloned().ok_or(2u32)?;
            {
                let mut file = file.lock().map_err(|_| 29u32)?;
                let name_bytes = (destination.encode_utf16().count() as u64 + 1) * 2;
                let pages = crate::memory_division::pages(file.data.len() as u64 + name_bytes);
                if !file.charge.resize(pages) {
                    return Err(112);
                }
                file.name_bytes = name_bytes;
            }
            store.files.remove(&source);
            store.files.insert(destination, file);
        } else {
            let (source_host, source_mount) = self.exact_path(source, true)?;
            let (destination_host, destination_mount) = self.exact_path(destination, true)?;
            if !std::ptr::eq(source_mount, destination_mount) {
                return Err(17);
            }
            let source_metadata = source_host.metadata().map_err(|error| io_error(&error))?;
            if !source_metadata.is_file() || source_metadata.permissions().readonly() {
                return Err(5);
            }
            match destination_host.metadata() {
                Ok(metadata) if !metadata.is_file() || metadata.permissions().readonly() => {
                    return Err(5);
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error(&error)),
            }
            let source_normal = self.normalise_guest_path(source);
            let destination_normal = self.normalise_guest_path(destination);
            let mut source_marker = None;
            for (normal, host) in [
                (&source_normal, &source_host),
                (&destination_normal, &destination_host),
            ] {
                for mount in self
                    .mounts
                    .iter()
                    .filter(|mount| mount.read_only && mount.prefix == source_mount.prefix)
                {
                    let Some(lower) = self
                        .host_path_for_mount(mount, normal)
                        .filter(|p| p.is_file())
                    else {
                        continue;
                    };
                    let lower_key = lower
                        .canonicalize()
                        .map_err(|error| io_error(&error))?
                        .to_string_lossy()
                        .to_ascii_lowercase();
                    if busy(&mut state, &lower_key) {
                        return Err(32);
                    }
                    if !host.exists()
                        && (lower
                            .metadata()
                            .map_err(|error| io_error(&error))?
                            .permissions()
                            .readonly()
                            || state
                                .attributes
                                .get(&lower_key)
                                .is_some_and(|attributes| attributes & 1 != 0))
                    {
                        return Err(5);
                    }
                    if normal == &source_normal {
                        source_marker =
                            Some(Self::overlay_marker(source_mount, normal).ok_or(5u32)?);
                    }
                }
            }
            // The upper source still exists while its whiteout is prepared, so
            // failure leaves the same guest bytes visible. Never delete the old
            // destination before the host's replacing rename has succeeded.
            let mut created_marker = None;
            if let Some(marker) = source_marker {
                let directory = marker.parent().ok_or(5u32)?;
                match std::fs::create_dir(directory) {
                    Ok(()) => {}
                    Err(error)
                        if error.kind() == std::io::ErrorKind::AlreadyExists
                            && directory
                                .symlink_metadata()
                                .is_ok_and(|metadata| metadata.is_dir()) => {}
                    Err(error) => return Err(io_error(&error)),
                }
                if !Self::overlay_marker_exists(&marker) {
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&marker)
                        .map_err(|error| io_error(&error))?;
                    created_marker = Some(marker);
                }
            }
            if let Err(error) = std::fs::rename(source_host, destination_host) {
                if let Some(marker) = created_marker {
                    if let Err(cleanup) = std::fs::remove_file(marker) {
                        log::error!("VFS overlay rollback failed: {cleanup}");
                    }
                }
                return Err(io_error(&error));
            }
        }
        state
            .temporary_files
            .retain(|name| !name.eq_ignore_ascii_case(&self.full_guest_path(source)));
        state.volume_usage.clear();
        state.creation_times.remove(&destination_key);
        if let Some(time) = state.creation_times.remove(&source_key) {
            state.creation_times.insert(destination_key.clone(), time);
        }
        state.attributes.remove(&destination_key);
        if let Some(attributes) = state.attributes.remove(&source_key) {
            state.attributes.insert(destination_key.clone(), attributes);
        }
        Ok(())
    }
}

impl Vfs {
    /// A bounded metadata read uses the same mounts, share checks and devices as
    /// guest file I/O. Every exit closes the description, including short reads.
    pub fn read_file_bytes(&mut self, path: &str, limit: usize) -> Result<Vec<u8>, u32> {
        let handle = self.open_file(path, 1, 1, 3, false, 0)?.handle;
        let result = (|| {
            let size = self.size(handle).ok_or(30u32)?;
            if size > limit as u64 {
                return Err(13);
            }
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(size as usize).map_err(|_| 8u32)?;
            bytes.resize(size as usize, 0);
            let mut read = 0;
            while read < bytes.len() {
                let n = self
                    .read(handle, &mut bytes[read..])
                    .ok_or_else(|| self.read_failure_error(handle))?;
                if n == 0 {
                    return Err(30);
                }
                read += n;
            }
            Ok(bytes)
        })();
        self.close(handle);
        result
    }
    /// Synchronous internal-store commit: stage bytes in this guest directory,
    /// flush/close, then publish through the ordinary VFS namespace contracts.
    /// The caller holds its normal device/store gate across this operation.
    pub fn write_file_atomic(
        &mut self,
        path: &str,
        bytes: &[u8],
        create_new: bool,
    ) -> Result<(), u32> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = self.full_guest_path(path);
        let parent = path.rsplit_once('\\').map(|(p, _)| p).unwrap_or("");
        let mut temporary = None;
        for _ in 0..128 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("{parent}\\.pockethle-atomic-{id:016x}.tmp");
            match self.open_file(&name, 3, 0, 1, false, 0) {
                Ok(open) => {
                    temporary = Some((name, open.handle));
                    break;
                }
                Err(80 | 183) => {}
                Err(error) => return Err(error),
            }
        }
        let (temporary, handle) = temporary.ok_or(80u32)?;
        let result = (|| {
            let mut written = 0;
            while written < bytes.len() {
                let n = self
                    .write(handle, &bytes[written..])
                    .ok_or_else(|| self.write_failure_error(handle))?;
                if n == 0 {
                    return Err(29);
                }
                written += n;
            }
            self.flush(handle).map_err(|e| io_error(&e))
        })();
        self.close(handle);
        let result = result.and_then(|_| {
            if create_new {
                self.rename(&temporary, &path)
            } else {
                self.replace_file(&path, &temporary)
            }
        });
        if result.is_err() {
            if let Err(code) = self.delete(&temporary) {
                if code != 2 {
                    log::error!("VFS atomic-store cleanup failed: WinCE error {code}");
                }
            }
        }
        result
    }
}

impl Vfs {
    pub(crate) fn queue_guest_snapshot_metadata(
        &mut self,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        if self.full_guest_path(path) != path {
            return Err("non-canonical database path".into());
        }
        if self.is_ram_path(path) {
            // The object-store record already owns these bytes and their RAM charge.
            if self
                .read_file_bytes(path, bytes.len())
                .map_err(|e| format!("CEDB RAM backing: {e}"))?
                != bytes
            {
                return Err("CEDB differs from saved RAM object store".into());
            }
        } else {
            let (host, _) = self
                .exact_path(path, true)
                .map_err(|e| format!("CEDB backing: {e}"))?;
            self.queue_snapshot_metadata_file(host, bytes);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atomic_store_respects_leases_readonly_and_create_new_on_ram_and_host() {
        for ram in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut v = Vfs::new();
            if ram {
                v.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
            } else {
                v.mount("\\", dir.path());
            }
            v.write_file_atomic("\\data", b"initial", true).unwrap();
            assert_eq!(
                v.write_file_atomic("\\data", b"replacement", true),
                Err(183)
            );
            let h = v.open_file("\\data", 1, 3, 3, false, 0).unwrap().handle;
            assert_eq!(
                v.write_file_atomic("\\data", b"replacement", false),
                Err(32)
            );
            v.close(h);
            v.set_attributes("\\data", 1).unwrap();
            assert_eq!(v.write_file_atomic("\\data", b"replacement", false), Err(5));
            v.set_attributes("\\data", 0).unwrap();
            assert_eq!(v.read_file_bytes("\\data", 7).unwrap(), b"initial");
            assert_eq!(v.read_file_bytes("\\data", 6), Err(13));
            v.write_file_atomic("\\data", b"new", false).unwrap();
            assert_eq!(v.read_file_bytes("\\data", 3).unwrap(), b"new");
            assert!(v.open_handles().is_empty());
            if !ram {
                assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
            }
        }
    }
}
