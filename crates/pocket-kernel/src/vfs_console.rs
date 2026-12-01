//! Console devices/open descriptions share the normal VFS identity domain.
use super::*;
use serde::{Deserialize, Serialize};
#[derive(Default, Serialize, Deserialize)]
pub struct ConsoleSnapshot {
    device: Option<(u64, crate::console::Device)>,
    descriptions: Vec<Description>,
}
#[derive(Serialize, Deserialize)]
struct Description {
    identity: u64,
    handles: Vec<u32>,
    access: u32,
    console: bool,
}
impl Vfs {
    pub(crate) fn capture_console(
        &self,
        private: &HashMap<u32, VfsObject>,
    ) -> Result<ConsoleSnapshot, String> {
        let device = self
            .console_device
            .as_ref()
            .map(|d| {
                Ok::<_, String>((
                    Arc::as_ptr(d) as usize as u64,
                    d.lock().map_err(|_| "console device poisoned")?.clone(),
                ))
            })
            .transpose()?;
        let mut descriptions = HashMap::<u64, Description>::new();
        for (h, o) in self
            .open_handles()
            .into_iter()
            .filter_map(|h| self.export_handle(h).map(|o| (h, o)))
            .chain(private.iter().map(|(&h, o)| (h, o.clone())))
        {
            let (identity, access, console) = match &o.0 {
                VfsObjectInner::Console(open) => {
                    if self
                        .console_device
                        .as_ref()
                        .is_none_or(|d| !Arc::ptr_eq(d, &open.device))
                    {
                        return Err("console description has another device".into());
                    }
                    (Arc::as_ptr(open) as usize as u64, open.access, true)
                }
                VfsObjectInner::Null(a) => (Arc::as_ptr(a) as usize as u64, **a, false),
                _ => continue,
            };
            descriptions
                .entry(identity)
                .or_insert_with(|| Description {
                    identity,
                    handles: Vec::new(),
                    access,
                    console,
                })
                .handles
                .push(h);
        }
        if let Some((_, d)) = &device {
            d.validate_checkpoint()?;
        }
        Ok(ConsoleSnapshot {
            device,
            descriptions: descriptions.into_values().collect(),
        })
    }
    pub(crate) fn prepare_console(&mut self, saved: ConsoleSnapshot) {
        self.console_checkpoint = saved;
    }
    pub(super) fn restore_console_checkpoint(
        &mut self,
        identities: &HashMap<u32, SnapshotObjectId>,
    ) -> Result<(), String> {
        let saved = std::mem::take(&mut self.console_checkpoint);
        if saved.descriptions.len() > 4096 {
            return Err("console description quota".into());
        }
        let device = if let Some((id, d)) = saved.device {
            if id == 0 {
                return Err("invalid console device identity".into());
            }
            d.validate_checkpoint()?;
            if let Some(domain) = &self.snapshot_restore_domain {
                let mut domain = domain.lock().map_err(|_| "VFS console domain poisoned")?;
                if let Some(old) = domain.consoles.get(&id) {
                    if *old.lock().map_err(|_| "console device poisoned")? != d {
                        return Err("inconsistent shared console device".into());
                    }
                    Some(old.clone())
                } else {
                    let device = Arc::new(Mutex::new(d));
                    domain.consoles.insert(id, device.clone());
                    Some(device)
                }
            } else {
                Some(Arc::new(Mutex::new(d)))
            }
        } else {
            None
        };
        let mut ids = std::collections::HashSet::new();
        for record in saved.descriptions {
            if record.identity == 0
                || record.handles.is_empty()
                || record.access > 3
                || record
                    .handles
                    .iter()
                    .any(|h| identities.get(h) != Some(&SnapshotObjectId::Shared(record.identity)))
                || record.handles.iter().any(|h| {
                    *h == 0 || *h == INVALID_HANDLE_VALUE || self.is_handle(*h) || !ids.insert(*h)
                })
            {
                return Err("invalid console description or handle".into());
            }
            let identity = SnapshotObjectId::Shared(record.identity);
            let previous = self
                .snapshot_restore_domain
                .as_ref()
                .map(|d| {
                    d.lock()
                        .map_err(|_| "VFS console domain poisoned")
                        .map(|d| d.object(&identity))
                })
                .transpose()?
                .flatten();
            let object = if let Some(object) = previous {
                let valid = match &object.0 {
                    VfsObjectInner::Console(open) if record.console => {
                        open.access == record.access
                            && device
                                .as_ref()
                                .is_some_and(|d| Arc::ptr_eq(d, &open.device))
                    }
                    VfsObjectInner::Null(a) if !record.console => **a == record.access,
                    _ => false,
                };
                if !valid {
                    return Err("inconsistent shared console description".into());
                }
                object
            } else if record.console {
                VfsObject(
                    VfsObjectInner::Console(Arc::new(ConsoleOpen {
                        access: record.access,
                        device: device
                            .as_ref()
                            .ok_or("console has no saved device")?
                            .clone(),
                    })),
                    None,
                )
            } else {
                VfsObject(VfsObjectInner::Null(Arc::new(record.access)), None)
            };
            for handle in record.handles {
                if !self.import_handle(handle, object.clone()) {
                    return Err("cannot restore console handle".into());
                }
            }
        }
        self.console_device = device;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_console_record_preserves_aliases_input_and_shared_devices() {
        let mut source = Vfs::new();
        let h = source.open_file("CON:", 3, 3, 3, false, 0).unwrap().handle;
        assert!(source.duplicate_file(h, h + 32));
        let nul = source.open_file("NUL:", 3, 3, 3, false, 0).unwrap().handle;
        let device = source.console_device().unwrap();
        device.lock().unwrap().write_text("hello");
        device.lock().unwrap().character('x');
        device.lock().unwrap().key(13, false);
        let saved = source.capture_console(&HashMap::new()).unwrap();
        let files = source.capture_file_snapshot().unwrap();
        let mut restored = Vfs::new();
        restored.prepare_console(saved);
        restored.restore_file_snapshot(files).unwrap();
        assert!(Arc::ptr_eq(
            &restored.console_open(h).unwrap(),
            &restored.console_open(h + 32).unwrap()
        ));
        assert_eq!(
            restored
                .console_device()
                .unwrap()
                .lock()
                .unwrap()
                .read_utf16(8, true),
            Some(vec![120, 10])
        );
        assert_eq!(restored.read(nul, &mut [0; 8]), Some(0));
        assert_eq!(restored.write(nul, b"discard"), Some(7));
        assert!(restored.close(h));
        assert!(restored.console_open(h + 32).is_some());
    }
}
