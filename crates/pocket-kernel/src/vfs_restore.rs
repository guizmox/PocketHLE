//! Restore one process under the device gate. Pending handles share a single
//! namespace. RAM, Bluetooth and the domain cache are updated during staging,
//! so the pending tables do not constitute a rollback mechanism.
use super::*;

#[path = "vfs_restore_devices.rs"]
mod devices;

#[derive(Default)]
struct PendingHandles {
    ids: HashSet<u32>,
    identities: HashMap<u32, SnapshotObjectId>,
    reused: Vec<(u32, VfsObject)>,
    enrolled: BTreeMap<String, Vec<Arc<Lease>>>,
    volumes: HashMap<u32, OpenVolume>,
    opened: HashMap<u32, Arc<Mutex<OpenFile>>>,
    decoders: HashMap<u32, Arc<Mutex<Mp3DecoderState>>>,
    stream_keys: HashSet<u32>,
    drivers: HashMap<u32, Arc<BluetoothDriverOpen>>,
    bluetooth_handles: HashMap<u32, Arc<BluetoothOpen>>,
    vibration_handles: HashMap<u32, Arc<VibrationOpen>>,
    pal_handles: HashMap<u32, Arc<PalOpen>>,
    gps_handles: HashMap<u32, Arc<GpsOpen>>,
    camera_handles: HashMap<u32, Arc<CameraOpen>>,
    accelerometers: HashMap<u32, AccelerometerStream>,
}

// On rejection the entire pending set is discarded, including any prefix inserted here.
fn reserve_handles(ids: &mut HashSet<u32>, handles: &[u32]) -> bool {
    !handles.is_empty()
        && handles
            .iter()
            .all(|&id| id != 0 && id != INVALID_HANDLE_VALUE && ids.insert(id))
}

fn bind<T>(table: &mut HashMap<u32, Arc<T>>, handles: Vec<u32>, object: Arc<T>) {
    for id in handles {
        table.insert(id, Arc::clone(&object));
    }
}

fn conflicts(key: &str, a: &Lease, b: &Lease) -> bool {
    a.access & !b.share != 0
        || b.access & !a.share != 0
        || (key == GPS_DRIVER_LEASE && a.access & b.access & 2 != 0)
}

impl PendingHandles {
    fn check_leases(&self, shared: &mut Shared) -> Result<(), String> {
        for (key, leases) in &self.enrolled {
            busy(shared, key);
            for (index, lease) in leases.iter().enumerate() {
                if leases[..index]
                    .iter()
                    .any(|other| conflicts(key, lease, other))
                    || shared
                        .leases
                        .get(key)
                        .into_iter()
                        .flatten()
                        .filter_map(Weak::upgrade)
                        .any(|other| conflicts(key, lease, &other))
                {
                    return Err("saved file share contract conflicts with an open handle".into());
                }
            }
        }
        Ok(())
    }

    fn validate_description(&mut self, record: &FileDescription) -> Result<(), String> {
        if record.identity == 0
            || !reserve_handles(&mut self.ids, &record.handles)
            || record.access > 3
            || record.share & !3 != 0
            || record.relative.as_os_str().is_empty()
            || !record
                .relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err("invalid saved file description".into());
        }
        if record
            .handles
            .iter()
            .any(|id| self.identities.get(id) != Some(&SnapshotObjectId::Shared(record.identity)))
        {
            return Err("inconsistent saved file identity binding".into());
        }
        Ok(())
    }
}

type CameraKey = (usize, u32, u32);

fn camera_deadlines(
    records: Vec<(CameraKey, std::time::Duration)>,
) -> Result<HashMap<CameraKey, std::time::Instant>, String> {
    let mut waits = HashMap::new();
    for (key, delay) in records {
        if delay > std::time::Duration::from_millis(u32::MAX as u64) || key.1 == 0 || key.2 == 0 {
            return Err("invalid saved camera wait".into());
        }
        let deadline = std::time::Instant::now()
            .checked_add(delay)
            .ok_or("invalid saved camera deadline")?;
        if waits.insert(key, deadline).is_some() {
            return Err("duplicate saved camera wait".into());
        }
    }
    Ok(waits)
}

impl Vfs {
    pub(crate) fn restore_file_snapshot_with_mappings(
        &mut self,
        snapshot: VfsFileSnapshot,
        mapping_files: &HashSet<u32>,
    ) -> Result<(), String> {
        let serial = self
            .snapshot_restore_domain
            .as_ref()
            .map(|registry| {
                registry
                    .lock()
                    .map_err(|_| "VFS restore domain poisoned")
                    .map(|registry| registry.restore_gate.clone())
            })
            .transpose()?;
        let _serial = serial
            .as_ref()
            .map(|gate| gate.lock().map_err(|_| "VFS reconstruction gate poisoned"))
            .transpose()?;
        if !self.open_handles().is_empty()
            || snapshot.next_handle < HANDLE_BASE
            || snapshot.next_handle == INVALID_HANDLE_VALUE
        {
            return Err("VFS restore requires an empty handle namespace".into());
        }
        let mut pending = PendingHandles::default();
        for (handle, identity) in snapshot.identities {
            if pending.identities.insert(handle, identity).is_some() {
                return Err("duplicate saved VFS identity binding".into());
            }
        }
        self.restore_ram_snapshot(snapshot.ram)?;
        pending.ids = snapshot.registration.clone();
        self.stage_volumes(&mut pending, snapshot.volumes)?;
        self.stage_files(&mut pending, snapshot.descriptions, mapping_files)?;
        self.stage_decoders(&mut pending, snapshot.mas_decoders)?;
        self.bluetooth.restore_snapshot(snapshot.bluetooth)?;
        self.stage_devices(&mut pending, snapshot.devices)?;

        let mut shared = self
            .shared
            .0
            .lock()
            .map_err(|_| "VFS device lock poisoned")?;
        pending.check_leases(&mut shared)?;
        self.volumes = pending.volumes;
        shared
            .vibration
            .restore_settings(snapshot.vibration)
            .map_err(|error| format!("cannot restore vibration settings: WinCE error {error}"))?;
        for (key, leases) in pending.enrolled {
            shared
                .leases
                .entry(key)
                .or_default()
                .extend(leases.iter().map(Arc::downgrade));
        }
        if let Some(max_key) = pending.stream_keys.into_iter().max() {
            NEXT_MAS_STREAM.fetch_max(max_key + 1, std::sync::atomic::Ordering::Relaxed);
        }
        self.decoders = pending.decoders;
        self.handles = pending.opened;
        self.bluetooth_driver_handles = pending.drivers;
        self.bluetooth_handles = pending.bluetooth_handles;
        self.vibration_handles = pending.vibration_handles;
        self.pal_handles = pending.pal_handles;
        self.gps_handles = pending.gps_handles;
        self.camera_handles = pending.camera_handles;
        self.htc_sensor_handles = pending.accelerometers;
        self.registration = snapshot.registration;
        self.default_dir = snapshot.default_dir;
        self.stdio_text_modes = snapshot.stdio_modes;
        self.next_handle = snapshot.next_handle;
        self.snapshot_hidden_handles = snapshot.hidden_handles;
        self.camera_deadlines = camera_deadlines(snapshot.camera_waits)?;
        // Import can take the shared lock again. Keep the outer gate until all
        // identities have been reconciled with the device registry.
        drop(shared);
        self.attach_restored(pending.reused, pending.identities)
    }

    fn attach_restored(
        &mut self,
        reused: Vec<(u32, VfsObject)>,
        identities: HashMap<u32, SnapshotObjectId>,
    ) -> Result<(), String> {
        for (handle, object) in reused {
            if !self.import_handle(handle, object) {
                return Err("could not attach shared VFS object".into());
            }
        }
        self.restore_console_checkpoint(&identities)?;
        if let Some(registry) = &self.snapshot_restore_domain {
            let mut registry = registry.lock().map_err(|_| "VFS restore domain poisoned")?;
            for (handle, identity) in identities {
                let object = self
                    .export_handle(handle)
                    .ok_or("saved VFS identity has no handle")?;
                if let Some(existing) = registry.objects.get(&identity) {
                    if existing.snapshot_identity() != object.snapshot_identity() {
                        return Err("VFS identity was reconstructed twice".into());
                    }
                } else {
                    registry.objects.insert(identity, object);
                }
            }
        }
        Ok(())
    }

    fn restored_object(&self, identity: &SnapshotObjectId) -> Result<Option<VfsObject>, String> {
        Ok(self
            .snapshot_restore_domain
            .as_ref()
            .map(|registry| {
                registry
                    .lock()
                    .map_err(|_| "VFS restore domain poisoned")
                    .map(|registry| registry.object(identity))
            })
            .transpose()?
            .flatten())
    }

    fn stage_volumes(
        &self,
        pending: &mut PendingHandles,
        records: Vec<VolumeDescription>,
    ) -> Result<(), String> {
        for &id in self.ram_handles.keys() {
            if !pending.ids.insert(id) {
                return Err("duplicate saved RAM handle".into());
            }
        }
        for record in records {
            let mount = self
                .mounts
                .get(record.mount_index)
                .filter(|mount| {
                    mount.prefix == record.prefix && mount.read_only == record.read_only
                })
                .ok_or("saved volume mount is missing")?;
            if record.handle < HANDLE_BASE
                || record.handle == INVALID_HANDLE_VALUE
                || !pending.ids.insert(record.handle)
                || !mount.host_dir.is_dir()
            {
                return Err("invalid saved volume handle".into());
            }
            pending.volumes.insert(
                record.handle,
                OpenVolume {
                    prefix: mount.prefix.clone(),
                    host_dir: mount.host_dir.clone(),
                    read_only: mount.read_only,
                },
            );
        }
        Ok(())
    }

    fn stage_files(
        &mut self,
        pending: &mut PendingHandles,
        records: Vec<FileDescription>,
        mapping_files: &HashSet<u32>,
    ) -> Result<(), String> {
        // Independent descriptions may read a file which another description
        // has open for writing. Validate them against the captured backing,
        // rather than against its post-checkpoint host contents.
        let rewound: HashSet<_> = records
            .iter()
            .filter(|record| record.contents.is_some())
            .map(|record| (record.mount_index, record.relative.clone(), record.length))
            .collect();
        for record in records {
            pending.validate_description(&record)?;
            let mount = self
                .mounts
                .get(record.mount_index)
                .filter(|mount| mount.prefix == record.mount_prefix)
                .ok_or("saved VFS mount is missing")?;
            if mount.read_only && record.access & 2 != 0 {
                return Err("saved file is now on a read-only mount".into());
            }
            let root = mount.host_dir.canonicalize().map_err(io_message)?;
            let mut rewinds_backing =
                rewound.contains(&(record.mount_index, record.relative.clone(), record.length));
            let path = root
                .join(&record.relative)
                .canonicalize()
                .map_err(io_message)?;
            if !path.starts_with(&root) || !path.is_file() {
                return Err("saved file is not contained by its mount".into());
            }

            if let Some(domain) = &self.snapshot_restore_domain {
                rewinds_backing |= domain
                    .lock()
                    .map_err(|_| "VFS restore domain poisoned")?
                    .rewound_paths
                    .contains(&path);
            }
            if let Some(object) =
                self.restored_object(&SnapshotObjectId::Shared(record.identity))?
            {
                let VfsObjectInner::File(description) = object.0 else {
                    return Err("saved VFS object identity changed type".into());
                };
                let mut open = description.lock().map_err(|_| "VFS file lock poisoned")?;
                let lease = open.lease.as_ref().ok_or("restored file has no lease")?;
                if open.host_path != path
                    || lease.access != record.access
                    || lease.share != record.share
                    || open.append != record.append
                    || open.text_mode != record.text_mode
                    || open.file.stream_position().map_err(io_message)? != record.cursor
                {
                    return Err("inconsistent shared file description".into());
                }
                drop(open);
                bind(&mut pending.opened, record.handles, description);
                continue;
            }
            let volume = Self::quota(mount);
            self.reopen_file(
                pending,
                record,
                path,
                volume,
                rewinds_backing,
                mapping_files,
            )?;
        }
        Ok(())
    }

    fn reopen_file(
        &mut self,
        pending: &mut PendingHandles,
        record: FileDescription,
        path: PathBuf,
        volume: Option<(PathBuf, u64)>,
        rewinds_backing: bool,
        mapping_files: &HashSet<u32>,
    ) -> Result<(), String> {
        let key = path.to_string_lossy().to_ascii_lowercase();
        let lease = Arc::new(Lease {
            access: record.access,
            share: record.share,
            mapped: Default::default(),
            volume,
        });
        let mut file = OpenOptions::new()
            .read(record.access & 1 != 0 || record.access == 0)
            .write(record.access & 2 != 0)
            .open(&path)
            .map_err(io_message)?;
        let meta = file.metadata().map_err(io_message)?;
        let mapped = record.handles.iter().any(|id| mapping_files.contains(id));
        if record
            .contents
            .as_ref()
            .is_some_and(|bytes| record.access & 2 == 0 || bytes.len() as u64 != record.length)
        {
            return Err("invalid writable snapshot file".into());
        }
        // Owned temporary names were transactionally recreated before
        // opening descriptions. Their contents are the captured version,
        // even for a read-only alias whose old host timestamp has vanished.
        let temporary = self.is_temporary_path(&path)?;
        if record.contents.is_none()
            && !temporary
            && !rewinds_backing
            && (meta.len() != record.length || (!mapped && meta.modified().ok() != record.modified))
        {
            return Err(format!(
                "saved file changed since checkpoint: {}",
                path.display()
            ));
        }
        if let Some(bytes) = record.contents {
            self.snapshot_files.0.push((path.clone(), bytes, false));
        }
        file.seek(SeekFrom::Start(record.cursor))
            .map_err(io_message)?;
        let description = Arc::new(Mutex::new(OpenFile {
            host_path: path,
            access: match record.access {
                2 => Access::Write,
                3 => Access::ReadWrite,
                _ => Access::Read,
            },
            file,
            lease: Some(lease.clone()),
            append: record.append,
            text_mode: record.text_mode,
            stdio_reader: None,
            for_mapping: record.for_mapping,
        }));
        if let Some(registry) = &self.snapshot_restore_domain {
            registry
                .lock()
                .map_err(|_| "VFS restore domain poisoned")?
                .objects
                .insert(
                    SnapshotObjectId::Shared(record.identity),
                    VfsObject(VfsObjectInner::File(description.clone()), None),
                );
        }
        bind(&mut pending.opened, record.handles, description);
        pending.enrolled.entry(key).or_default().push(lease);
        Ok(())
    }

    fn stage_decoders(
        &self,
        pending: &mut PendingHandles,
        records: Vec<MasDecoderSnapshot>,
    ) -> Result<(), String> {
        for mut record in records {
            if !reserve_handles(&mut pending.ids, &record.handles)
                || !pending.stream_keys.insert(record.stream_key)
            {
                return Err("invalid saved MAS handle".into());
            }
            let identity = pending
                .identities
                .get(&record.handles[0])
                .ok_or("missing MAS identity binding")?;
            if let Some(object) = self.restored_object(identity)? {
                let VfsObjectInner::Decoder(decoder) = &object.0 else {
                    return Err("MAS object changed type".into());
                };
                if decoder
                    .lock()
                    .map_err(|_| "MAS decoder lock poisoned")?
                    .stream_key
                    != record.stream_key
                {
                    return Err("shared MAS stream changed identity".into());
                }
                pending
                    .reused
                    .extend(record.handles.into_iter().map(|id| (id, object.clone())));
                continue;
            }
            let handles = std::mem::take(&mut record.handles);
            let decoder = Arc::new(Mutex::new(record.restore()?));
            bind(&mut pending.decoders, handles, decoder);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn handles_share_one_namespace_and_reject_sentinels() {
        for group in [
            vec![],
            vec![0],
            vec![INVALID_HANDLE_VALUE],
            vec![5, 5],
            vec![6, 7],
        ] {
            let mut ids = HashSet::from([7]);
            assert!(!reserve_handles(&mut ids, &group));
        }
        let mut ids = HashSet::new();
        assert!(reserve_handles(&mut ids, &[1, 2]));
        assert!(!reserve_handles(&mut ids, &[2]));
    }

    #[test]
    fn aliases_share_the_same_open_object() {
        let mut table = HashMap::new();
        bind(&mut table, vec![1, 2], Arc::new(Mutex::new(0)));
        *table[&1].lock().unwrap() = 42;
        assert_eq!(*table[&2].lock().unwrap(), 42);
    }

    fn lease(access: u32, share: u32) -> Arc<Lease> {
        Arc::new(Lease {
            access,
            share,
            mapped: Default::default(),
            volume: None,
        })
    }

    #[test]
    fn sharing_is_bidirectional_and_gps_allows_only_one_writer() {
        for access in 0..=3 {
            for share in 0..=3 {
                for other_access in 0..=3 {
                    for other_share in 0..=3 {
                        let a = lease(access, share);
                        let b = lease(other_access, other_share);
                        let permitted =
                            access & other_share == access && other_access & share == other_access;
                        assert_eq!(conflicts("file", &a, &b), !permitted);
                        let writers = access >= 2 && other_access >= 2;
                        assert_eq!(conflicts(GPS_DRIVER_LEASE, &a, &b), !permitted || writers);
                    }
                }
            }
        }
    }

    #[test]
    fn leases_check_both_pending_and_live_handles_but_ignore_closed_ones() {
        let mut pending = PendingHandles::default();
        let mut shared = Shared::default();
        pending
            .enrolled
            .insert("x".into(), vec![lease(1, 1), lease(2, 3)]);
        assert!(pending.check_leases(&mut shared).is_err());
        let writer = pending.enrolled.get_mut("x").unwrap().pop().unwrap();
        shared
            .leases
            .insert("x".into(), vec![Arc::downgrade(&writer)]);
        assert!(pending.check_leases(&mut shared).is_err());
        drop(writer);
        pending.check_leases(&mut shared).unwrap();
    }

    #[test]
    fn waits_reject_duplicates_missing_owners_and_excess_delay() {
        let max = Duration::from_millis(u32::MAX.into());
        let key = (0, 1, 2);
        assert!(camera_deadlines(vec![(key, max)])
            .unwrap()
            .contains_key(&key));
        for bad in [
            vec![(key, max), (key, Duration::ZERO)],
            vec![((0, 0, 1), max)],
            vec![((0, 1, 0), max)],
            vec![(key, max + Duration::from_nanos(1))],
        ] {
            assert!(camera_deadlines(bad).is_err());
        }
    }

    fn disk_record(vfs: &Vfs) -> FileDescription {
        FileDescription {
            identity: 42,
            handles: vec![HANDLE_BASE],
            mount_index: 0,
            mount_prefix: vfs.mounts[0].prefix.clone(),
            relative: "data".into(),
            length: 4,
            modified: None,
            cursor: 1,
            access: 1,
            share: 3,
            append: false,
            text_mode: false,
            for_mapping: true,
            contents: None,
        }
    }

    fn disk_handles() -> PendingHandles {
        let mut pending = PendingHandles::default();
        pending
            .identities
            .insert(HANDLE_BASE, SnapshotObjectId::Shared(42));
        pending
    }

    #[test]
    fn mapped_alias_skips_timestamp_but_still_checks_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data");
        std::fs::write(&path, b"data").unwrap();
        let mut vfs = Vfs::new();
        vfs.mount_save_dir("/disk/", dir.path());
        let mapped = HashSet::from([HANDLE_BASE]);
        let mut pending = disk_handles();
        vfs.stage_files(&mut pending, vec![disk_record(&vfs)], &mapped)
            .unwrap();
        assert_eq!(
            pending.opened[&HANDLE_BASE]
                .lock()
                .unwrap()
                .file
                .stream_position()
                .unwrap(),
            1
        );
        drop(pending);
        std::fs::write(path, b"larger").unwrap();
        let err = vfs
            .stage_files(&mut disk_handles(), vec![disk_record(&vfs)], &mapped)
            .unwrap_err();
        assert!(err.starts_with("saved file changed since checkpoint"));
    }

    #[test]
    fn device_domain_reuses_matching_cursor_and_rejects_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("data"), b"data").unwrap();
        let domain = Arc::new(Mutex::new(SnapshotRestoreDomain::default()));
        let restore = |cursor| {
            let mut vfs = Vfs::new();
            vfs.mount_save_dir("/disk/", dir.path());
            vfs.attach_snapshot_restore_domain(Some(domain.clone()));
            let mut pending = disk_handles();
            let mut record = disk_record(&vfs);
            record.cursor = cursor;
            vfs.stage_files(&mut pending, vec![record], &HashSet::from([HANDLE_BASE]))?;
            Ok::<_, String>(pending)
        };
        let parent = restore(1).unwrap();
        let child = restore(1).unwrap();
        assert!(Arc::ptr_eq(
            &parent.opened[&HANDLE_BASE],
            &child.opened[&HANDLE_BASE]
        ));
        assert!(child.enrolled.is_empty());
        assert_eq!(
            restore(2).err().as_deref(),
            Some("inconsistent shared file description")
        );
    }

    #[test]
    fn reject_invalid_paths_and_unbound_aliases_before_open() {
        let mut vfs = Vfs::new();
        let dir = tempfile::tempdir().unwrap();
        vfs.mount_save_dir("/disk/", dir.path());
        let mut record = disk_record(&vfs);
        record.relative = "../data".into();
        assert_eq!(
            disk_handles().validate_description(&record).unwrap_err(),
            "invalid saved file description"
        );
        record.relative = "data".into();
        record.handles.push(HANDLE_BASE + 1);
        assert_eq!(
            disk_handles().validate_description(&record).unwrap_err(),
            "inconsistent saved file identity binding"
        );
    }
}
