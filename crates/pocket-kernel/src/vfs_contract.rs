//! File contracts shared by all CPUs of one emulated device.
use super::*;
#[path = "vfs_console.rs"]
mod console;
#[path = "vfs_io.rs"]
mod file_io;
pub use console::ConsoleSnapshot;
#[path = "vfs_metadata.rs"]
mod metadata;
#[path = "vfs_timestamps.rs"]
mod timestamps;
pub use metadata::MetadataSnapshot;
use std::sync::Weak;

const BLUETOOTH_DRIVER_LEASE: &str = "bluetooth:BTH1";
const VIBRATION_DRIVER_LEASE: &str = "vibration:VIB1";
const PAL_DRIVER_LEASE: &str = "telephony:PAL1";
const GPS_DRIVER_LEASE: &str = "gps:GPS1";
const CAMERA_DRIVER_LEASE: &str = "camera:CAM1";
#[path = "vfs_snapshot.rs"]
mod snapshot;
#[path = "vfs_temporary.rs"]
mod temporary;
pub(crate) use snapshot::read_snapshot_record;
pub use snapshot::{SnapshotFileCommit, SnapshotFileWrites, VfsFileSnapshot};
pub use temporary::TemporaryFiles;

#[derive(Clone, Default)]
pub struct VfsShared(pub(super) Arc<Mutex<Shared>>);
#[derive(Default)]
pub(super) struct Shared {
    pub(super) leases: HashMap<String, Vec<Weak<Lease>>>,
    // Shared by processes/duplicate handles, under the same gate as quota checks.
    // Rescan at opens, namespace changes and explicit space queries; byte writes
    // adjust the exact logical length instead of walking Flash Disk every time.
    volume_usage: HashMap<PathBuf, u64>,
    #[cfg(test)]
    volume_scans: usize,
    attributes: HashMap<String, u32>,
    time_overrides: HashMap<String, timestamps::Overrides>,
    temporary_files: std::collections::HashSet<String>,
    bluetooth: crate::bluetooth::Service,
    camera: crate::camera::Service,
    gps: crate::gps::Service,
    vibration: crate::vibration::Service,
    radio_mode: crate::device_status::RadioMode,
}
impl Shared {
    fn volume_used(&mut self, root: &Path) -> Result<u64, u32> {
        if let Some(&bytes) = self.volume_usage.get(root) {
            return Ok(bytes);
        }
        let bytes = used(root)?;
        #[cfg(test)]
        {
            self.volume_scans += 1;
        }
        self.volume_usage.insert(root.to_path_buf(), bytes);
        Ok(bytes)
    }
}
#[derive(Debug)]
pub(super) struct Lease {
    pub access: u32,
    pub(super) mapped: std::sync::atomic::AtomicUsize,
    share: u32,
    pub(super) volume: Option<(PathBuf, u64)>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FindEntry {
    pub name: String,
    pub info: FileInfo,
}

/// Metadata query independent of open handles and their sharing mode.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileInfo {
    pub attributes: u32,
    /// Creation, last access and last write, in 100 ns ticks since 1601.
    /// Zero means the backing store does not provide that timestamp.
    pub times: [u64; 3],
    pub size: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct OpenResult {
    pub handle: u32,
    pub existed: bool,
}
fn io_error(e: &std::io::Error) -> u32 {
    match e.kind() {
        std::io::ErrorKind::NotFound => 2,
        std::io::ErrorKind::PermissionDenied => 5,
        std::io::ErrorKind::AlreadyExists => 183,
        std::io::ErrorKind::DirectoryNotEmpty => 145,
        std::io::ErrorKind::InvalidInput => 87,
        _ => 29,
    }
}
fn used(root: &Path) -> Result<u64, u32> {
    let mut total = 0u64;
    for entry in std::fs::read_dir(root).map_err(|e| io_error(&e))? {
        let e = entry.map_err(|e| io_error(&e))?;
        let m = e.path().symlink_metadata().map_err(|e| io_error(&e))?;
        if m.is_symlink() {
            continue;
        }
        total = total.saturating_add(if m.is_dir() {
            used(&e.path())?
        } else {
            m.len()
        });
    }
    Ok(total)
}
// A removable card contains both the installed files and the save layer.
// More specific install mounts can point inside either directory.
fn card_usage(mounts: &[Mount], selected: &Mount) -> Result<Option<u64>, u32> {
    let Some(card) = mounts
        .iter()
        .filter(|m| m.storage_card && selected.prefix.starts_with(&m.prefix))
        .max_by_key(|m| m.prefix.len())
    else {
        return Ok(None);
    };
    let mut roots = Vec::<PathBuf>::new();
    for mount in mounts
        .iter()
        .filter(|m| m.prefix == card.prefix || m.prefix == selected.prefix)
    {
        let root = match mount.host_dir.canonicalize() {
            Ok(root) => root,
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && mount.host_dir != selected.host_dir =>
            {
                continue
            }
            Err(e) => return Err(io_error(&e)),
        };
        if !roots.iter().any(|parent| root.starts_with(parent)) {
            roots.retain(|child| !child.starts_with(&root));
            roots.push(root);
        }
    }
    let mut bytes = 0u64;
    for root in roots {
        bytes = bytes.saturating_add(used(&root)?);
    }
    Ok(Some(bytes))
}

fn busy(state: &mut Shared, key: &str) -> bool {
    state.leases.retain(|_, v| {
        v.retain(|l| l.strong_count() != 0);
        !v.is_empty()
    });
    state.leases.get(key).is_some_and(|v| !v.is_empty())
}
#[derive(Clone, Copy, Debug)]
pub struct CopyProgress {
    pub source: u32,
    pub destination: u32,
    pub size: u64,
    pub transferred: u64,
}

pub(super) struct PendingCopy {
    thread: usize,
    copy: FileCopy,
}

struct FileCopy {
    progress: CopyProgress,
    dest: file_io::StagedFile,
    times: [u64; 3],
}

impl FileCopy {
    fn advance(&mut self, vfs: &mut Vfs, single_chunk: bool) -> Result<(), u32> {
        let p = &mut self.progress;
        if p.transferred >= p.size {
            return Ok(());
        }
        if vfs.position(p.source) != Some(p.transferred)
            || vfs.position(p.destination) != Some(p.transferred)
        {
            return Err(87);
        }
        let mut buffer = vec![0u8; (p.size - p.transferred).min(64 * 1024) as usize];
        while p.transferred < p.size {
            let limit = (p.size - p.transferred).min(buffer.len() as u64) as usize;
            let n = vfs
                .read(p.source, &mut buffer[..limit])
                .filter(|n| *n != 0)
                .ok_or_else(|| vfs.read_failure_error(p.source))?;
            vfs.write_file_contents(p.destination, &buffer[..n])?;
            p.transferred += n as u64;
            if single_chunk {
                break;
            }
        }
        Ok(())
    }

    fn finish(self, vfs: &mut Vfs, result: Result<(), u32>) -> Result<(), u32> {
        let result =
            result.and_then(|_| vfs.set_file_times(self.dest.handle, self.times.map(Some)));
        let exclusive = self.dest.create_new;
        let result = vfs.finish_stage(self.dest, result);
        vfs.close(self.progress.source);
        result.map_err(|error| if exclusive && error == 183 { 80 } else { error })
    }
}

impl Drop for Vfs {
    fn drop(&mut self) {
        self.retire_copies(|_| true);
    }
}

impl Vfs {
    /// Copy through guest file contracts, including sharing and volume quota.
    pub fn copy_file(&mut self, from: &str, to: &str, fail_if_exists: bool) -> Result<(), u32> {
        self.copy_with_attributes(from, to, fail_if_exists, 0x27)
    }

    fn copy_with_attributes(
        &mut self,
        from: &str,
        to: &str,
        fail_if_exists: bool,
        attribute_mask: u32,
    ) -> Result<(), u32> {
        let mut copy = self.prepare_copy(from, to, fail_if_exists, attribute_mask)?;
        let result = copy.advance(self, false);
        copy.finish(self, result)
    }

    fn prepare_copy(
        &mut self,
        from: &str,
        to: &str,
        fail_if_exists: bool,
        attribute_mask: u32,
    ) -> Result<FileCopy, u32> {
        let source = self.open_file(from, 1, 1, 3, false, 0)?.handle;
        let result = (|| {
            let size = self.size(source).ok_or(30u32)?;
            let dest_key = match self.file_key(to, true) {
                Ok(key) => Some(key),
                // The destination parent may still be in the lower layer.
                // stage_file validates it and materializes it before writing.
                Err(3) => None,
                Err(code) => return Err(code),
            };
            let source_key = if let Some(file) = self.handles.get(&source) {
                file.lock()
                    .map_err(|_| 30u32)?
                    .host_path
                    .canonicalize()
                    .map_err(|e| io_error(&e))?
                    .to_string_lossy()
                    .to_ascii_lowercase()
            } else {
                self.file_key(from, false)?
            };
            if dest_key.as_ref() == Some(&source_key) {
                return Err(87);
            }
            if fail_if_exists && self.attributes(to).is_ok() {
                return Err(80);
            }
            if !self.is_ram_path(to) {
                let (host, mount) = self.exact_path(to, true)?;
                if let Some((root, total)) = Self::quota(mount) {
                    let old = host.metadata().map(|m| m.len()).unwrap_or(0);
                    if size.saturating_sub(old) > total.saturating_sub(used(&root)?) {
                        return Err(112);
                    }
                }
            }
            let attrs = self.attributes(from)? & attribute_mask;
            let times = self.file_times(source).ok_or(30u32)?;
            let attrs = if attrs == 0 { 0x80 } else { attrs };
            let dest = self.begin_stage(to, fail_if_exists, Some(attrs))?;
            Ok(FileCopy {
                progress: CopyProgress {
                    source,
                    destination: dest.handle,
                    size,
                    transferred: 0,
                },
                dest,
                times,
            })
        })();
        if result.is_err() {
            self.close(source);
        }
        result
    }

    /// Keep transfer state outside the guest-writable callback frame.
    pub fn begin_copy(
        &mut self,
        thread: usize,
        frame: u32,
        from: &str,
        to: &str,
        exclusive: bool,
    ) -> Result<CopyProgress, u32> {
        if self.copies.contains_key(&frame) {
            return Err(87);
        }
        let copy = self.prepare_copy(from, to, exclusive, 0x27)?;
        let progress = copy.progress;
        self.copies.insert(frame, PendingCopy { thread, copy });
        Ok(progress)
    }

    pub fn advance_copy(&mut self, frame: u32, quiet: bool) -> Result<Option<CopyProgress>, u32> {
        let mut pending = self.copies.remove(&frame).ok_or(6u32)?;
        let copy = &mut pending.copy;
        let before = copy.progress.transferred;
        let result = copy
            .advance(self, !quiet)
            .map(|()| (!quiet && before != copy.progress.transferred).then_some(copy.progress));
        self.copies.insert(frame, pending);
        result
    }

    pub fn publish_copy(&mut self, frame: u32) -> Result<String, u32> {
        let copy = self.copies.remove(&frame).ok_or(6u32)?.copy;
        let path = copy.dest.path.clone();
        copy.finish(self, Ok(()))?;
        Ok(path)
    }

    pub fn abort_copy(&mut self, frame: u32) {
        if let Some(pending) = self.copies.remove(&frame) {
            let _ = pending.copy.finish(self, Err(1235));
        }
    }

    pub(crate) fn retire_copies(&mut self, finished: impl Fn(usize) -> bool) {
        if self.copies.is_empty() {
            return;
        }
        let abandoned: Vec<_> = self
            .copies
            .iter()
            .filter_map(|(&frame, p)| finished(p.thread).then_some(frame))
            .collect();
        for frame in abandoned {
            self.abort_copy(frame);
        }
    }

    pub fn shared_context(&self) -> VfsShared {
        self.shared.clone()
    }
    pub fn attach_shared_context(&mut self, shared: VfsShared) {
        self.bluetooth.service = shared.0.lock().unwrap().bluetooth.clone();
        self.shared = shared;
    }
    pub fn vibration_service(&self) -> crate::vibration::Service {
        self.shared.0.lock().unwrap().vibration.clone()
    }
    pub fn set_vibration_service(&self, service: crate::vibration::Service) {
        self.shared.0.lock().unwrap().vibration = service;
    }
    pub fn gps_service(&self) -> crate::gps::Service {
        self.shared.0.lock().unwrap().gps.clone()
    }
    pub fn set_gps_service(&self, service: crate::gps::Service) {
        self.shared.0.lock().unwrap().gps = service;
    }
    pub fn set_radio_mode(&self, mode: crate::device_status::RadioMode) {
        self.shared.0.lock().unwrap().radio_mode = mode;
    }
    pub fn radio_mode(&self) -> crate::device_status::RadioMode {
        self.shared.0.lock().unwrap().radio_mode.clone()
    }
    pub fn camera_service(&self) -> crate::camera::Service {
        self.shared.0.lock().unwrap().camera.clone()
    }
    pub fn set_camera_service(&self, service: crate::camera::Service) {
        self.shared.0.lock().unwrap().camera = service;
    }
    pub(super) fn bluetooth_service(&self) -> crate::bluetooth::Service {
        self.shared.0.lock().unwrap().bluetooth.clone()
    }
    pub(super) fn set_shared_bluetooth_service(&self, service: crate::bluetooth::Service) {
        self.shared.0.lock().unwrap().bluetooth = service;
    }
    fn exact_path(&self, path: &str, write: bool) -> Result<(PathBuf, &Mount), u32> {
        self.exact_path_with(path, write, &mut |_, dir, name| host_child(dir, name))
    }

    fn exact_path_with(
        &self,
        path: &str,
        write: bool,
        child: &mut impl FnMut(&Mount, &Path, &std::ffi::OsStr) -> PathBuf,
    ) -> Result<(PathBuf, &Mount), u32> {
        let spelling = self.spelled_guest_path(path);
        let mounts = self.matching_mounts(&spelling.to_ascii_lowercase());
        let first = *mounts.first().ok_or(3u32)?;
        // A more specific read-only mount cannot be bypassed through a broader writable root.
        let (host, mount) = if write {
            let mount = mounts
                .into_iter()
                .find(|m| m.prefix == first.prefix && !m.read_only)
                .ok_or(5u32)?;
            let host = self
                .host_path_for_mount_with(mount, &spelling, child)
                .ok_or(5u32)?;
            (host, mount)
        } else {
            // Private backing must not hide installed assets or expose private files.
            mounts
                .into_iter()
                .find_map(|mount| {
                    self.host_path_for_mount_with(mount, &spelling, child)
                        .map(|host| (host, mount))
                })
                .ok_or(5u32)?
        };
        let root = mount.host_dir.canonicalize().map_err(|e| io_error(&e))?;
        let ancestor = host
            .ancestors()
            .find(|p| p.exists())
            .ok_or(3u32)?
            .canonicalize()
            .map_err(|e| io_error(&e))?;
        if !ancestor.starts_with(root) {
            return Err(5);
        }
        Ok((host, mount))
    }
    pub(super) fn writable_overlay_path(
        &self,
        mount: &Mount,
        source: &Path,
        source_root: &Path,
    ) -> Result<PathBuf, u32> {
        let relative = source.strip_prefix(source_root).map_err(|_| 5u32)?;
        let spelling = format!(
            "{}{}",
            mount.prefix,
            relative.to_string_lossy().replace('\\', "/")
        );
        self.host_path_for_mount(mount, &spelling).ok_or(5u32)
    }

    /// Materialize a parent that already exists in the merged guest namespace.
    fn materialize_overlay_parent(&self, path: &str, target: &Path) -> Result<(), u32> {
        let parent = target.parent().ok_or(3u32)?;
        match parent.metadata() {
            Ok(meta) if meta.is_dir() => return Ok(()),
            Ok(_) => return Err(3),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&error)),
        }
        let (guest_parent, _) = path.trim_end_matches('/').rsplit_once('/').ok_or(3u32)?;
        for layer in self.matching_mounts(guest_parent) {
            let Some(source) = self.host_path_for_mount(layer, guest_parent) else {
                continue;
            };
            let Ok(metadata) = source.metadata() else {
                continue;
            };
            if !metadata.is_dir() {
                return Err(3);
            }
            let source = source.canonicalize().map_err(|e| io_error(&e))?;
            let root = layer.host_dir.canonicalize().map_err(|e| io_error(&e))?;
            if !source.starts_with(root) {
                return Err(5);
            }
            return std::fs::create_dir_all(parent).map_err(|e| io_error(&e));
        }
        Err(3)
    }

    fn file_key(&self, path: &str, write: bool) -> Result<String, u32> {
        if self.is_ram_path(path) {
            return self.ram_key(path).map(|k| format!("ram:{k}")).ok_or(87);
        }
        let (host, _) = self.exact_path(path, write)?;
        let resolved = if host.exists() {
            host.canonicalize().map_err(|e| io_error(&e))?
        } else {
            let parent = host
                .parent()
                .ok_or(3u32)?
                .canonicalize()
                .map_err(|_| 3u32)?;
            parent.join(host.file_name().ok_or(87u32)?)
        };
        Ok(resolved.to_string_lossy().to_ascii_lowercase())
    }
    fn quota(mount: &Mount) -> Option<(PathBuf, u64)> {
        (mount.prefix == "/flash disk/").then(|| {
            (
                mount
                    .host_dir
                    .canonicalize()
                    .unwrap_or_else(|_| mount.host_dir.clone()),
                32 * 1024 * 1024,
            )
        })
    }
    /// Legacy internal callers retain their create-parent convenience; guest APIs use open_file.
    pub fn open(&mut self, path: &str, access: Access, create: bool) -> Option<u32> {
        if create && !self.is_ram_path(path) {
            if let Ok((host, _)) = self.exact_path(path, true) {
                if let Some(p) = host.parent() {
                    std::fs::create_dir_all(p).ok();
                }
            }
        }
        let bits = match access {
            Access::Read => 1,
            Access::Write => 2,
            Access::ReadWrite => 3,
        };
        let disposition = if create {
            if access == Access::Write {
                2
            } else {
                4
            }
        } else {
            3
        };
        self.open_file(path, bits, 3, disposition, false, 0)
            .ok()
            .map(|r| r.handle)
    }
    pub fn open_pal(&mut self, access: u32, share: u32, disposition: u32) -> Result<u32, u32> {
        if access > 3 || share & !3 != 0 || disposition != 3 {
            return Err(87);
        }
        let mut state = self.shared.0.lock().unwrap();
        let key = PAL_DRIVER_LEASE;
        busy(&mut state, key);
        if state.leases.get(key).is_some_and(|leases| {
            leases
                .iter()
                .filter_map(Weak::upgrade)
                .any(|lease| access & !lease.share != 0 || lease.access & !share != 0)
        }) {
            return Err(32);
        }
        let handle = self.next_handle;
        self.next_handle = handle.checked_add(1).ok_or(8u32)?;
        let lease = Arc::new(Lease {
            mapped: Default::default(),
            access,
            share,
            volume: None,
        });
        state
            .leases
            .entry(key.into())
            .or_default()
            .push(Arc::downgrade(&lease));
        self.pal_handles
            .insert(handle, Arc::new(PalOpen::new(lease, PalState::default())));
        Ok(handle)
    }

    pub fn open_file(
        &mut self,
        path: &str,
        access: u32,
        share: u32,
        disposition: u32,
        append: bool,
        attributes: u32,
    ) -> Result<OpenResult, u32> {
        if path.is_empty() || access > 3 || share & !3 != 0 || !(1..=5).contains(&disposition) {
            return Err(87);
        }
        let normal = self.normalise_guest_path(path);
        // CON: and NUL: are global devices, never files in a ROM/RAM mount.
        match normal.rsplit('/').next() {
            Some("con:" | "con0:" | "con1:") => {
                return self.open_console_device(access).map(|handle| OpenResult {
                    handle,
                    existed: true,
                })
            }
            Some("nul:" | "nul") => {
                return self.open_null_device(access).map(|handle| OpenResult {
                    handle,
                    existed: true,
                })
            }
            _ => {}
        }
        if normal.rsplit('/').next() == Some("bth1:") {
            if disposition != 3 {
                return Err(87);
            }
            let mut state = self.shared.0.lock().unwrap();
            let key = BLUETOOTH_DRIVER_LEASE;
            busy(&mut state, key);
            if state.leases.get(key).is_some_and(|leases| {
                leases
                    .iter()
                    .filter_map(Weak::upgrade)
                    .any(|l| access & !l.share != 0 || l.access & !share != 0)
            }) {
                return Err(32);
            }
            let lease = Arc::new(Lease {
                mapped: Default::default(),
                access,
                share,
                volume: None,
            });
            let handle = self.next_handle;
            self.next_handle = self.next_handle.checked_add(1).ok_or(8u32)?;
            self.bluetooth_driver_handles.insert(
                handle,
                Arc::new(BluetoothDriverOpen {
                    service: state.bluetooth.clone(),
                    access,
                    _lease: lease.clone(),
                }),
            );
            state
                .leases
                .entry(key.into())
                .or_default()
                .push(Arc::downgrade(&lease));
            return Ok(OpenResult {
                handle,
                existed: true,
            });
        }
        if normal.rsplit('/').next() == Some("vib1:") {
            if disposition != 3 {
                return Err(87);
            }
            let mut state = self.shared.0.lock().unwrap();
            let key = VIBRATION_DRIVER_LEASE;
            busy(&mut state, key);
            if state.leases.get(key).is_some_and(|leases| {
                leases
                    .iter()
                    .filter_map(Weak::upgrade)
                    .any(|l| access & !l.share != 0 || l.access & !share != 0)
            }) {
                return Err(32);
            }
            let service = state.vibration.clone();
            let lease = Arc::new(Lease {
                mapped: Default::default(),
                access,
                share,
                volume: None,
            });
            let handle = self.next_handle;
            self.next_handle = self.next_handle.checked_add(1).ok_or(8u32)?;
            self.vibration_handles.insert(
                handle,
                Arc::new(VibrationOpen {
                    service,
                    access,
                    _lease: lease.clone(),
                }),
            );
            state
                .leases
                .entry(key.into())
                .or_default()
                .push(Arc::downgrade(&lease));
            return Ok(OpenResult {
                handle,
                existed: true,
            });
        }
        if normal.rsplit('/').next() == Some("gps1:") {
            if disposition != 3 {
                return Err(87);
            }
            let mut state = self.shared.0.lock().unwrap();
            let key = GPS_DRIVER_LEASE;
            busy(&mut state, key);
            if state.leases.get(key).is_some_and(|leases| {
                leases.iter().filter_map(Weak::upgrade).any(|l| {
                    access & !l.share != 0
                        || l.access & !share != 0
                        || (access & 2 != 0 && l.access & 2 != 0)
                })
            }) {
                return Err(32);
            }
            let device = state.gps.open()?;
            let lease = Arc::new(Lease {
                mapped: Default::default(),
                access,
                share,
                volume: None,
            });
            let handle = self.next_handle;
            self.next_handle = self.next_handle.checked_add(1).ok_or(8u32)?;
            self.gps_handles.insert(
                handle,
                Arc::new(GpsOpen {
                    device,
                    access,
                    _lease: lease.clone(),
                }),
            );
            state
                .leases
                .entry(key.into())
                .or_default()
                .push(Arc::downgrade(&lease));
            return Ok(OpenResult {
                handle,
                existed: true,
            });
        }
        if normal.rsplit('/').next() == Some("cam1:") {
            if disposition != 3 {
                return Err(87);
            }
            let mut state = self.shared.0.lock().unwrap();
            let key = CAMERA_DRIVER_LEASE;
            busy(&mut state, key);
            if state.leases.get(key).is_some_and(|leases| {
                leases
                    .iter()
                    .filter_map(Weak::upgrade)
                    .any(|l| access & !l.share != 0 || l.access & !share != 0)
            }) {
                return Err(32);
            }
            let device = state.camera.open()?;
            let lease = Arc::new(Lease {
                mapped: Default::default(),
                access,
                share,
                volume: None,
            });
            let handle = self.next_handle;
            self.next_handle = self.next_handle.checked_add(1).ok_or(8u32)?;
            self.camera_handles.insert(
                handle,
                Arc::new(CameraOpen {
                    device,
                    access,
                    _lease: lease.clone(),
                }),
            );
            state
                .leases
                .entry(key.into())
                .or_default()
                .push(Arc::downgrade(&lease));
            return Ok(OpenResult {
                handle,
                existed: true,
            });
        }

        if let Some(index) = normal
            .rsplit('/')
            .next()
            .and_then(|s| s.strip_prefix("com"))
            .and_then(|s| s.strip_suffix(':'))
            .and_then(|s| s.parse::<u32>().ok())
        {
            if disposition != 3 {
                return Err(87);
            }
            let (registration, port) = self.bluetooth.service.registered_port(index).ok_or(2u32)?;
            let key = format!("bluetooth:COM{index}:{registration}");
            let mut state = self.shared.0.lock().unwrap();
            busy(&mut state, &key);
            if state.leases.get(&key).is_some_and(|leases| {
                leases
                    .iter()
                    .filter_map(Weak::upgrade)
                    .any(|l| access & !l.share != 0 || l.access & !share != 0)
            }) {
                return Err(32);
            }
            let lease = Arc::new(Lease {
                mapped: Default::default(),
                access,
                share,
                volume: None,
            });
            let handle = self.next_handle;
            self.next_handle = self.next_handle.checked_add(1).ok_or(8u32)?;
            self.bluetooth_handles.insert(
                handle,
                Arc::new(BluetoothOpen {
                    index,
                    registration,
                    port,
                    access,
                    _lease: lease.clone(),
                }),
            );
            state
                .leases
                .entry(key)
                .or_default()
                .push(Arc::downgrade(&lease));
            return Ok(OpenResult {
                handle,
                existed: true,
            });
        }
        let device = normal
            .rsplit('/')
            .next()
            .is_some_and(|p| p == "mas1:" || p == "reg1:" || p == "vol:");
        if device {
            if disposition != 3 {
                return Err(87);
            }
            let a = match access {
                2 => Access::Write,
                3 => Access::ReadWrite,
                _ => Access::Read,
            };
            return self
                .open_legacy(path, a, false)
                .map(|handle| OpenResult {
                    handle,
                    existed: true,
                })
                .ok_or(2);
        }
        if disposition == 5 && access & 2 == 0 {
            return Err(87);
        }
        let mut host = None;
        let mut volume = None;
        let mut read_only = false;
        let key = if self.is_ram_path(path) {
            self.file_key(path, false)?
        } else {
            let (exact, mount) = self.exact_path(
                path,
                access & 2 != 0 || disposition == 1 || disposition == 2,
            )?;
            volume = Self::quota(mount);
            read_only = mount.read_only;
            // Preserve the validated wrapped-install fallback for reads only.
            let mut target = if access == 1 && disposition == 3 {
                self.resolve(path).unwrap_or(exact)
            } else {
                exact
            };
            let root = mount.host_dir.canonicalize().map_err(|e| io_error(&e))?;
            let ancestor = target
                .ancestors()
                .find(|p| p.exists())
                .ok_or(3u32)?
                .canonicalize()
                .map_err(|e| io_error(&e))?;
            if !ancestor.starts_with(&root)
                && !(access == 1
                    && disposition == 3
                    && self.matching_mounts(path).iter().any(|m| {
                        m.host_dir
                            .canonicalize()
                            .is_ok_and(|root| ancestor.starts_with(root))
                    }))
            {
                return Err(5);
            }
            // Copy-on-write: OPEN_ALWAYS/OPEN_EXISTING with write access
            // must preserve an installed file from the read-only lower layer.
            // Creating an empty overlay file instead silently destroys the
            // guest's view of archives and databases opened read/write.
            let normal = self.normalise_guest_path(path);
            let lower = if !read_only && !target.exists() {
                self.matching_mounts(&normal)
                    .into_iter()
                    .filter(|m| m.read_only && m.prefix == mount.prefix)
                    .find_map(|m| {
                        let candidate = self.host_path_for_mount(m, &normal)?;
                        candidate.is_file().then(|| (candidate, &m.host_dir))
                    })
            } else {
                None
            };
            if lower.is_some() && disposition == 1 {
                return Err(80);
            }
            // Opening an existing file for writing must not rename it. The
            // lookup key is case folded, but directory enumeration preserves
            // the installed spelling when materializing a writable copy.
            if let Some((source, source_root)) = &lower {
                target = self.writable_overlay_path(mount, source, source_root)?;
            }
            // Materialize only directories which already exist in the merged
            // guest filesystem. An actually missing parent still fails.
            if !read_only && (matches!(disposition, 1 | 2 | 4) || lower.is_some()) {
                self.materialize_overlay_parent(&normal, &target)?;
            }
            if let Some((source, source_root)) = lower {
                let source = source.canonicalize().map_err(|e| io_error(&e))?;
                let source_root = source_root.canonicalize().map_err(|e| io_error(&e))?;
                if !source.starts_with(source_root) {
                    return Err(5);
                }
                let source_key = source.to_string_lossy().to_ascii_lowercase();
                let mut state = self.shared.0.lock().unwrap();
                busy(&mut state, &source_key);
                if state.leases.get(&source_key).is_some_and(|leases| {
                    leases
                        .iter()
                        .filter_map(Weak::upgrade)
                        .any(|l| access & !l.share != 0 || l.access & !share != 0)
                }) {
                    return Err(32);
                }
                if access & 2 != 0
                    && state
                        .attributes
                        .get(&source_key)
                        .is_some_and(|a| a & 1 != 0)
                {
                    return Err(5);
                }
                if matches!(disposition, 2 | 5)
                    && state.leases.get(&source_key).is_some_and(|leases| {
                        leases
                            .iter()
                            .filter_map(Weak::upgrade)
                            .any(|l| l.mapped.load(std::sync::atomic::Ordering::Relaxed) != 0)
                    })
                {
                    return Err(1224);
                }
                pocket_host_fs::copy_data(source, &target).map_err(|e| io_error(&e))?;
            }
            let k = if target.exists() {
                target.canonicalize().map_err(|e| io_error(&e))?
            } else {
                target
                    .parent()
                    .ok_or(3u32)?
                    .canonicalize()
                    .map_err(|_| 3u32)?
                    .join(target.file_name().ok_or(87u32)?)
            }
            .to_string_lossy()
            .to_ascii_lowercase();
            host = Some(target);
            k
        };
        let shared = self.shared.clone();
        let mut state = shared.0.lock().unwrap();
        busy(&mut state, &key);
        if state.leases.get(&key).is_some_and(|leases| {
            leases
                .iter()
                .filter_map(Weak::upgrade)
                .any(|l| access & !l.share != 0 || l.access & !share != 0)
        }) {
            return Err(32);
        }
        if (disposition == 2 || disposition == 5)
            && state.leases.get(&key).is_some_and(|leases| {
                leases
                    .iter()
                    .filter_map(Weak::upgrade)
                    .any(|l| l.mapped.load(std::sync::atomic::Ordering::Relaxed) != 0)
            })
        {
            return Err(1224); // ERROR_USER_MAPPED_FILE
        }
        let existed = if let Some(p) = &host {
            p.exists()
        } else {
            self.ram_file_size(path).is_some()
        };
        if !existed && read_only {
            return Err(5);
        }
        if disposition == 1 && existed {
            return Err(80);
        }
        if (disposition == 3 || disposition == 5) && !existed {
            return Err(2);
        }
        if access & 2 != 0 && state.attributes.get(&key).is_some_and(|a| a & 1 != 0) {
            return Err(5);
        }
        let a = match access {
            2 => Access::Write,
            3 => Access::ReadWrite,
            _ => Access::Read,
        };
        let lease = Arc::new(Lease {
            mapped: Default::default(),
            access,
            share,
            volume,
        });
        let h = if let Some(path) = host {
            if path.is_dir() {
                return Err(5);
            }
            let mut options = OpenOptions::new();
            options
                .read(access & 1 != 0 || access == 0)
                .write(access & 2 != 0);
            match disposition {
                1 => {
                    options.create_new(true);
                }
                2 => {
                    options.create(true).truncate(true);
                }
                4 => {
                    // Read-only OPEN_ALWAYS creates missing files separately.
                    // An existing file needs a plain read-only host open.
                    options.create(access & 2 != 0);
                }
                5 => {
                    options.truncate(true);
                }
                _ => {}
            }
            // An open is a reconciliation boundary, including host-side edits
            // between uses and truncation performed by the disposition below.
            state.volume_usage.clear();
            // Creating a read-only handle still creates the file, without granting guest write access.
            if access & 2 == 0
                && !existed
                && (disposition == 1 || disposition == 2 || disposition == 4)
            {
                let mut create = OpenOptions::new();
                create.write(true).create_new(true);
                create.open(&path).map_err(|e| io_error(&e))?;
                options.create(false).create_new(false).truncate(false);
            }
            if disposition == 2 && existed && access & 2 == 0 {
                return Err(5);
            }
            let file = options.open(&path).map_err(|e| io_error(&e))?;
            let handle = self.next_handle;
            self.next_handle = self.next_handle.checked_add(1).ok_or(8u32)?;
            self.handles.insert(
                handle,
                Arc::new(Mutex::new(OpenFile {
                    host_path: path,
                    access: a,
                    file,
                    stdio_reader: None,
                    text_mode: false,
                    lease: Some(lease.clone()),
                    append,
                    for_mapping: false,
                })),
            );
            handle
        } else {
            let ram = self.ram.as_ref().unwrap().clone();
            let rk = self.ram_key(path).ok_or(87u32)?;
            let store = ram.files.lock().unwrap();
            if store.dirs.contains_key(&rk) {
                return Err(5);
            }
            let parent = rk.rsplit_once('/').map(|p| p.0).unwrap_or("");
            if !parent.is_empty() && !store.dirs.contains_key(parent) {
                return Err(3);
            }
            drop(store);
            // open_ram already implements charging and transactional allocation.
            let h = self
                .open_ram(path, if !existed { Access::ReadWrite } else { a }, !existed)
                .ok_or(112u32)?;
            let open = self.ram_handles.get(&h).unwrap().clone();
            let mut f = open.lock().unwrap();
            f.access = a;
            f.lease = Some(lease.clone());
            f.append = append;
            if (disposition == 2 || disposition == 5) && !f.file.lock().unwrap().set_len(0) {
                drop(f);
                self.close(h);
                return Err(112);
            }
            h
        };
        if !existed {
            state
                .attributes
                .insert(key.clone(), (attributes & 0x27) | 0x20);
        }
        state
            .leases
            .entry(key)
            .or_default()
            .push(Arc::downgrade(&lease));
        if append {
            self.seek(h, 0, SeekKind::End);
        }
        Ok(OpenResult { handle: h, existed })
    }
    pub(super) fn lease(&self, h: u32) -> Option<Arc<Lease>> {
        if let Some(f) = self.handles.get(&h) {
            return f.lock().ok()?.lease.clone();
        }
        self.ram_handles.get(&h)?.lock().ok()?.lease.clone()
    }
    pub(super) fn growth_allowed(&self, h: u32, size: u64, old: u64, state: &mut Shared) -> bool {
        let Some(l) = self.lease(h) else {
            return true;
        };
        if l.access & 2 == 0 {
            return false;
        }
        if size > old && self.mapping_pinned(&l, state) {
            return false;
        }
        let Some((root, total)) = &l.volume else {
            return true;
        };
        size <= old
            || state
                .volume_used(root)
                .is_ok_and(|u| size - old <= total.saturating_sub(u))
    }
    pub(super) fn account_resize(&self, h: u32, old: u64, new: u64, state: &mut Shared) {
        if let Some(lease) = self.lease(h) {
            if let Some((root, _)) = &lease.volume {
                // Another alias may expose a nested/parent host volume. Its
                // cached total must be reconciled before its next quota check.
                state
                    .volume_usage
                    .retain(|cached_root, _| cached_root == root);
                if let Some(used) = state.volume_usage.get_mut(root) {
                    *used = used.saturating_sub(old).saturating_add(new);
                }
                return;
            }
        }
        // A writable non-quota mount can alias files below Flash Disk too.
        // RAM/device writes cannot change any host volume and need no rescan.
        if self.handles.contains_key(&h) {
            state.volume_usage.clear();
        }
    }
    pub fn write(&mut self, h: u32, data: &[u8]) -> Option<usize> {
        let shared = self.shared.clone();
        let mut state = shared.0.lock().unwrap();
        let old = self.size(h).unwrap_or(0);
        let pos = if let Some(f) = self.handles.get(&h) {
            let mut f = f.lock().ok()?;
            f.sync_stdio().ok()?;
            if f.append {
                old
            } else {
                f.file.stream_position().ok()?
            }
        } else {
            0
        };
        let end = pos.checked_add(data.len() as u64)?;
        if !self.growth_allowed(h, end, old, &mut state) {
            return None;
        }
        let result = self.write_raw(h, data);
        if let Some(n) = result {
            // Partial writes consume only bytes actually added. Overwrites do
            // not spend quota; seeking beyond EOF charges the intervening gap.
            if n != 0 {
                self.account_resize(h, old, old.max(pos + n as u64), &mut state);
            }
        } else {
            // A host I/O error may have changed the file: reconcile next time.
            state.volume_usage.clear();
        }
        result
    }

    pub fn set_end_of_file(&mut self, h: u32) -> bool {
        let shared = self.shared.clone();
        let mut state = shared.0.lock().unwrap();
        let old = self.size(h).unwrap_or(0);
        let size = if let Some(f) = self.handles.get(&h) {
            let Ok(mut f) = f.lock() else {
                return false;
            };
            if f.sync_stdio().is_err() {
                return false;
            }
            let Ok(p) = f.file.stream_position() else {
                return false;
            };
            p
        } else {
            0
        };
        if size != old
            && self
                .lease(h)
                .is_some_and(|l| self.mapping_pinned(&l, &state))
        {
            return false;
        }
        if !self.growth_allowed(h, size, old, &mut state) {
            return false;
        }
        if !self.set_end_of_file_raw(h) {
            state.volume_usage.clear();
            return false;
        }
        self.account_resize(h, old, size, &mut state);
        true
    }
    /// Return the guest store name and CE volume attributes for a directory.
    pub fn volume_info(&self, path: &str) -> Result<(String, u32), u32> {
        let normalised = self.normalise_guest_path(path);
        if normalised == "/" {
            return Ok(("Object Store".into(), 8));
        }
        if self.attributes(path)? & 0x10 == 0 {
            return Err(3);
        }
        let root = normalised
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or("");
        let volume = format!("/{root}/vol:");
        if let Some(mount) = self.volume_mount(&volume) {
            return Ok((root.to_string(), u32::from(mount.read_only)));
        }
        Ok(("Object Store".into(), 8))
    }

    pub fn disk_space(&self, path: &str) -> Result<(u64, u64), u32> {
        if self.is_ram_path(path) {
            if path != "\\" && path != "/" && self.list_dir(path).is_none() {
                return Err(3);
            }
            let ram = self.ram.as_ref().unwrap();
            let s = ram.snapshot();
            return Ok((
                s.store_pages as u64 * ram.page_size() as u64,
                s.store_free() as u64 * ram.page_size() as u64,
            ));
        }
        match self.attributes(path) {
            Ok(attributes) if attributes & 0x10 != 0 => {}
            // A missing final component is a path error for this directory query.
            Ok(_) | Err(2) => return Err(3),
            Err(error) => return Err(error),
        }
        // A directory can live only in the lower layer while its free
        // space belongs to the writable volume backing the same path.
        let (_, m) = match self.exact_path(path, true) {
            Err(5) => self.exact_path(path, false)?,
            result => result?,
        };
        let mut state = self.shared.0.lock().unwrap();
        state.volume_usage.clear();
        // Keep the writable quota cache per host directory. Card totals span layers.
        let occupied = if let Some(bytes) = card_usage(&self.mounts, m)? {
            bytes
        } else {
            let bytes = used(&m.host_dir)?;
            let root = m
                .host_dir
                .canonicalize()
                .unwrap_or_else(|_| m.host_dir.clone());
            state.volume_usage.insert(root, bytes);
            bytes
        };
        let total = if let Some((_, total)) = Self::quota(m) {
            total
        } else {
            occupied
                .max(64 * 1024 * 1024)
                .checked_next_power_of_two()
                .unwrap_or(u64::MAX)
        };
        Ok((total, total.saturating_sub(occupied)))
    }
    pub fn file_information(&self, path: &str) -> Result<FileInfo, u32> {
        self.file_information_with(path, &mut |mount, dir, name| {
            self.metadata_child(mount, dir, name)
        })
    }

    /// Resolve a directory's matching entries with a case lookup index scoped
    /// to this enumeration. Namespace validation and metadata stay live.
    pub fn find_directory_entries(
        &self,
        dir: &str,
        mut matches: impl FnMut(&str) -> bool,
    ) -> Result<VecDeque<FindEntry>, u32> {
        let entries = self.list_dir(dir).ok_or(3u32)?;
        let mut names = HashMap::<PathBuf, HostDirectoryNames>::new();
        let mut child = |_: &Mount, parent: &Path, name: &std::ffi::OsStr| {
            let index = names
                .entry(parent.to_path_buf())
                .or_insert_with(|| HostDirectoryNames::read(parent));
            parent.join(index.lookup(name))
        };
        let mut found = VecDeque::new();
        for (name, _, _) in entries.into_iter().filter(|(name, _, _)| matches(name)) {
            match self.file_information_with(&format!("{dir}\\{name}"), &mut child) {
                Ok(info) => found.push_back(FindEntry { name, info }),
                Err(2 | 3) => continue,
                Err(code) => return Err(code),
            }
        }
        Ok(found)
    }

    fn file_information_with(
        &self,
        path: &str,
        child: &mut impl FnMut(&Mount, &Path, &std::ffi::OsStr) -> PathBuf,
    ) -> Result<FileInfo, u32> {
        if self.is_ram_path(path) {
            return Ok(FileInfo {
                attributes: self.attributes(path)?,
                times: self
                    .ram
                    .as_ref()
                    .and_then(|ram| {
                        self.ram_key(path).and_then(|key| {
                            ram.files
                                .lock()
                                .ok()?
                                .files
                                .get(&key)?
                                .lock()
                                .ok()
                                .map(|f| [f.time; 3])
                        })
                    })
                    .ok_or(2u32)?,
                size: self.ram_file_size(path).unwrap_or(0),
            });
        }
        let (meta, key, read_only) = self.host_file_metadata(path, child)?;
        let shared = self.shared.0.lock().map_err(|_| 29u32)?;
        let attributes = self.host_attributes(path, &meta, &key, read_only, &shared);
        let times = shared.effective_times(&key, &meta);
        Ok(FileInfo {
            attributes,
            times,
            size: if meta.is_dir() { 0 } else { meta.len() },
        })
    }

    pub fn attributes(&self, path: &str) -> Result<u32, u32> {
        if self.is_ram_path(path) {
            let key = self.file_key(path, false)?;
            if self.ram_file_size(path).is_some() {
                return Ok(self
                    .shared
                    .0
                    .lock()
                    .unwrap()
                    .attributes
                    .get(&key)
                    .copied()
                    .unwrap_or(0x20));
            }
            return self.list_dir(path).is_some().then_some(0x10).ok_or(2);
        }
        let (meta, key, read_only) = self.host_file_metadata(path, &mut |mount, dir, name| {
            self.metadata_child(mount, dir, name)
        })?;
        let shared = self.shared.0.lock().map_err(|_| 29u32)?;
        Ok(self.host_attributes(path, &meta, &key, read_only, &shared))
    }

    fn host_file_metadata(
        &self,
        path: &str,
        child: &mut impl FnMut(&Mount, &Path, &std::ffi::OsStr) -> PathBuf,
    ) -> Result<(std::fs::Metadata, String, bool), u32> {
        let (exact, mount) = self.exact_path_with(path, false, child)?;
        let host = self
            .resolve_original_with(path, child)
            .map(|p| self.resolve_language(p))
            .unwrap_or(exact);
        let meta = host.metadata().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound && !host.parent().is_some_and(Path::is_dir)
            {
                3
            } else {
                io_error(&e)
            }
        })?;
        let key = host
            .canonicalize()
            .map_err(|e| io_error(&e))?
            .to_string_lossy()
            .to_ascii_lowercase();
        Ok((meta, key, mount.read_only))
    }

    fn host_attributes(
        &self,
        path: &str,
        meta: &std::fs::Metadata,
        key: &str,
        read_only: bool,
        shared: &Shared,
    ) -> u32 {
        let flags = shared
            .attributes
            .get(key)
            .copied()
            .unwrap_or(if meta.is_dir() { 0x10 } else { 0x80 });
        // Only the root of a removable card has the TEMPORARY attribute.
        let card_root = meta.is_dir()
            && self.mounts.iter().any(|mount| {
                mount.storage_card
                    && mount.prefix.trim_end_matches('/')
                        == self.normalise_guest_path(path).trim_end_matches('/')
            });
        flags
            | if card_root { 0x100 } else { 0 }
            | if read_only || meta.permissions().readonly() {
                1
            } else {
                0
            }
            | if meta.is_dir() { 0x10 } else { 0 }
    }
    pub fn set_attributes(&self, path: &str, flags: u32) -> Result<(), u32> {
        if flags & !(0x27 | 0x80) != 0 {
            return Err(87);
        }
        self.attributes(path)?;
        let key = self.file_key(path, true)?;
        self.shared.0.lock().unwrap().attributes.insert(
            key,
            if flags & 0x27 == 0 {
                0x80
            } else {
                flags & 0x27
            },
        );
        Ok(())
    }
    pub fn create_directory(&self, path: &str) -> Result<(), u32> {
        if self.attributes(path).is_ok() {
            return Err(183);
        }
        if self.is_ram_path(path) {
            return self.create_ram_dir(path).then_some(()).ok_or(112);
        }
        let (target, _) = self.exact_path(path, true)?;
        self.materialize_overlay_parent(&self.normalise_guest_path(path), &target)?;
        std::fs::create_dir(target).map_err(|e| io_error(&e))
    }
    pub fn create_dir(&self, path: &str) -> bool {
        self.create_directory(path).is_ok()
    }
    pub fn delete(&self, path: &str) -> Result<(), u32> {
        let attrs = self.attributes(path)?;
        if attrs & 0x10 != 0 {
            return Err(5);
        }
        let mut overlay = None;
        if !self.is_ram_path(path) {
            let normal = self.normalise_guest_path(path);
            let (upper, mount) = self.exact_path(path, true)?;
            let lower = self
                .mounts
                .iter()
                .filter(|layer| layer.read_only && layer.prefix == mount.prefix)
                .filter_map(|layer| self.host_path_for_mount(layer, &normal))
                .find(|file| file.is_file());
            if let Some(lower) = lower {
                // Real read-only attributes remain effective. The install
                // mount's read-only policy protects host data, not the guest name.
                let installed_read_only = lower
                    .metadata()
                    .map_err(|error| io_error(&error))?
                    .permissions()
                    .readonly();
                if attrs & 1 != 0 && (upper.exists() || installed_read_only) {
                    return Err(5);
                }
                overlay = Some((
                    upper.exists(),
                    Self::overlay_marker(mount, &normal).ok_or(5u32)?,
                    lower
                        .canonicalize()
                        .map_err(|error| io_error(&error))?
                        .to_string_lossy()
                        .to_ascii_lowercase(),
                ));
            }
        }
        if attrs & 1 != 0 && overlay.is_none() {
            return Err(5);
        }
        let key = match &overlay {
            Some((false, _, lower_key)) => lower_key.clone(),
            _ => self.file_key(path, true)?,
        };
        let shared = self.shared.clone();
        let mut s = shared.0.lock().unwrap();
        if s.attributes.get(&key).is_some_and(|value| value & 1 != 0)
            || self
                .file_key(path, true)
                .ok()
                .and_then(|key| s.attributes.get(&key))
                .is_some_and(|value| value & 1 != 0)
        {
            return Err(5);
        }
        if busy(&mut s, &key)
            || overlay
                .as_ref()
                .is_some_and(|(_, _, lower)| lower != &key && busy(&mut s, lower))
        {
            return Err(32);
        }
        s.volume_usage.clear();
        if let Some((has_upper, marker, _)) = overlay {
            let directory = marker.parent().ok_or(5u32)?;
            match std::fs::create_dir(directory) {
                Ok(()) => {}
                Err(error)
                    if error.kind() == std::io::ErrorKind::AlreadyExists
                        && directory.symlink_metadata().is_ok_and(|meta| meta.is_dir()) => {}
                Err(error) => return Err(io_error(&error)),
            }
            let created = if Self::overlay_marker_exists(&marker) {
                false
            } else {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&marker)
                    .map_err(|error| io_error(&error))?;
                true
            };
            if has_upper && !self.delete_file_raw(path) {
                if created {
                    let _ = std::fs::remove_file(marker);
                }
                return Err(5);
            }
        } else if !self.delete_file_raw(path) {
            return Err(5);
        }
        s.attributes.remove(&key);
        s.time_overrides.remove(&key);
        s.temporary_files
            .retain(|name| !name.eq_ignore_ascii_case(&self.full_guest_path(path)));
        Ok(())
    }
    pub fn delete_file(&self, path: &str) -> bool {
        self.delete(path).is_ok()
    }
    pub fn remove_directory(&self, path: &str) -> Result<(), u32> {
        if self.attributes(path)? & 0x10 == 0 {
            return Err(267);
        }
        if self.list_dir(path).is_some_and(|v| !v.is_empty()) {
            return Err(145);
        }
        if self.is_ram_path(path) {
            return self.remove_ram_dir(path).then_some(()).ok_or(5);
        }
        let (p, m) = self.exact_path(path, true)?;
        if p == m.host_dir {
            return Err(5);
        }
        std::fs::remove_dir(p).map_err(|e| io_error(&e))
    }
    pub fn rename(&self, from: &str, to: &str) -> Result<(), u32> {
        self.attributes(from)?;
        if self.attributes(to).is_ok() {
            return Err(183);
        }
        let source = self.file_key(from, true)?;
        let dest = self.file_key(to, true)?;
        let shared = self.shared.clone();
        let mut s = shared.0.lock().unwrap();
        if busy(&mut s, &source)
            || s.leases.iter().any(|(key, v)| {
                key.starts_with(&format!("{source}/")) && v.iter().any(|l| l.strong_count() != 0)
            })
        {
            return Err(32);
        }
        s.volume_usage.clear();
        if !self.move_file_raw(from, to) {
            return Err(5);
        }
        if let Some(time) = s.time_overrides.remove(&source) {
            s.time_overrides.insert(dest.clone(), time);
        }
        s.temporary_files
            .retain(|name| !name.eq_ignore_ascii_case(&self.full_guest_path(from)));
        if let Some(a) = s.attributes.remove(&source) {
            s.attributes.insert(dest, a);
        }
        Ok(())
    }
    pub fn move_file(&self, from: &str, to: &str) -> bool {
        self.rename(from, to).is_ok()
    }

    /// WinCE MoveFile also moves regular files between guest volumes.
    pub fn move_guest_file(&mut self, from: &str, to: &str) -> Result<(), u32> {
        let attributes = self.attributes(from)?;
        let source_in_ram = self.is_ram_path(from);
        let destination_in_ram = self.is_ram_path(to);
        let same_volume = match (source_in_ram, destination_in_ram) {
            (true, true) => true,
            (false, false) => {
                let (upper, source) = self.exact_path(from, true)?;
                let (_, destination) = self.exact_path(to, true)?;
                // An installed file has no host entry in the save layer yet.
                // Use the staged move below, then mask the original via delete.
                // A normal rename would look for a nonexistent writable source.
                let same = std::ptr::eq(source, destination);
                if same && attributes & 0x10 == 0 && !upper.exists() {
                    let normal = self.normalise_guest_path(from);
                    if self.matching_mounts(&normal).into_iter().any(|layer| {
                        layer.read_only
                            && layer.prefix == source.prefix
                            && self
                                .host_path_for_mount(layer, &normal)
                                .is_some_and(|path| path.is_file())
                    }) {
                        return self.copy_then_delete(from, to);
                    }
                }
                same
            }
            _ => false,
        };
        if same_volume {
            return self.rename(from, to);
        }
        if attributes & 0x10 != 0 {
            return Err(17);
        }
        if attributes & 1 != 0 {
            return Err(5);
        }
        self.copy_then_delete(from, to)
    }

    fn copy_then_delete(&mut self, from: &str, to: &str) -> Result<(), u32> {
        // An install mount contributes a synthetic READONLY bit. A moved
        // file must be writable in the save layer, including during rollback.
        // delete() still enforces real file permissions and guest attributes.
        // Cross-volume moves reject read-only files before reaching this point.
        self.copy_with_attributes(from, to, true, 0x26)
            .map_err(|error| if error == 80 { 183 } else { error })?;
        if let Err(error) = self.delete(from) {
            if let Err(cleanup) = self.delete(to) {
                log::error!("VFS could not roll back a staged move: {cleanup}");
            }
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn move_installed_database_preserves_image_and_hides_old_name_after_remount() {
        let installed = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        let db = installed.path().join("db");
        std::fs::create_dir(&db).unwrap();
        let bytes = b"installed database";
        std::fs::write(db.join("Original.prc"), bytes).unwrap();
        let mount = || {
            let mut vfs = Vfs::new();
            vfs.mount_read_only("/App/", installed.path());
            vfs.mount_save_dir("/App/", saved.path());
            vfs
        };
        let mut vfs = mount();
        let from = r"\App\db\Original.prc";
        let to = r"\App\db\New Name.prc";
        vfs.move_guest_file(from, to).unwrap();
        assert_eq!(vfs.attributes(from), Err(2));
        assert_eq!(vfs.attributes(to).unwrap() & 1, 0);
        let handle = vfs.open_file(to, 2, 0, 3, false, 0).unwrap().handle;
        assert!(vfs.close(handle));
        drop(vfs);
        let mut vfs = mount();
        assert_eq!(vfs.attributes(from), Err(2));
        assert_eq!(vfs.read_file_bytes(to, 4096).unwrap(), bytes);
        assert_eq!(std::fs::read(db.join("Original.prc")).unwrap(), bytes);
        assert!(!db.join("New Name.prc").exists());
    }

    #[test]
    fn move_installed_file_respects_collisions_and_open_handles() {
        let installed = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        std::fs::write(installed.path().join("source"), b"original").unwrap();
        std::fs::write(saved.path().join("existing"), b"keep").unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_read_only("/App/", installed.path());
        vfs.mount_save_dir("/App/", saved.path());
        let from = "/App/source";
        let to = "/App/target";
        assert_eq!(vfs.move_guest_file(from, "/App/Existing"), Err(183));
        assert_eq!(vfs.read_file_bytes("/App/existing", 4).unwrap(), b"keep");
        let handle = vfs.open_file(from, 1, 3, 3, false, 0).unwrap().handle;
        assert_eq!(vfs.move_guest_file(from, to), Err(32));
        vfs.close(handle);
        assert!(vfs.attributes(to).is_err());
        assert_eq!(vfs.read_file_bytes(from, 8).unwrap(), b"original");
    }

    #[test]
    fn failed_overlay_delete_leaves_no_copy_or_whiteout() {
        let installed = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        std::fs::write(installed.path().join("Source"), b"keep").unwrap();
        let mount = || {
            let mut vfs = Vfs::new();
            vfs.mount_read_only("/App/", installed.path());
            vfs.mount_save_dir("/App/", saved.path());
            vfs
        };
        let mut vfs = mount();
        vfs.set_attributes("/App/Source", 1).unwrap();
        assert_eq!(vfs.move_guest_file("/App/Source", "/App/Dest"), Err(5));
        assert!(vfs.open_handles().is_empty());
        assert_eq!(vfs.attributes("/App/Dest"), Err(2));
        drop(vfs);
        let mut vfs = mount();
        assert_eq!(vfs.read_file_bytes("/App/Source", 4).unwrap(), b"keep");
        assert_eq!(vfs.attributes("/App/Dest"), Err(2));
        vfs.move_guest_file("/App/Source", "/App/Dest").unwrap();
        vfs.delete("/App/Dest").unwrap();
        assert_eq!(vfs.attributes("/App/Source"), Err(2));
        assert_eq!(vfs.attributes("/App/Dest"), Err(2));
    }

    #[test]
    fn move_file_between_volumes_preserves_source_until_copy_succeeds() {
        use super::*;

        let temporary = tempfile::tempdir().unwrap();
        let flash = tempfile::tempdir().unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_save_dir("/Temp/", temporary.path());
        vfs.mount_save_dir("/Flash Disk/", flash.path());
        std::fs::write(temporary.path().join("source.tmp"), b"wallpaper").unwrap();
        std::fs::write(flash.path().join("existing.jpg"), b"keep me").unwrap();

        let source = r"\Temp\source.tmp";
        assert_eq!(
            vfs.move_guest_file(source, r"\Flash Disk\existing.jpg"),
            Err(183)
        );
        assert_eq!(
            std::fs::read(temporary.path().join("source.tmp")).unwrap(),
            b"wallpaper"
        );
        assert_eq!(
            std::fs::read(flash.path().join("existing.jpg")).unwrap(),
            b"keep me"
        );
        vfs.move_guest_file(source, r"\Flash Disk\wallpaper.jpg")
            .unwrap();
        assert!(!temporary.path().join("source.tmp").exists());
        assert_eq!(
            std::fs::read(flash.path().join("wallpaper.jpg")).unwrap(),
            b"wallpaper"
        );
    }

    #[test]
    fn directory_metadata_matches_individual_queries_across_mounts_and_renames() {
        let installed = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        let removable = tempfile::tempdir().unwrap();
        for (root, name, bytes) in [
            (installed.path(), "Hidden.txt", &b"hidden"[..]),
            (installed.path(), "Case.TXT", &b"base"[..]),
            (saved.path(), "case.txt", &b"override"[..]),
            (saved.path(), "Only.TXT", &b"save"[..]),
        ] {
            std::fs::write(root.join(name), bytes).unwrap();
        }
        let mut vfs = Vfs::new();
        vfs.mount_read_only_filesystem("/", installed.path());
        vfs.mount_save_dir("/", saved.path());
        vfs.mount_read_only_filesystem("/SD Card/", removable.path());
        vfs.delete("/hidden.txt").unwrap();
        vfs.set_attributes("/only.txt", 0x22).unwrap();

        let entries = vfs.find_directory_entries("/", |_| true).unwrap();
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["Case.TXT", "Only.TXT", "SD Card"]
        );
        for entry in &entries {
            assert_eq!(
                entry.info,
                vfs.file_information(&format!("/{}", entry.name)).unwrap()
            );
        }
        assert_eq!(entries[0].info.size, 8);
        assert_eq!(entries[1].info.attributes, 0x22);
        assert_ne!(entries[2].info.attributes & 0x100, 0);
        vfs.rename("/only.txt", "/next.txt").unwrap();
        let renamed = vfs
            .find_directory_entries("/", |name| name.starts_with("next"))
            .unwrap();
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].info, vfs.file_information("/next.txt").unwrap());
    }

    #[test]
    fn device_metadata_index_observes_directory_changes_and_overlays() {
        let installed = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        let system = installed.path().join("Windows");
        let override_dir = saved.path().join("Windows");
        std::fs::create_dir(&system).unwrap();
        std::fs::create_dir(&override_dir).unwrap();
        std::fs::write(system.join("Original.DLL"), b"original").unwrap();

        let mut vfs = Vfs::new();
        vfs.mount_read_only_filesystem("/", installed.path());
        vfs.mount_filesystem("/", saved.path());
        assert_eq!(
            vfs.file_information("/windows/original.dll").unwrap().size,
            8
        );
        assert!(vfs.metadata_names.borrow().entries.contains_key(&system));

        std::fs::rename(system.join("Original.DLL"), system.join("Renamed.DLL")).unwrap();
        assert_eq!(vfs.attributes("/Windows/Original.dll"), Err(2));
        assert_eq!(
            vfs.file_information("/WINDOWS/renamed.dll").unwrap().size,
            8
        );

        std::fs::write(override_dir.join("renamed.dll"), b"overlay").unwrap();
        assert_eq!(
            vfs.file_information("/windows/renamed.dll").unwrap().size,
            7
        );
        vfs.delete("/windows/renamed.dll").unwrap();
        assert_eq!(vfs.attributes("/windows/renamed.dll"), Err(2));
        assert!(system.join("Renamed.DLL").is_file());
    }

    #[test]
    fn save_overlay_can_delete_and_replace_an_installed_file() {
        let installed = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        std::fs::write(installed.path().join("Prefs.dat"), b"original").unwrap();
        std::fs::write(saved.path().join("new.tmp"), b"updated").unwrap();
        let open = || {
            let mut v = Vfs::new();
            v.mount_read_only("/App/", installed.path());
            v.mount_save_dir("/App/", saved.path());
            v
        };
        let v = open();
        v.delete("/App/prefs.dat").unwrap();
        assert_eq!(v.attributes("/App/PREFS.DAT"), Err(2));
        assert_eq!(
            v.list_dir("/App/").unwrap(),
            vec![("new.tmp".into(), 7, false)]
        );
        drop(v);
        let v = open();
        assert_eq!(v.attributes("/App/Prefs.dat"), Err(2));
        v.rename("/App/new.tmp", "/App/Prefs.dat").unwrap();
        assert_eq!(
            std::fs::read(v.resolve("/App/Prefs.dat").unwrap()).unwrap(),
            b"updated"
        );
        assert_eq!(
            std::fs::read(installed.path().join("Prefs.dat")).unwrap(),
            b"original"
        );
        v.delete("/App/Prefs.dat").unwrap();
        assert_eq!(open().attributes("/App/Prefs.dat"), Err(2));
    }

    #[test]
    fn metadata_queries_cover_overlay_directories_ram_and_exclusive_handles() {
        let installed = tempfile::tempdir().unwrap();
        let saved = tempfile::tempdir().unwrap();
        std::fs::write(installed.path().join("same.dat"), b"installed").unwrap();
        std::fs::write(saved.path().join("same.dat"), b"save").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("/App/", installed.path());
        v.mount_save_dir("/App/", saved.path());
        let exclusive = v
            .open_file("/App/same.dat", 3, 0, 3, false, 0)
            .unwrap()
            .handle;
        let info = v.file_information("/App/same.dat").unwrap();
        assert_eq!(info.size, 4);
        assert_eq!(info.attributes, v.attributes("/App/same.dat").unwrap());
        assert_ne!(info.times[2], 0);
        assert_eq!(v.file_information("/App/").unwrap().attributes & 0x10, 0x10);
        assert_eq!(v.file_information("/App/").unwrap().size, 0);
        v.close(exclusive);
        let ram = crate::memory_division::MemoryDivision::new(64 * 4096, 16).unwrap();
        v.attach_ram(Some(ram));
        let h = v.open("/ram.dat", Access::Write, true).unwrap();
        assert_eq!(v.write(h, b"ram"), Some(3));
        v.close(h);
        let info = v.file_information("/ram.dat").unwrap();
        assert_eq!(info.size, 3);
        assert!(info.times[0] > 0);
        assert_eq!(info.times, [info.times[0]; 3]);
        assert_eq!(v.file_information("/absent.dat").unwrap_err(), 2);
    }

    use super::*;
    #[test]
    fn new_files_keep_requested_case_and_old_overlays_recover_without_losing_bytes() {
        let lower = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        std::fs::write(lower.path().join("Vehicle.DAT"), b"original").unwrap();
        std::fs::write(saves.path().join("vehicle.dat"), b"registered").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Game\\", lower.path());
        v.mount_save_dir("\\Game\\", saves.path());
        assert_eq!(
            std::fs::read(saves.path().join("Vehicle.DAT")).unwrap(),
            b"registered"
        );
        assert_eq!(v.list_dir("\\GAME").unwrap()[0].0, "Vehicle.DAT");
        let h = v
            .open_file("\\GAME\\NewFile.DAT", 2, 3, 2, false, 0)
            .unwrap()
            .handle;
        v.close(h);
        assert!(saves.path().join("NewFile.DAT").exists());
        assert_eq!(
            std::fs::read(lower.path().join("Vehicle.DAT")).unwrap(),
            b"original"
        );
    }

    #[test]
    #[cfg(unix)]
    fn overlay_case_recovery_preserves_ambiguous_files_and_does_not_follow_links() {
        let lower = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        std::fs::write(lower.path().join("Vehicle.DAT"), b"asset").unwrap();
        std::fs::write(saves.path().join("vehicle.dat"), b"one").unwrap();
        std::fs::write(saves.path().join("VEHICLE.DAT"), b"two").unwrap();
        std::fs::write(external.path().join("vehicle.dat"), b"external").unwrap();
        std::os::unix::fs::symlink(external.path(), saves.path().join("link")).unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Game\\", lower.path());
        v.mount_save_dir("\\Game\\", saves.path());
        assert_eq!(
            std::fs::read(saves.path().join("vehicle.dat")).unwrap(),
            b"one"
        );
        assert_eq!(
            std::fs::read(saves.path().join("VEHICLE.DAT")).unwrap(),
            b"two"
        );
        assert!(external.path().join("vehicle.dat").exists());
        assert!(!external.path().join("Vehicle.DAT").exists());
    }

    #[test]
    fn writable_copy_preserves_installed_spelling_and_case_insensitive_lookup() {
        let lower = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        std::fs::create_dir(lower.path().join("Models")).unwrap();
        std::fs::write(lower.path().join("Models/Vehicle.DAT"), b"original").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Game\\", lower.path());
        v.mount_save_dir("\\Game\\", saves.path());
        let path = "\\game\\models\\vehicle.dat";
        let h = v.open_file(path, 3, 3, 3, false, 0).unwrap().handle;
        assert_eq!(v.write(h, b"modified"), Some(8));
        v.close(h);
        assert_eq!(
            std::fs::read(saves.path().join("Models/Vehicle.DAT")).unwrap(),
            b"modified"
        );
        let entries = v.list_dir("\\GAME\\MODELS").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "Vehicle.DAT");
        let h = v
            .open_file("\\Game\\Models\\VEHICLE.dat", 1, 3, 3, false, 0)
            .unwrap()
            .handle;
        let mut bytes = [0; 8];
        assert_eq!(v.read(h, &mut bytes), Some(8));
        assert_eq!(&bytes, b"modified");
        v.close(h);
        assert_eq!(
            std::fs::read(lower.path().join("Models/Vehicle.DAT")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn creates_files_in_existing_lower_layer_directories_without_inventing_guest_parents() {
        let lower = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(lower.path().join("resources/scenes")).unwrap();
        std::fs::write(lower.path().join("resources/scenes/original"), b"asset").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Game\\", lower.path());
        v.mount_save_dir("\\Game\\", saves.path());
        let path = "\\Game\\resources\\scenes\\preview.jpg";
        let h = v.open_file(path, 2, 3, 2, false, 0).unwrap().handle;
        assert_eq!(v.write(h, b"preview"), Some(7));
        v.close(h);
        assert_eq!(
            std::fs::read(saves.path().join("resources/scenes/preview.jpg")).unwrap(),
            b"preview"
        );
        assert!(!lower.path().join("resources/scenes/preview.jpg").exists());
        let h = v.open_file(path, 1, 3, 3, false, 0).unwrap().handle;
        let mut bytes = [0; 7];
        assert_eq!(v.read(h, &mut bytes), Some(7));
        assert_eq!(&bytes, b"preview");
        v.close(h);
        assert_eq!(
            v.open_file("\\Game\\missing\\preview.jpg", 2, 3, 2, false, 0),
            Err(3)
        );
        assert!(!saves.path().join("missing").exists());
    }

    #[test]
    fn creates_directory_beneath_a_read_only_overlay_parent() {
        let lower = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        std::fs::create_dir(lower.path().join("MyGames")).unwrap();
        std::fs::write(lower.path().join("Blocked"), b"file").unwrap();
        std::fs::create_dir(fallback.path().join("Blocked")).unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_read_only_filesystem(r"\Flash Disk\", lower.path());
        vfs.mount_read_only_filesystem(r"\Flash Disk\", fallback.path());
        vfs.mount_filesystem(r"\Flash Disk\", saves.path());

        assert_eq!(vfs.create_directory(r"\Flash Disk\Blocked\Child"), Err(3));
        assert!(!saves.path().join("Blocked").exists());
        assert_eq!(
            vfs.create_directory(r"\Flash Disk\MyGames\Missing\Profiles"),
            Err(3)
        );
        assert!(!saves.path().join("MyGames").exists());
        let directory = r"\Flash Disk\MyGames\Profiles";
        assert_eq!(vfs.create_directory(directory), Ok(()));
        assert_eq!(
            vfs.create_directory(r"\flash disk\MYGAMES\PROFILES"),
            Err(183)
        );
        assert!(!lower.path().join("MyGames/Profiles").exists());
        let handle = vfs
            .open_file(r"\Flash Disk\MYGAMES\PROFILES\data.sav", 2, 3, 1, false, 0)
            .unwrap()
            .handle;
        assert_eq!(vfs.write(handle, b"profile"), Some(7));
        vfs.close(handle);
        assert_eq!(
            std::fs::read(saves.path().join("MyGames/Profiles/data.sav")).unwrap(),
            b"profile"
        );
    }

    #[test]
    fn writable_overlay_preserves_existing_assets_for_open_always_and_overrides_reads() {
        let lower = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(lower.path().join("maps")).unwrap();
        std::fs::write(lower.path().join("maps/level.gz"), b"original").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Game\\", lower.path());
        v.mount_save_dir("\\Game\\", saves.path());
        let path = "\\Game\\maps\\level.gz";
        assert_eq!(v.open_file(path, 3, 3, 1, false, 0), Err(80));
        let open = v.open_file(path, 3, 3, 4, false, 0).unwrap();
        assert!(open.existed);
        let mut bytes = [0; 8];
        assert_eq!(v.read(open.handle, &mut bytes), Some(8));
        assert_eq!(&bytes, b"original");
        v.seek(open.handle, 0, SeekKind::Begin);
        assert_eq!(v.write(open.handle, b"modified"), Some(8));
        v.close(open.handle);
        let h = v.open_file(path, 1, 3, 3, false, 0).unwrap().handle;
        assert_eq!(v.read(h, &mut bytes), Some(8));
        assert_eq!(&bytes, b"modified");
        v.close(h);
        assert_eq!(
            std::fs::read(lower.path().join("maps/level.gz")).unwrap(),
            b"original"
        );
        assert_eq!(
            std::fs::read(saves.path().join("maps/level.gz")).unwrap(),
            b"modified"
        );
    }

    #[test]
    fn copying_an_installed_file_into_the_overlay_respects_existing_share_denials() {
        let lower = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        std::fs::write(lower.path().join("data"), b"asset").unwrap();
        let mut v = Vfs::new();
        v.mount_read_only("\\Game\\", lower.path());
        v.mount_save_dir("\\Game\\", saves.path());
        let h = v
            .open_file("\\Game\\data", 1, 0, 3, false, 0)
            .unwrap()
            .handle;
        assert_eq!(v.open_file("\\Game\\data", 3, 3, 4, false, 0), Err(32));
        assert!(!saves.path().join("data").exists());
        v.close(h);
        let open = v.open_file("\\Game\\data", 3, 3, 3, false, 0).unwrap();
        assert!(open.existed);
        v.close(open.handle);
    }

    fn mounted(dir: &Path) -> Vfs {
        let mut v = Vfs::new();
        v.mount_save_dir("\\Flash Disk\\", dir);
        v
    }
    #[test]
    fn copy_preserves_data_and_enforces_same_file_sharing_and_existing_destination() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("source"), vec![0x5a; 40000]).unwrap();
        let mut v = mounted(d.path());
        let from = "\\Flash Disk\\source";
        let to = "\\Flash Disk\\copy";
        v.copy_file(from, to, true).unwrap();
        assert_eq!(
            std::fs::read(d.path().join("copy")).unwrap(),
            vec![0x5a; 40000]
        );
        assert_eq!(v.copy_file(from, to, true), Err(80));
        assert_eq!(v.copy_file(from, from, false), Err(87));
        let h = v.open_file(to, 1, 1, 3, false, 0).unwrap().handle;
        assert_eq!(v.copy_file(from, to, false), Err(32));
        v.close(h);
        std::fs::write(d.path().join("source"), b"short").unwrap();
        v.copy_file(from, to, false).unwrap();
        assert_eq!(std::fs::read(d.path().join("copy")).unwrap(), b"short");
        assert!(v.open_handles().is_empty());
    }

    #[test]
    fn copy_between_ram_and_flash_and_quota_failure_preserves_old_destination() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        v.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
        v.create_directory("/copytest").unwrap();
        let h = v
            .open_file("/copytest/source", 3, 3, 1, false, 0)
            .unwrap()
            .handle;
        assert_eq!(v.write(h, b"ram data"), Some(8));
        v.close(h);
        v.copy_file("/copytest/source", "\\Flash Disk\\save", true)
            .unwrap();
        v.copy_file("\\Flash Disk\\save", "/copytest/back", true)
            .unwrap();
        let h = v
            .open_file("/copytest/back", 1, 3, 3, false, 0)
            .unwrap()
            .handle;
        let mut b = [0; 8];
        assert_eq!(v.read(h, &mut b), Some(8));
        assert_eq!(&b, b"ram data");
        v.close(h);
        let large = std::fs::File::create(d.path().join("large")).unwrap();
        large.set_len(32 * 1024 * 1024).unwrap();
        assert_eq!(
            v.copy_file("\\Flash Disk\\large", "\\Flash Disk\\save", false),
            Err(112)
        );
        assert_eq!(std::fs::read(d.path().join("save")).unwrap(), b"ram data");
        assert!(v.open_handles().is_empty());
    }

    #[test]
    fn diagnostic_seeded_file_operations_match_byte_model_on_flash_and_ram() {
        for ram in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut v = mounted(dir.path());
            let path = if ram {
                v = Vfs::new();
                v.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
                assert!(v.create_dir("/test"));
                "/test/model"
            } else {
                "\\Flash Disk\\model"
            };
            let h = v.open_file(path, 3, 3, 1, false, 0).unwrap().handle;
            let mut expected = Vec::<u8>::new();
            let mut position = 0usize;
            let mut seed = 0x9c0a1c11u32;
            for step in 0..1024 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                match (seed >> 24) % 4 {
                    0 => {
                        let target = ((seed >> 8) as usize) % 32769;
                        assert_eq!(
                            v.seek(h, target as i64, SeekKind::Begin),
                            Some(target as u64)
                        );
                        position = target;
                    }
                    1 => {
                        let len = [0, 1, 4095, 4096, 4097][(seed >> 16) as usize % 5];
                        let bytes: Vec<u8> =
                            (0..len).map(|i| (seed as usize + i * 13) as u8).collect();
                        assert_eq!(v.write(h, &bytes), Some(len), "step {step}");
                        if len != 0 {
                            expected.resize(expected.len().max(position + len), 0);
                            expected[position..position + len].copy_from_slice(&bytes);
                            position += len;
                        }
                    }
                    2 => {
                        let mut bytes = [0xcc; 4097];
                        let n = expected.len().saturating_sub(position).min(bytes.len());
                        assert_eq!(v.read(h, &mut bytes), Some(n), "step {step}");
                        if n != 0 {
                            assert_eq!(&bytes[..n], &expected[position..position + n]);
                        }
                        assert!(bytes[n..].iter().all(|b| *b == 0xcc));
                        position += n;
                    }
                    _ => {
                        assert!(v.set_end_of_file(h));
                        expected.resize(position, 0);
                    }
                }
                assert_eq!(v.size(h), Some(expected.len() as u64), "step {step}");
                assert_eq!(v.seek(h, 0, SeekKind::Current), Some(position as u64));
                if step % 31 == 0 {
                    v.flush(h).unwrap();
                }
            }
            assert!(v.close(h));
            let h = v.open_file(path, 1, 3, 3, false, 0).unwrap().handle;
            let mut actual = vec![0; expected.len() + 1];
            assert_eq!(v.read(h, &mut actual), Some(expected.len()));
            assert_eq!(&actual[..expected.len()], expected);
            assert!(v.close(h));
            assert!(v.delete_file(path));
        }
    }

    #[test]
    fn creation_dispositions_preserve_or_truncate_on_host_and_ram() {
        let d = tempfile::tempdir().unwrap();
        for ram in [false, true] {
            let mut v = mounted(d.path());
            if ram {
                v = Vfs::new();
                v.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
                v.create_dir("/test");
            }
            let path = if ram {
                "/test/save"
            } else {
                "\\Flash Disk\\save"
            };
            let h = v.open_file(path, 3, 3, 1, false, 0).unwrap();
            assert!(!h.existed);
            assert_eq!(v.write(h.handle, b"SAVE"), Some(4));
            v.close(h.handle);
            assert_eq!(v.open_file(path, 2, 3, 1, false, 0), Err(80));
            let h = v.open_file(path, 1, 3, 4, false, 0).unwrap();
            assert!(h.existed);
            let mut bytes = [0; 4];
            assert_eq!(v.read(h.handle, &mut bytes), Some(4));
            assert_eq!(&bytes, b"SAVE");
            assert!(v.write(h.handle, b"X").is_none());
            v.close(h.handle);
            let h = v.open_file(path, 2, 3, 4, false, 0).unwrap();
            assert!(h.existed);
            assert_eq!(v.size(h.handle), Some(4));
            v.close(h.handle);
            let h = v.open_file(path, 3, 3, 2, false, 0).unwrap();
            assert_eq!(v.size(h.handle), Some(0));
            assert_eq!(v.write(h.handle, b"NEW"), Some(3));
            v.close(h.handle);
            let h = v.open_file(path, 2, 3, 5, false, 0).unwrap();
            assert_eq!(v.size(h.handle), Some(0));
            v.close(h.handle);
            assert!(v.delete_file(path));
            assert_eq!(v.open_file(path, 3, 3, 5, false, 0), Err(2));
        }
    }
    #[test]
    fn share_restrictions_survive_duplicates_and_cross_process_close() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("save"), b"data").unwrap();
        let mut a = mounted(d.path());
        let mut b = mounted(d.path());
        b.attach_shared_context(a.shared_context());
        let h = a
            .open_file("\\Flash Disk\\save", 1, 0, 3, false, 0)
            .unwrap()
            .handle;
        assert_eq!(
            b.open_file("\\Flash Disk\\save", 1, 3, 3, false, 0),
            Err(32)
        );
        b.import_handle(99, a.export_handle(h).unwrap());
        a.close(h);
        assert_eq!(a.delete("\\Flash Disk\\save"), Err(32));
        b.close(99);
        let h = a
            .open_file("\\Flash Disk\\save", 1, 1, 3, false, 0)
            .unwrap()
            .handle;
        assert_eq!(
            b.open_file("\\Flash Disk\\save", 2, 3, 3, false, 0),
            Err(32)
        );
        assert_eq!(
            b.open_file("\\Flash Disk\\save", 1, 0, 3, false, 0),
            Err(32)
        );
        let h2 = b
            .open_file("\\Flash Disk\\save", 1, 1, 3, false, 0)
            .unwrap()
            .handle;
        a.close(h);
        b.close(h2);
        assert!(a.delete_file("\\Flash Disk\\save"));
    }
    #[test]
    fn append_mode_always_writes_at_end_after_seek() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        let h = v
            .open_file("\\Flash Disk\\save", 3, 3, 4, true, 0)
            .unwrap()
            .handle;
        assert_eq!(v.write(h, b"ONE"), Some(3));
        v.seek(h, 0, SeekKind::Begin);
        assert_eq!(v.write(h, b"TWO"), Some(3));
        v.seek(h, 0, SeekKind::Begin);
        let mut buf = [0; 6];
        assert_eq!(v.read(h, &mut buf), Some(6));
        assert_eq!(&buf, b"ONETWO");
    }
    #[test]
    fn flash_quota_small_writes_scan_once_and_charge_shared_writers() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        let a = v
            .open_file("\\Flash Disk\\a", 3, 3, 1, false, 0)
            .unwrap()
            .handle;
        let mut other = mounted(d.path());
        other.attach_shared_context(v.shared_context());
        let b = other
            .open_file("\\Flash Disk\\b", 3, 3, 1, false, 0)
            .unwrap()
            .handle;
        for _ in 0..2000 {
            assert_eq!(v.write(a, b"12345678"), Some(8));
        }
        assert_eq!(v.shared.0.lock().unwrap().volume_scans, 1);
        assert_eq!(
            v.disk_space("\\Flash Disk\\").unwrap().1,
            32 * 1024 * 1024 - 16000
        );
        // The second writer consumes the remaining space, including sparse gaps.
        other.seek(b, (32 * 1024 * 1024 - 16000) as i64, SeekKind::Begin);
        assert!(other.set_end_of_file(b));
        assert_eq!(v.write(a, b"X"), None);
        v.seek(a, 0, SeekKind::Begin);
        assert_eq!(v.write(a, b"overwrite"), Some(9));
        assert!(v.set_end_of_file(a)); // Truncation refunds space immediately.
        assert_eq!(other.write(b, b"refunded"), Some(8));
        v.close(a);
        v.delete("\\Flash Disk\\a").unwrap();
        assert_eq!(v.disk_space("\\Flash Disk\\").unwrap().1, 15992);
    }
    #[test]
    fn flash_quota_observes_writes_through_another_mount_alias() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        v.mount_save_dir("/alias/", d.path());
        let a = v
            .open_file("/flash disk/a", 3, 3, 1, false, 0)
            .unwrap()
            .handle;
        let b = v.open_file("/alias/b", 3, 3, 1, false, 0).unwrap().handle;
        assert_eq!(v.write(a, b"A"), Some(1));
        v.seek(b, 32 * 1024 * 1024 - 1, SeekKind::Begin);
        assert!(v.set_end_of_file(b));
        assert_eq!(v.write(a, b"B"), None);
        assert_eq!(v.size(a), Some(1));
    }
    #[test]
    fn card_space_counts_install_and_saves_once_across_aliases() {
        let base = tempfile::tempdir().unwrap();
        let saves = tempfile::tempdir().unwrap();
        let game = base.path().join("GZHD999989");
        let upper = saves.path().join("GZHD999989");
        std::fs::create_dir_all(game.join("vfs")).unwrap();
        std::fs::create_dir(&upper).unwrap();
        std::fs::write(game.join("asset.bin"), b"asset").unwrap();
        let mut vfs = Vfs::new();
        for alias in [r"\SD Card", r"\Storage Card"] {
            let nested = format!(r"{alias}\GZHD999989\");
            vfs.mount_read_only(&nested, game.clone());
            vfs.mount_save_dir(&nested, upper.clone());
            vfs.mount_read_only(alias, base.path());
            vfs.mount_save_dir(alias, saves.path());
        }
        let total = 64u64 * 1024 * 1024;
        let probe = r"\SD Card\GZHD999989\vfs\";
        assert_eq!(vfs.disk_space(probe), Ok((total, total - 5)));
        let save = upper.join("save.dat");
        std::fs::write(&save, b"abc").unwrap();
        for path in [probe, r"\Storage Card\", r"\Storage Card\GZHD999989\vfs\"] {
            assert_eq!(vfs.disk_space(path), Ok((total, total - 8)));
        }
        std::fs::remove_file(save).unwrap();
        assert_eq!(vfs.disk_space(probe), Ok((total, total - 5)));
        assert_eq!(vfs.disk_space(r"\SD Card\absent"), Err(3));
    }

    #[test]
    fn lower_directories_report_writable_space_and_accept_copies() {
        let base = tempfile::tempdir().unwrap();
        let overlay = tempfile::tempdir().unwrap();
        std::fs::create_dir(base.path().join("Archive")).unwrap();
        std::fs::write(base.path().join("source"), b"clip").unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_read_only_filesystem(r"\Flash Disk\", base.path());
        vfs.mount_filesystem(r"\Flash Disk\", overlay.path());
        let archive = r"\Flash Disk\Archive";
        assert_eq!(
            vfs.disk_space(archive),
            Ok((32 * 1024 * 1024, 32 * 1024 * 1024))
        );
        let absent = r"\Flash Disk\absent";
        assert_eq!(vfs.attributes(absent), Err(2));
        assert_eq!(vfs.disk_space(absent), Err(3));
        assert_eq!(vfs.disk_space(r"\Flash Disk\absent\child"), Err(3));
        assert_eq!(vfs.disk_space(r"\Flash Disk\source"), Err(3));
        vfs.copy_file(r"\Flash Disk\source", r"\Flash Disk\Archive\clip", true)
            .unwrap();
        assert!(!base.path().join("Archive/clip").exists());
        assert_eq!(
            vfs.read_file_bytes(r"\Flash Disk\Archive\clip", 4),
            Ok(b"clip".to_vec())
        );
        assert_eq!(vfs.disk_space(archive).unwrap().1, 32 * 1024 * 1024 - 4);
    }

    #[test]
    fn flash_quota_refunds_truncation_and_refuses_overflow_atomically() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        let before = v.disk_space("\\Flash Disk\\").unwrap();
        assert_eq!(before, (32 * 1024 * 1024, 32 * 1024 * 1024));
        let h = v
            .open_file("\\Flash Disk\\large", 3, 3, 1, false, 0)
            .unwrap()
            .handle;
        v.seek(h, before.1 as i64 + 1, SeekKind::Begin);
        assert!(!v.set_end_of_file(h));
        assert_eq!(v.size(h), Some(0));
        v.seek(h, before.1 as i64, SeekKind::Begin);
        assert!(v.set_end_of_file(h));
        assert_eq!(v.disk_space("\\Flash Disk\\").unwrap().1, 0);
        assert_eq!(v.write(h, b"X"), None);
        assert_eq!(v.size(h), Some(before.1));
        v.seek(h, 0, SeekKind::Begin);
        assert!(v.set_end_of_file(h));
        assert_eq!(v.disk_space("\\Flash Disk\\").unwrap(), before);
    }
    #[test]
    fn move_preserves_the_requested_spelling_without_overwriting_an_alias() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        std::fs::write(d.path().join("Source.txt"), b"data").unwrap();
        v.move_guest_file(r"\flash disk\SOURCE.txt", r"\Flash Disk\New Name.TXT")
            .unwrap();
        assert_eq!(
            std::fs::read(d.path().join("New Name.TXT")).unwrap(),
            b"data"
        );
        std::fs::write(d.path().join("other"), b"other").unwrap();
        assert_eq!(
            v.move_guest_file(r"\Flash Disk\other", r"\Flash Disk\new name.txt"),
            Err(183)
        );
        assert_eq!(std::fs::read(d.path().join("other")).unwrap(), b"other");
    }

    #[test]
    fn directory_removal_and_rename_do_not_succeed_fictitiously() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        assert_eq!(v.create_directory("\\Flash Disk\\missing\\child"), Err(3));
        v.create_directory("\\Flash Disk\\scratch").unwrap();
        assert_eq!(v.create_directory("\\Flash Disk\\scratch"), Err(183));
        let h = v
            .open_file("\\Flash Disk\\scratch\\a", 2, 3, 1, false, 0)
            .unwrap()
            .handle;
        assert_eq!(v.remove_directory("\\Flash Disk\\scratch"), Err(145));
        assert_eq!(
            v.rename("\\Flash Disk\\scratch\\a", "\\Flash Disk\\scratch\\b"),
            Err(32)
        );
        v.close(h);
        std::fs::write(d.path().join("scratch/b"), b"DEST").unwrap();
        assert_eq!(
            v.rename("\\Flash Disk\\scratch\\a", "\\Flash Disk\\scratch\\b"),
            Err(183)
        );
        assert_eq!(std::fs::read(d.path().join("scratch/b")).unwrap(), b"DEST");
        v.delete("\\Flash Disk\\scratch\\a").unwrap();
        v.delete("\\Flash Disk\\scratch\\b").unwrap();
        v.remove_directory("\\Flash Disk\\scratch").unwrap();
        assert!(!d.path().join("scratch").exists());
    }
    #[test]
    fn protected_mount_cannot_be_written_through_broader_root() {
        let broad = tempfile::tempdir().unwrap();
        let card = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount_save_dir("\\", broad.path());
        v.mount_read_only("\\SD Card\\", card.path());
        assert_eq!(v.open_file("\\SD Card\\new", 2, 3, 2, false, 0), Err(5));
        assert_eq!(v.create_directory("\\SD Card\\dir"), Err(5));
    }
    #[test]
    fn readonly_attributes_and_query_access_are_enforced() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        let path = "\\Flash Disk\\save";
        let h = v.open_file(path, 3, 3, 1, false, 0).unwrap().handle;
        v.close(h);
        v.set_attributes(path, 3).unwrap();
        assert_eq!(v.attributes(path).unwrap() & 3, 3);
        assert_eq!(v.open_file(path, 2, 3, 3, false, 0), Err(5));
        assert_eq!(v.delete(path), Err(5));
        let h = v.open_file(path, 0, 3, 3, false, 0).unwrap().handle;
        assert_eq!(v.read(h, &mut [0; 1]), None);
        assert_eq!(v.write(h, b"X"), None);
        v.close(h);
        v.set_attributes(path, 0x80).unwrap();
        v.delete(path).unwrap();
    }
    #[test]
    fn negative_seek_preserves_position_on_host() {
        let d = tempfile::tempdir().unwrap();
        let mut v = mounted(d.path());
        let h = v
            .open_file("\\Flash Disk\\save", 3, 3, 1, false, 0)
            .unwrap()
            .handle;
        v.seek(h, 10, SeekKind::Begin);
        assert_eq!(v.seek(h, -1, SeekKind::Begin), None);
        assert_eq!(v.seek(h, 0, SeekKind::Current), Some(10));
    }
}

impl Vfs {
    /// WinCE temporary-name contract over the mounted namespace. CREATE_NEW
    /// arbitrates collisions with sibling processes; no host path is exposed.
    pub fn temporary_file(
        &mut self,
        directory: &str,
        prefix: &str,
        unique: u32,
    ) -> Result<(String, u32), u32> {
        if self.attributes(directory)? & 0x10 == 0 {
            return Err(3);
        }
        let prefix_units: Vec<_> = prefix.encode_utf16().take(3).collect();
        let prefix = String::from_utf16_lossy(&prefix_units);
        if prefix
            .chars()
            .any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return Err(123);
        }
        let dir = self.full_guest_path(directory);
        let first = if unique == 0 {
            (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u32
                & 0xffff)
                .max(1)
        } else {
            unique & 0xffff
        };
        for offset in 0..if unique == 0 { 65535 } else { 1 } {
            let number = if unique == 0 {
                ((first - 1 + offset) % 65535) + 1
            } else {
                first
            };
            let path = format!(
                "{}\\{}{:04X}.TMP",
                dir.trim_end_matches('\\'),
                prefix,
                number
            );
            if path.encode_utf16().count() >= 260 {
                return Err(206);
            }
            if unique != 0 {
                return Ok((path, unique));
            }
            match self.open_file(&path, 3, 0, 1, false, 0x80) {
                Ok(file) => {
                    if !self.close(file.handle) {
                        let _ = self.delete(&path);
                        return Err(6);
                    }
                    self.shared
                        .0
                        .lock()
                        .unwrap()
                        .temporary_files
                        .insert(path.clone());
                    return Ok((path, number));
                }
                Err(80 | 183) => continue,
                Err(code) => return Err(code),
            }
        }
        Err(80)
    }
}
