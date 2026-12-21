//! Optional timestamp metadata record; no host paths escape into the checkpoint.
use super::*;
use serde::{Deserialize, Serialize};
#[derive(Default, Serialize, Deserialize)]
pub struct MetadataSnapshot {
    ram: HashMap<u64, u64>,
    overrides: Vec<(usize, String, Vec<String>, timestamps::Overrides)>,
}
impl MetadataSnapshot {
    pub(crate) fn ram_time(&self, id: u64) -> u64 {
        self.ram.get(&id).copied().unwrap_or(0)
    }
}
impl Vfs {
    pub(crate) fn capture_metadata(
        &self,
        private: &HashMap<u32, VfsObject>,
    ) -> Result<MetadataSnapshot, String> {
        let mut saved = MetadataSnapshot::default();
        let mut files = Vec::new();
        if let Some(ram) = &self.ram {
            files.extend(
                ram.files
                    .lock()
                    .map_err(|_| "RAM store poisoned")?
                    .files
                    .values()
                    .cloned(),
            );
        }
        for open in self.ram_handles.values() {
            files.push(
                open.lock()
                    .map_err(|_| "RAM description poisoned")?
                    .file
                    .clone(),
            );
        }
        for object in private.values() {
            if let VfsObjectInner::Ram(open) = &object.0 {
                files.push(
                    open.lock()
                        .map_err(|_| "RAM description poisoned")?
                        .file
                        .clone(),
                );
            }
        }
        for f in files {
            saved.ram.insert(
                Arc::as_ptr(&f) as usize as u64,
                f.lock().map_err(|_| "RAM file poisoned")?.time,
            );
        }
        let shared = self.shared.0.lock().map_err(|_| "VFS metadata poisoned")?;
        for (key, time) in &shared.time_overrides {
            for (index, mount) in self.mounts.iter().enumerate() {
                let root = mount
                    .host_dir
                    .canonicalize()
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/")
                    .to_ascii_lowercase();
                let normalized = key.replace('\\', "/");
                if let Some(relative) =
                    normalized.strip_prefix(&(root.trim_end_matches('/').to_owned() + "/"))
                {
                    saved.overrides.push((
                        index,
                        mount.prefix.clone(),
                        relative.split('/').map(str::to_owned).collect(),
                        *time,
                    ));
                    break;
                }
            }
        }
        Ok(saved)
    }
    pub(crate) fn prepare_metadata(&mut self, saved: MetadataSnapshot) -> Result<(), String> {
        if saved.ram.len() > 65536
            || saved.overrides.len() > 65536
            || saved.ram.keys().any(|id| *id == 0)
        {
            return Err("VFS timestamp quota or identity invalid".into());
        }
        let mut restored = HashMap::new();
        for (index, prefix, relative, time) in &saved.overrides {
            time.validate()?;
            let mount = self
                .mounts
                .get(*index)
                .filter(|m| m.prefix == *prefix)
                .ok_or("timestamp mount differs")?;
            if relative.is_empty()
                || relative.iter().any(|p| {
                    p.is_empty() || p == "." || p == ".." || p.contains(['\0', '/', '\\', ':'])
                })
            {
                return Err("invalid timestamp relative path".into());
            }
            let guest = format!("{}{}", mount.prefix, relative.join("/"));
            let host = self
                .host_path_for_mount(mount, &self.normalise_guest_path(&guest))
                .ok_or("timestamp escaped mount")?;
            let canonical = if host.exists() {
                host.canonicalize().map_err(|e| e.to_string())?
            } else {
                host.parent()
                    .ok_or("timestamp parent missing")?
                    .canonicalize()
                    .map_err(|e| e.to_string())?
                    .join(host.file_name().ok_or("timestamp filename missing")?)
            };
            let key = canonical.to_string_lossy().to_ascii_lowercase();
            if restored.insert(key, *time).is_some() {
                return Err("duplicate timestamp backing".into());
            }
        }
        let mut state = self.shared.0.lock().map_err(|_| "VFS metadata poisoned")?;
        for (key, time) in restored {
            state.time_overrides.insert(key, time);
        }
        drop(state);
        self.snapshot_metadata = saved;
        Ok(())
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    #[test]
    fn ram_file_time_is_an_independent_record_and_survives_cold_reconstruction() {
        let mut v = Vfs::new();
        v.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
        let h = v.open_file("\\file", 3, 3, 1, false, 0).unwrap().handle;
        let time = 116444736030000000;
        v.write(h, b"saved").unwrap();
        v.set_file_times(h, [Some(time), None, None]).unwrap();
        let metadata = v.capture_metadata(&HashMap::new()).unwrap();
        let files = v.capture_file_snapshot().unwrap();
        drop(v);
        let mut v = Vfs::new();
        v.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
        v.prepare_metadata(metadata).unwrap();
        v.restore_file_snapshot(files).unwrap();
        assert_eq!(v.file_times(h), Some([time; 3]));
        let mut b = [0; 5];
        v.seek(h, 0, SeekKind::Begin);
        assert_eq!(v.read(h, &mut b), Some(5));
        assert_eq!(&b, b"saved");
    }
}
