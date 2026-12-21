//! Pocket CMD's COPY reads source FILETIMEs and applies them to the open
//! destination. All processes see the same host and emulated timestamps.
use super::*;
use std::{
    fs::FileTimes,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const UNIX_OFFSET: u64 = 116_444_736_000_000_000;

fn to_file_time(time: std::io::Result<SystemTime>) -> u64 {
    let epoch = UNIX_EPOCH - Duration::from_secs(11_644_473_600);
    time.ok()
        .and_then(|t| t.duration_since(epoch).ok())
        .and_then(|d| u64::try_from(d.as_nanos() / 100).ok())
        .unwrap_or(0)
}

pub(super) fn metadata_times(metadata: &std::fs::Metadata) -> [u64; 3] {
    [
        to_file_time(metadata.created()),
        to_file_time(metadata.accessed()),
        to_file_time(metadata.modified()),
    ]
}

fn from_file_time(time: u64) -> Result<SystemTime, u32> {
    if time > i64::MAX as u64 {
        return Err(87);
    }
    let delta = time.abs_diff(UNIX_OFFSET);
    let duration = Duration::new(delta / 10_000_000, (delta % 10_000_000) as u32 * 100);
    if time >= UNIX_OFFSET {
        UNIX_EPOCH.checked_add(duration)
    } else {
        UNIX_EPOCH.checked_sub(duration)
    }
    .ok_or(87)
}

// A zero FILETIME means no override. Only keep an emulated access or write
// time while its corresponding host timestamp remains unchanged.
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Overrides {
    values: [u64; 3],
    backing: [u64; 2],
    length: u64,
}

impl Overrides {
    pub(super) fn validate(&self) -> Result<(), String> {
        for value in self.values {
            if value != 0 {
                from_file_time(value).map_err(|_| "invalid VFS timestamp")?;
            }
        }
        Ok(())
    }
}

impl Shared {
    pub(super) fn effective_times(&self, key: &str, metadata: &std::fs::Metadata) -> [u64; 3] {
        let mut times = metadata_times(metadata);
        if let Some(saved) = self.time_overrides.get(key) {
            for (i, time) in times.iter_mut().enumerate() {
                if saved.values[i] != 0
                    && (i != 2 || saved.length == metadata.len())
                    && (i == 0 || saved.backing[i - 1] == *time)
                {
                    *time = saved.values[i];
                }
            }
        }
        times
    }

    fn apply_times(
        &mut self,
        key: String,
        metadata: &std::fs::Metadata,
        times: [Option<u64>; 3],
        write: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<(), u32> {
        let mut saved = self.time_overrides.get(&key).copied().unwrap_or_default();
        let full = self.time_overrides.len() >= 65536 && !self.time_overrides.contains_key(&key);
        #[cfg(not(windows))]
        if times[0].is_some() && full {
            return Err(8);
        }
        let mut emulated = false;
        if cfg!(windows) || times[1].is_some() || times[2].is_some() {
            if let Err(error) = write() {
                // Some Unix volumes allow file writes but reject explicit dates.
                // EACCES, EROFS and actual I/O failures must reach the guest.
                #[cfg(unix)]
                let unsupported = error.raw_os_error() == Some(libc::EPERM)
                    || error.kind() == std::io::ErrorKind::Unsupported;
                #[cfg(not(unix))]
                let unsupported = false;
                if !unsupported {
                    return Err(io_error(&error));
                }
                if full {
                    return Err(8);
                }
                log::warn!("Host rejected file timestamps for {key} ({error}), using VFS metadata");
                emulated = true;
            }
        }
        let host = metadata_times(metadata);
        for (i, value) in times.into_iter().enumerate() {
            if let Some(value) = value {
                saved.values[i] = if emulated || (i == 0 && !cfg!(windows)) {
                    value
                } else {
                    0
                };
                if i != 0 {
                    saved.backing[i - 1] = host[i];
                    if i == 2 {
                        saved.length = metadata.len();
                    }
                }
            }
        }
        if saved.values == [0; 3] {
            self.time_overrides.remove(&key);
        } else {
            self.time_overrides.insert(key, saved);
        }
        Ok(())
    }
}

impl Vfs {
    /// Creation/access/write timestamps. Zero means the store has no timestamp.
    pub fn file_times(&self, handle: u32) -> Option<[u64; 3]> {
        if let Some(open) = self.ram_handles.get(&handle) {
            return Some([open.lock().ok()?.file.lock().ok()?.time; 3]);
        }
        let state = self.shared.0.lock().ok()?;
        let open = self.handles.get(&handle)?.lock().ok()?;
        let metadata = open.file.metadata().ok()?;
        let key = open
            .host_path
            .canonicalize()
            .ok()?
            .to_string_lossy()
            .to_ascii_lowercase();
        Some(state.effective_times(&key, &metadata))
    }

    /// None and a zero FILETIME leave a field unchanged. Validate every field
    /// and write access before mutating any host or RAM metadata.
    pub fn set_file_times(&self, handle: u32, times: [Option<u64>; 3]) -> Result<(), u32> {
        let times = times.map(|t| t.filter(|t| *t != 0));
        let mut converted = [None; 3];
        for (slot, value) in converted.iter_mut().zip(times) {
            if let Some(value) = value {
                *slot = Some(from_file_time(value)?);
            }
        }
        let mut state = self.shared.0.lock().map_err(|_| 29u32)?;
        if let Some(open) = self.ram_handles.get(&handle) {
            let open = open.lock().map_err(|_| 29u32)?;
            if open.access == Access::Read || open.lease.as_ref().is_some_and(|l| l.access & 2 == 0)
            {
                return Err(5);
            }
            // Locate the shared RAM name, including an imported open description.
            let ram = self.ram.as_ref().ok_or(6u32)?;
            let files = ram.files.lock().map_err(|_| 29u32)?;
            if files.files.iter().any(|(key, entry)| {
                Arc::ptr_eq(entry, &open.file)
                    && state
                        .attributes
                        .get(&format!("ram:{key}"))
                        .is_some_and(|a| a & 1 != 0)
            }) {
                return Err(5);
            }
            // CE's RAM object store has one timestamp, unlike card file systems.
            if let Some(time) = times.into_iter().flatten().next_back() {
                open.file.lock().map_err(|_| 29u32)?.time = time;
            }
            return Ok(());
        }
        let open = self
            .handles
            .get(&handle)
            .ok_or(6u32)?
            .lock()
            .map_err(|_| 29u32)?;
        if open.access == Access::Read || open.lease.as_ref().is_some_and(|l| l.access & 2 == 0) {
            return Err(5);
        }
        let metadata = open.file.metadata().map_err(|e| io_error(&e))?;
        let key = open
            .host_path
            .canonicalize()
            .map_err(|e| io_error(&e))?
            .to_string_lossy()
            .to_ascii_lowercase();
        if metadata.permissions().readonly()
            || state.attributes.get(&key).is_some_and(|a| a & 1 != 0)
        {
            return Err(5);
        }
        if converted.iter().all(Option::is_none) {
            return Ok(());
        }
        let mut native = FileTimes::new();
        if let Some(time) = converted[1] {
            native = native.set_accessed(time);
        }
        if let Some(time) = converted[2] {
            native = native.set_modified(time);
        }
        #[cfg(windows)]
        if let Some(time) = converted[0] {
            use std::os::windows::fs::FileTimesExt;
            native = native.set_created(time);
        }
        state.apply_times(key, &metadata, times, || open.file.set_times(native))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn rejected_dates_survive_snapshot_and_rename_but_not_new_host_writes() {
        let dir = tempfile::tempdir().unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_filesystem("\\", dir.path());
        let path = dir.path().join("source");
        std::fs::write(&path, b"source").unwrap();
        let key = path
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        let meta = path.metadata().unwrap();
        let times = [UNIX_OFFSET + 10, UNIX_OFFSET + 20, UNIX_OFFSET + 30];
        {
            let mut state = vfs.shared.0.lock().unwrap();
            let fail = |code| Err(std::io::Error::from_raw_os_error(code));
            state
                .apply_times(key.clone(), &meta, times.map(Some), || fail(libc::EPERM))
                .unwrap();
            for code in [libc::EACCES, libc::EIO, libc::EROFS] {
                assert!(state
                    .apply_times(key.clone(), &meta, [Some(1); 3], || fail(code))
                    .is_err());
                assert_eq!(state.effective_times(&key, &meta), times);
            }
        }
        let snapshot = vfs.capture_metadata(&HashMap::new()).unwrap();
        let mut restored = Vfs::new();
        restored.mount_filesystem("\\", dir.path());
        restored.prepare_metadata(snapshot).unwrap();
        restored.rename("\\source", "\\target").unwrap();
        assert_eq!(restored.file_information("\\target").unwrap().times, times);
        let target = dir.path().join("target");
        std::fs::write(&target, b"changed").unwrap();
        assert_eq!(
            restored.file_information("\\target").unwrap().times[2],
            metadata_times(&target.metadata().unwrap())[2]
        );
        restored.delete("\\target").unwrap();
        assert!(restored.shared.0.lock().unwrap().time_overrides.is_empty());
    }

    #[test]
    fn copy_and_set_times_preserve_metadata_in_reopened_and_child_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut vfs = Vfs::new();
        vfs.mount("\\", dir.path());
        let h = vfs
            .open_file("\\source.txt", 3, 3, 2, false, 0)
            .unwrap()
            .handle;
        vfs.write(h, b"CMD copy fixture").unwrap();
        let times = [
            UNIX_OFFSET + 10_000_000,
            UNIX_OFFSET + 20_000_000,
            UNIX_OFFSET + 30_000_000,
        ];
        vfs.set_file_times(h, times.map(Some)).unwrap();
        assert_eq!(vfs.file_times(h), Some(times));
        let object = vfs.export_handle(h).unwrap();
        let mut child = Vfs::new();
        child.mount("\\", dir.path());
        child.attach_shared_context(vfs.shared_context());
        child.import_handle(42, object);
        assert_eq!(child.file_times(42), Some(times));
        child
            .set_file_times(42, [None, Some(0), Some(times[2] + 10_000_000)])
            .unwrap();
        assert_eq!(vfs.file_times(h).unwrap()[2], times[2] + 10_000_000);
        child.close(42);
        vfs.close(h);
        assert_eq!(
            vfs.file_information("\\source.txt").unwrap().times[0],
            times[0]
        );
        vfs.copy_file("\\source.txt", "\\copy.txt", true).unwrap();
        let copied = vfs.file_information("\\copy.txt").unwrap().times;
        assert_eq!(copied[0], times[0]);
        assert_eq!(copied[2], times[2] + 10_000_000);
        vfs.rename("\\copy.txt", "\\renamed.txt").unwrap();
        assert_eq!(vfs.file_information("\\renamed.txt").unwrap().times, copied);
    }

    #[test]
    fn invalid_or_read_only_set_times_cannot_change_backing_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let mut vfs = Vfs::new();
        vfs.mount("\\", dir.path());
        let h = vfs
            .open_file("\\file.txt", 3, 3, 2, false, 0)
            .unwrap()
            .handle;
        let before = vfs.file_times(h).unwrap();
        assert_eq!(
            vfs.set_file_times(h, [Some(UNIX_OFFSET), None, Some(u64::MAX)]),
            Err(87)
        );
        assert_eq!(vfs.file_times(h).unwrap(), before);
        vfs.set_attributes("\\file.txt", 1).unwrap();
        assert_eq!(
            vfs.set_file_times(h, [None, None, Some(UNIX_OFFSET)]),
            Err(5)
        );
        assert_eq!(vfs.file_times(h).unwrap(), before);
        vfs.close(h);
        let h = vfs
            .open_file("\\file.txt", 1, 3, 3, false, 0)
            .unwrap()
            .handle;
        assert_eq!(vfs.set_file_times(h, [None; 3]), Err(5));
        assert_eq!(vfs.set_file_times(0, [None; 3]), Err(6));
    }

    #[test]
    fn setting_overlay_times_preserves_original_image_metadata() {
        let image = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        let original = image.path().join("copy.txt");
        std::fs::write(&original, b"original ROM bytes").unwrap();
        let before = metadata_times(&original.metadata().unwrap());
        let mut vfs = Vfs::new();
        vfs.mount_read_only("\\Windows\\", image.path());
        vfs.mount_save_dir("\\Windows\\", saved.path());
        let handle = vfs
            .open_file("\\Windows\\copy.txt", 3, 3, 3, false, 0)
            .unwrap()
            .handle;
        let time = UNIX_OFFSET + 40_000_000;
        vfs.set_file_times(handle, [Some(time), None, Some(time)])
            .unwrap();
        assert_eq!(vfs.file_times(handle).unwrap()[2], time);
        assert_eq!(metadata_times(&original.metadata().unwrap())[2], before[2]);
        assert_eq!(std::fs::read(original).unwrap(), b"original ROM bytes");
    }

    #[test]
    fn ram_timestamps_follow_shared_file_identity_and_rename() {
        let ram = crate::memory_division::MemoryDivision::default();
        let mut vfs = Vfs::new();
        vfs.attach_ram(Some(ram.clone()));
        let h = vfs
            .open_file("\\copy.txt", 3, 3, 2, false, 0)
            .unwrap()
            .handle;
        let mut child = Vfs::new();
        child.attach_ram(Some(ram));
        child.attach_shared_context(vfs.shared_context());
        child.import_handle(42, vfs.export_handle(h).unwrap());
        let times = [
            UNIX_OFFSET + 10_000_000,
            UNIX_OFFSET + 20_000_000,
            UNIX_OFFSET + 30_000_000,
        ];
        child.set_file_times(42, times.map(Some)).unwrap();
        assert_eq!(vfs.file_times(h), Some([times[2]; 3]));
        assert_eq!(
            vfs.file_information("\\copy.txt").unwrap().times,
            [times[2]; 3]
        );
        vfs.close(h);
        child.close(42);
        vfs.rename("\\copy.txt", "\\renamed.txt").unwrap();
        assert_eq!(
            child.file_information("\\renamed.txt").unwrap().times,
            [times[2]; 3]
        );
    }
}
