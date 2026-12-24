//! CreateFile dispatch and open contracts for devices, overlays and RAM.
use super::*;

struct FileTarget {
    key: String,
    host: Option<PathBuf>,
    volume: Option<(PathBuf, u64)>,
    read_only: bool,
}

fn access_mode(access: u32) -> Access {
    match access {
        2 => Access::Write,
        3 => Access::ReadWrite,
        _ => Access::Read,
    }
}

fn check_share(
    state: &mut Shared,
    key: &str,
    access: u32,
    share: u32,
    exclusive_writer: bool,
) -> Result<(), u32> {
    busy(state, key);
    if state.leases.get(key).is_some_and(|leases| {
        leases
            .iter()
            .filter_map(Weak::upgrade)
            .any(|l| share_conflict(access, share, &l, exclusive_writer))
    }) {
        return Err(32);
    }
    Ok(())
}

fn check_truncation(state: &Shared, key: &str, disposition: u32) -> Result<(), u32> {
    if (disposition == 2 || disposition == 5)
        && state.leases.get(key).is_some_and(|leases| {
            leases
                .iter()
                .filter_map(Weak::upgrade)
                .any(|l| l.mapped.load(std::sync::atomic::Ordering::Relaxed) != 0)
        })
    {
        return Err(1224); // ERROR_USER_MAPPED_FILE
    }
    Ok(())
}

// Keep the shared lock from conflict detection through publication. A failing
// device open must leave both the handle counter and the lease table untouched.
fn open_driver<T>(
    shared: &VfsShared,
    next: &mut u32,
    table: &mut HashMap<u32, Arc<T>>,
    key: &str,
    access: u32,
    share: u32,
    create: impl FnOnce(&Shared, Arc<Lease>) -> Result<T, u32>,
) -> Result<u32, u32> {
    let mut state = shared.0.lock().unwrap();
    check_share(&mut state, key, access, share, key == GPS_DRIVER_LEASE)?;
    let lease = Arc::new(Lease {
        access,
        share,
        mapped: Default::default(),
        volume: None,
    });
    let driver = create(&state, lease.clone())?;
    let handle = *next;
    *next = handle.checked_add(1).ok_or(8u32)?;
    table.insert(handle, Arc::new(driver));
    state
        .leases
        .entry(key.into())
        .or_default()
        .push(Arc::downgrade(&lease));
    Ok(handle)
}

impl Vfs {
    pub fn open_pal(&mut self, access: u32, share: u32, disposition: u32) -> Result<u32, u32> {
        if access > 3 || share & !3 != 0 || disposition != 3 {
            return Err(87);
        }
        open_driver(
            &self.shared,
            &mut self.next_handle,
            &mut self.pal_handles,
            PAL_DRIVER_LEASE,
            access,
            share,
            |_, lease| Ok(PalOpen::new(lease, PalState::default())),
        )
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
        let name = normal.rsplit('/').next().unwrap_or_default();
        let port = name
            .strip_prefix("com")
            .and_then(|s| s.strip_suffix(':'))
            .and_then(|s| s.parse::<u32>().ok());
        let handle = match name {
            "con:" | "con0:" | "con1:" => self.open_console_device(access)?,
            "nul:" | "nul" => self.open_null_device(access)?,
            "mas1:" | "reg1:" | "vol:" | "bth1:" | "vib1:" | "gps1:" | "cam1:" => {
                if disposition != 3 {
                    return Err(87);
                }
                self.open_named_device(name, path, access, share)?
            }
            _ => {
                if let Some(index) = port {
                    if disposition != 3 {
                        return Err(87);
                    }
                    self.open_registered_port(index, access, share)?
                } else {
                    return self.open_storage(path, access, share, disposition, append, attributes);
                }
            }
        };
        Ok(OpenResult {
            handle,
            existed: true,
        })
    }

    fn open_named_device(
        &mut self,
        name: &str,
        path: &str,
        access: u32,
        share: u32,
    ) -> Result<u32, u32> {
        match name {
            "bth1:" => open_driver(
                &self.shared,
                &mut self.next_handle,
                &mut self.bluetooth_driver_handles,
                BLUETOOTH_DRIVER_LEASE,
                access,
                share,
                |state, lease| {
                    Ok(BluetoothDriverOpen {
                        service: state.bluetooth.clone(),
                        access,
                        _lease: lease,
                    })
                },
            ),
            "vib1:" => open_driver(
                &self.shared,
                &mut self.next_handle,
                &mut self.vibration_handles,
                VIBRATION_DRIVER_LEASE,
                access,
                share,
                |state, lease| {
                    Ok(VibrationOpen {
                        service: state.vibration.clone(),
                        access,
                        _lease: lease,
                    })
                },
            ),
            "gps1:" => open_driver(
                &self.shared,
                &mut self.next_handle,
                &mut self.gps_handles,
                GPS_DRIVER_LEASE,
                access,
                share,
                |state, lease| {
                    Ok(GpsOpen {
                        device: state.gps.open()?,
                        access,
                        _lease: lease,
                    })
                },
            ),
            "cam1:" => open_driver(
                &self.shared,
                &mut self.next_handle,
                &mut self.camera_handles,
                CAMERA_DRIVER_LEASE,
                access,
                share,
                |state, lease| {
                    Ok(CameraOpen {
                        device: state.camera.open()?,
                        access,
                        _lease: lease,
                    })
                },
            ),
            _ => self.open_legacy(path, access_mode(access), false).ok_or(2),
        }
    }

    fn open_registered_port(&mut self, index: u32, access: u32, share: u32) -> Result<u32, u32> {
        let (registration, port) = self.bluetooth.service.registered_port(index).ok_or(2u32)?;
        let key = format!("bluetooth:COM{index}:{registration}");
        open_driver(
            &self.shared,
            &mut self.next_handle,
            &mut self.bluetooth_handles,
            &key,
            access,
            share,
            |_, lease| {
                Ok(BluetoothOpen {
                    index,
                    registration,
                    port,
                    access,
                    _lease: lease,
                })
            },
        )
    }

    fn storage_target(
        &self,
        path: &str,
        access: u32,
        share: u32,
        disposition: u32,
    ) -> Result<FileTarget, u32> {
        if self.is_ram_path(path) {
            return Ok(FileTarget {
                key: self.file_key(path, false)?,
                host: None,
                volume: None,
                read_only: false,
            });
        }
        let (exact, mount) = self.exact_path(
            path,
            access & 2 != 0 || disposition == 1 || disposition == 2,
        )?;
        let volume = Self::quota(mount);
        let read_only = mount.read_only;
        // Preserve the validated wrapped-install fallback for reads only.
        let target = if access == 1 && disposition == 3 {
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
        let target = self.prepare_overlay(path, mount, target, access, share, disposition)?;
        let key = if target.exists() {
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
        Ok(FileTarget {
            key,
            host: Some(target),
            volume,
            read_only,
        })
    }

    fn prepare_overlay(
        &self,
        path: &str,
        mount: &Mount,
        mut target: PathBuf,
        access: u32,
        share: u32,
        disposition: u32,
    ) -> Result<PathBuf, u32> {
        let read_only = mount.read_only;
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
            check_share(&mut state, &source_key, access, share, false)?;
            if access & 2 != 0
                && state
                    .attributes
                    .get(&source_key)
                    .is_some_and(|a| a & 1 != 0)
            {
                return Err(5);
            }
            check_truncation(&state, &source_key, disposition)?;
            pocket_host_fs::copy_data(source, &target).map_err(|e| io_error(&e))?;
        }
        Ok(target)
    }

    fn open_storage(
        &mut self,
        path: &str,
        access: u32,
        share: u32,
        disposition: u32,
        append: bool,
        attributes: u32,
    ) -> Result<OpenResult, u32> {
        if disposition == 5 && access & 2 == 0 {
            return Err(87);
        }
        let FileTarget {
            key,
            host,
            volume,
            read_only,
        } = self.storage_target(path, access, share, disposition)?;
        let shared = self.shared.clone();
        let mut state = shared.0.lock().unwrap();
        check_share(&mut state, &key, access, share, false)?;
        check_truncation(&state, &key, disposition)?;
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
        let lease = Arc::new(Lease {
            mapped: Default::default(),
            access,
            share,
            volume,
        });
        let h = if let Some(path) = host {
            self.open_host_file(&mut state, path, &lease, disposition, append, existed)?
        } else {
            self.open_ram_file(path, &lease, disposition, append, existed)?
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

    fn open_host_file(
        &mut self,
        state: &mut Shared,
        path: PathBuf,
        lease: &Arc<Lease>,
        disposition: u32,
        append: bool,
        existed: bool,
    ) -> Result<u32, u32> {
        let access = lease.access;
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
        if access & 2 == 0 && !existed && (disposition == 1 || disposition == 2 || disposition == 4)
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
                access: access_mode(access),
                file,
                stdio_reader: None,
                text_mode: false,
                lease: Some(lease.clone()),
                append,
                for_mapping: false,
            })),
        );
        Ok(handle)
    }

    fn open_ram_file(
        &mut self,
        path: &str,
        lease: &Arc<Lease>,
        disposition: u32,
        append: bool,
        existed: bool,
    ) -> Result<u32, u32> {
        let a = access_mode(lease.access);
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
        Ok(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_open_neither_consumes_a_handle_nor_enrolls_a_lease() {
        let shared = VfsShared::default();
        let mut next = HANDLE_BASE;
        let mut table = HashMap::<u32, Arc<Arc<Lease>>>::new();
        let result = open_driver(&shared, &mut next, &mut table, "test", 1, 3, |_, _| Err(5));
        assert_eq!(result, Err(5));
        assert_eq!(next, HANDLE_BASE);
        assert!(table.is_empty());
        assert!(shared.0.lock().unwrap().leases.is_empty());
    }

    #[test]
    fn driver_overflow_does_not_publish_an_object() {
        let shared = VfsShared::default();
        let mut next = u32::MAX;
        let mut table = HashMap::new();
        let result = open_driver(&shared, &mut next, &mut table, "test", 1, 3, |_, l| Ok(l));
        assert_eq!(result, Err(8));
        assert_eq!(next, u32::MAX);
        assert!(table.is_empty());
        assert!(shared.0.lock().unwrap().leases.is_empty());
    }

    #[test]
    fn cross_process_gps_writer_is_exclusive_until_last_alias_closes() {
        let shared = VfsShared::default();
        let mut next = HANDLE_BASE;
        let mut first = HashMap::new();
        let mut second = HashMap::new();
        let handle = open_driver(
            &shared,
            &mut next,
            &mut first,
            GPS_DRIVER_LEASE,
            2,
            3,
            |_, l| Ok(l),
        )
        .unwrap();
        let alias = first.remove(&handle).unwrap();
        let mut open = || {
            open_driver(
                &shared,
                &mut next,
                &mut second,
                GPS_DRIVER_LEASE,
                2,
                3,
                |_, l| Ok(l),
            )
        };
        assert_eq!(open(), Err(32));
        drop(alias);
        assert_eq!(open(), Ok(handle + 1));
    }

    #[test]
    fn only_truncating_dispositions_reject_mapped_files() {
        let shared = VfsShared::default();
        let mut next = HANDLE_BASE;
        let mut table = HashMap::new();
        let h = open_driver(&shared, &mut next, &mut table, "file", 3, 3, |_, l| Ok(l)).unwrap();
        table[&h]
            .mapped
            .store(1, std::sync::atomic::Ordering::Relaxed);
        let state = shared.0.lock().unwrap();
        for disposition in 1..=5 {
            let expected = if matches!(disposition, 2 | 5) {
                Err(1224)
            } else {
                Ok(())
            };
            assert_eq!(check_truncation(&state, "file", disposition), expected);
        }
    }

    #[test]
    fn live_open_checks_all_access_and_share_combinations() {
        for key in ["file", GPS_DRIVER_LEASE] {
            for access in 0..=3 {
                for share in 0..=3 {
                    let mut state = Shared::default();
                    let lease = Arc::new(Lease {
                        access,
                        share,
                        volume: None,
                        mapped: Default::default(),
                    });
                    state
                        .leases
                        .insert(key.into(), vec![Arc::downgrade(&lease)]);
                    for requested in 0..=3 {
                        for offered in 0..=3 {
                            let compatible =
                                requested & share == requested && access & offered == access;
                            let writers = key == GPS_DRIVER_LEASE && requested >= 2 && access >= 2;
                            assert_eq!(
                                check_share(
                                    &mut state,
                                    key,
                                    requested,
                                    offered,
                                    key == GPS_DRIVER_LEASE
                                )
                                .is_ok(),
                                compatible && !writers
                            );
                        }
                    }
                }
            }
        }
    }
}
