//! Device identity contracts and reconstruction of process-local aliases.
use super::*;

fn validate_shared_device(record: &DeviceDescription, object: &VfsObject) -> Result<(), String> {
    let contract = match (&record.kind, &object.0) {
        (DeviceKind::Bluetooth, VfsObjectInner::BluetoothDriver(open)) => {
            Some((open._lease.access, open._lease.share))
        }
        (
            DeviceKind::BluetoothPort {
                index,
                registration,
                ..
            },
            VfsObjectInner::Bluetooth(open),
        ) if *index == open.index && *registration == open.registration => {
            Some((open._lease.access, open._lease.share))
        }
        (DeviceKind::Vibration, VfsObjectInner::Vibration(open)) => {
            Some((open._lease.access, open._lease.share))
        }
        (kind, VfsObjectInner::Pal(open)) if kind.pal_state() == Some(open.snapshot()?) => {
            Some((open._lease.access, open._lease.share))
        }
        (DeviceKind::Gps { .. }, VfsObjectInner::Gps(open)) => {
            Some((open._lease.access, open._lease.share))
        }
        (DeviceKind::Camera(_), VfsObjectInner::Camera(open)) => {
            Some((open._lease.access, open._lease.share))
        }
        (DeviceKind::Accelerometer(a), VfsObjectInner::HtcSensor(b)) if a == b => Some((0, 0)),
        _ => None,
    };
    if contract != Some((record.access, record.share)) {
        return Err("inconsistent shared device description".into());
    }
    Ok(())
}

impl Vfs {
    pub(super) fn stage_devices(
        &mut self,
        pending: &mut PendingHandles,
        records: Vec<DeviceDescription>,
    ) -> Result<(), String> {
        for record in records {
            if record.access > 3
                || record.share & !3 != 0
                || !reserve_handles(&mut pending.ids, &record.handles)
            {
                return Err("invalid saved VFS device description".into());
            }
            let identity = pending
                .identities
                .get(&record.handles[0])
                .ok_or("missing device identity binding")?;
            if let Some(object) = self.restored_object(identity)? {
                validate_shared_device(&record, &object)?;
                pending
                    .reused
                    .extend(record.handles.into_iter().map(|id| (id, object.clone())));
                continue;
            }
            self.reopen_device(pending, record)?;
        }
        Ok(())
    }

    fn reopen_device(
        &mut self,
        pending: &mut PendingHandles,
        record: DeviceDescription,
    ) -> Result<(), String> {
        let lease = || {
            Arc::new(Lease {
                access: record.access,
                share: record.share,
                mapped: Default::default(),
                volume: None,
            })
        };
        let (key, lease) = match record.kind {
            DeviceKind::Bluetooth => {
                let lease = lease();
                let driver = Arc::new(BluetoothDriverOpen {
                    service: self.bluetooth_service(),
                    access: record.access,
                    _lease: lease.clone(),
                });
                bind(&mut pending.drivers, record.handles, driver);
                (BLUETOOTH_DRIVER_LEASE.to_owned(), lease)
            }
            DeviceKind::BluetoothPort {
                index,
                registration,
                port,
            } => {
                if !(1..=9).contains(&index) || registration < 0xb7000000 {
                    return Err("invalid saved Bluetooth port description".into());
                }
                let lease = lease();
                let open = Arc::new(BluetoothOpen {
                    index,
                    registration,
                    port: self.bluetooth.service.restore_port(port)?,
                    access: record.access,
                    _lease: lease.clone(),
                });
                bind(&mut pending.bluetooth_handles, record.handles, open);
                (format!("bluetooth:COM{index}:{registration}"), lease)
            }
            DeviceKind::Vibration => {
                let lease = lease();
                let driver = Arc::new(VibrationOpen {
                    service: self.vibration_service(),
                    access: record.access,
                    _lease: lease.clone(),
                });
                bind(&mut pending.vibration_handles, record.handles, driver);
                (VIBRATION_DRIVER_LEASE.to_owned(), lease)
            }
            kind @ (DeviceKind::Pal(_)
            | DeviceKind::PalState(_)
            | DeviceKind::PalRadio(_)
            | DeviceKind::PalRadioWithSms(..)) => {
                let saved = kind.pal_state().ok_or("missing saved PAL state")?;
                saved.validate()?;
                let lease = lease();
                let open = Arc::new(PalOpen::new(lease.clone(), saved));
                bind(&mut pending.pal_handles, record.handles, open);
                (PAL_DRIVER_LEASE.to_owned(), lease)
            }
            DeviceKind::Gps { fixed } => {
                let lease = lease();
                let device = self
                    .gps_service()
                    .open()
                    .map_err(|error| format!("cannot reopen GPS1: WinCE error {error}"))?;
                device
                    .lock()
                    .map_err(|_| "GPS device lock poisoned")?
                    .restore_fix_status(fixed);
                let open = Arc::new(GpsOpen {
                    device,
                    access: record.access,
                    _lease: lease.clone(),
                });
                bind(&mut pending.gps_handles, record.handles, open);
                (GPS_DRIVER_LEASE.to_owned(), lease)
            }
            DeviceKind::Camera(saved) => {
                let lease = lease();
                let device = self
                    .camera_service()
                    .open()
                    .map_err(|error| format!("cannot reopen CAM1: WinCE error {error}"))?;
                device
                    .lock()
                    .map_err(|_| "camera device lock poisoned")?
                    .restore_snapshot(saved)
                    .map_err(|error| format!("cannot restore camera: WinCE error {error}"))?;
                let open = Arc::new(CameraOpen {
                    device,
                    access: record.access,
                    _lease: lease.clone(),
                });
                bind(&mut pending.camera_handles, record.handles, open);
                (CAMERA_DRIVER_LEASE.to_owned(), lease)
            }
            DeviceKind::Accelerometer(stream) => {
                if record.access != 0 || record.share != 0 {
                    return Err("invalid saved accelerometer handle".into());
                }
                pending
                    .accelerometers
                    .extend(record.handles.into_iter().map(|id| (id, stream)));
                return Ok(());
            }
        };
        pending.enrolled.entry(key.into()).or_default().push(lease);
        Ok(())
    }
}
