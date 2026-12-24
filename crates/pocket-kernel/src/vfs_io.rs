//! Bounded guest-file reads and replacing renames share the VFS contracts.
use super::*;

pub(super) struct StagedFile {
    pub(super) path: String,
    temporary: String,
    pub(super) handle: u32,
    pub(super) create_new: bool,
    attributes: Option<u32>,
}

impl Vfs {
    pub fn replace_file(&self, destination: &str, source: &str) -> Result<(), u32> {
        self.publish_file(destination, source, false, None)
    }

    fn publish_file(
        &self,
        destination: &str,
        source: &str,
        create_new: bool,
        attributes: Option<u32>,
    ) -> Result<(), u32> {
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
            self.publish_ram(source, destination, create_new)?;
        } else {
            self.publish_host(&mut state, source, destination, create_new)?;
        }
        state
            .temporary_files
            .retain(|name| !name.eq_ignore_ascii_case(&self.full_guest_path(source)));
        state.volume_usage.clear();
        state.time_overrides.remove(&destination_key);
        if let Some(time) = state.time_overrides.remove(&source_key) {
            state.time_overrides.insert(destination_key.clone(), time);
        }
        state.attributes.remove(&destination_key);
        let source_attributes = state.attributes.remove(&source_key);
        if let Some(attributes) = attributes.or(source_attributes) {
            state.attributes.insert(destination_key, attributes);
        }
        Ok(())
    }

    fn publish_ram(&self, source: &str, destination: &str, create_new: bool) -> Result<(), u32> {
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
        if create_new && store.files.contains_key(&destination) {
            return Err(183);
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
        Ok(())
    }
    fn publish_host(
        &self,
        state: &mut Shared,
        source: &str,
        destination: &str,
        create_new: bool,
    ) -> Result<(), u32> {
        let (source_host, source_mount) = self.exact_path(source, true)?;
        let (mut destination_host, destination_mount) = self.exact_path(destination, true)?;
        if !std::ptr::eq(source_mount, destination_mount) {
            return Err(17);
        }
        let source_metadata = source_host.metadata().map_err(|error| io_error(&error))?;
        if !source_metadata.is_file() || source_metadata.permissions().readonly() {
            return Err(5);
        }
        let destination_normal = self.normalise_guest_path(destination);
        // Preserve the installed spelling when replacing a visible lower file.
        if !destination_host.exists() {
            for mount in self
                .matching_mounts(&destination_normal)
                .into_iter()
                .filter(|mount| mount.read_only && mount.prefix == destination_mount.prefix)
            {
                if let Some(lower) = self.host_path_for_mount(mount, &destination_normal) {
                    match lower.metadata() {
                        Ok(_) if create_new => return Err(183),
                        Ok(metadata) if !metadata.is_file() => return Err(5),
                        Ok(_) => {
                            destination_host = self.writable_overlay_path(
                                destination_mount,
                                &lower,
                                &mount.host_dir,
                            )?;
                            break;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(io_error(&error)),
                    }
                }
            }
        }
        match destination_host.metadata() {
            Ok(metadata) if !metadata.is_file() || metadata.permissions().readonly() => {
                return Err(5);
            }
            Ok(_) if create_new => return Err(183),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&error)),
        }
        let source_normal = self.normalise_guest_path(source);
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
                if busy(state, &lower_key) {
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
                    source_marker = Some(Self::overlay_marker(source_mount, normal).ok_or(5u32)?);
                }
            }
        }
        Self::rename_with_marker(source_host, destination_host, source_marker)
    }
    fn rename_with_marker(
        source_host: PathBuf,
        destination_host: PathBuf,
        source_marker: Option<PathBuf>,
    ) -> Result<(), u32> {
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
        self.stage_file(path, create_new, None, |vfs, handle| {
            vfs.write_file_contents(handle, bytes)
        })
    }

    pub(crate) fn write_file_contents(&mut self, handle: u32, mut bytes: &[u8]) -> Result<(), u32> {
        while !bytes.is_empty() {
            let count = self
                .write(handle, bytes)
                .ok_or_else(|| self.write_failure_error(handle))?;
            if count == 0 {
                return Err(29);
            }
            bytes = &bytes[count..];
        }
        Ok(())
    }

    pub(super) fn stage_file(
        &mut self,
        path: &str,
        create_new: bool,
        attributes: Option<u32>,
        write: impl FnOnce(&mut Self, u32) -> Result<(), u32>,
    ) -> Result<(), u32> {
        let staged = self.begin_stage(path, create_new, attributes)?;
        let result = write(self, staged.handle);
        self.finish_stage(staged, result)
    }

    pub(super) fn begin_stage(
        &mut self,
        path: &str,
        create_new: bool,
        attributes: Option<u32>,
    ) -> Result<StagedFile, u32> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = self.full_guest_path(path);
        let parent = path.rsplit_once('\\').map(|(p, _)| p).unwrap_or("");
        for _ in 0..128 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("{parent}\\.pockethle-atomic-{id:016x}.tmp");
            match self.open_file(&name, 3, 0, 1, false, 0) {
                Ok(open) => {
                    return Ok(StagedFile {
                        path,
                        temporary: name,
                        handle: open.handle,
                        create_new,
                        attributes,
                    });
                }
                Err(80 | 183) => {}
                Err(error) => return Err(error),
            }
        }
        Err(80)
    }

    pub(super) fn finish_stage(
        &mut self,
        staged: StagedFile,
        result: Result<(), u32>,
    ) -> Result<(), u32> {
        let StagedFile {
            path,
            temporary,
            handle,
            create_new,
            attributes,
        } = staged;
        let result = result.and_then(|_| self.flush(handle).map_err(|error| io_error(&error)));
        self.close(handle);
        let result =
            result.and_then(|_| self.publish_file(&path, &temporary, create_new, attributes));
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
    fn interrupted_copy_never_publishes_or_leaves_open_handles() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        std::fs::write(&source, vec![1u8; 70000]).unwrap();
        std::fs::write(&target, b"keep").unwrap();
        for teardown in [false, true] {
            let mut vfs = Vfs::new();
            vfs.mount_save_dir("/", root.path());
            let p = vfs
                .begin_copy(7, 42, r"\source", r"\target", false)
                .unwrap();
            assert!(vfs.capture_file_snapshot().is_err());
            assert!(vfs.advance_copy(42, false).unwrap().is_some());
            vfs.retire_copies(|thread| thread != 7);
            assert!(vfs.is_open(p.source) && vfs.is_open(p.destination));
            if !teardown {
                vfs.retire_copies(|thread| thread == 7);
                assert!(!vfs.is_open(p.source) && !vfs.is_open(p.destination));
                assert!(vfs.capture_file_snapshot().is_ok());
            }
            drop(vfs);
            assert_eq!(std::fs::read(&target).unwrap(), b"keep");
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn copy_over_installed_file_keeps_its_spelling() {
        let installed = tempfile::tempdir().unwrap();
        let writable = tempfile::tempdir().unwrap();
        std::fs::write(installed.path().join("Mixed.TXT"), b"original").unwrap();
        std::fs::write(writable.path().join("source.txt"), b"copy").unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_read_only_filesystem("/", installed.path());
        vfs.mount_save_dir("/", writable.path());
        vfs.copy_file("/source.txt", "/mixed.txt", false).unwrap();
        assert_eq!(
            std::fs::read(writable.path().join("Mixed.TXT")).unwrap(),
            b"copy"
        );
        assert_eq!(
            std::fs::read(installed.path().join("Mixed.TXT")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn failed_staging_preserves_destination_and_releases_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_filesystem(r"\", dir.path());
        vfs.write_file_atomic(r"\old", b"existing", true).unwrap();
        let result = vfs.stage_file(r"\old", false, None, |vfs, handle| {
            vfs.write_file_contents(handle, b"partial")?;
            Err(29)
        });
        assert_eq!(result, Err(29));
        assert_eq!(std::fs::read(dir.path().join("old")).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(vfs.open_handles().is_empty());
    }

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
