//! Typed CEDB volumes with bounded VFS persistence and process-local cursors.
//! All volume I/O goes through the shared guest VFS, including private overlays.
use super::STORE_GATE;
use crate::vfs::Vfs;
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
};

pub const MAX_VOLUME_BYTES: usize = 4 * 1024 * 1024;
pub type Guid = [u8; 16];
pub type Properties = BTreeMap<u32, Value>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    FileTime(u64),
    Text(Vec<u16>),
    Blob(Vec<u8>),
    Bool(u32),
    Double(u64),
}
impl Value {
    pub fn compare(&self, other: &Self, flags: u32) -> Ordering {
        match (self, other) {
            (Self::I16(a), Self::I16(b)) => a.cmp(b),
            (Self::U16(a), Self::U16(b)) => a.cmp(b),
            (Self::I32(a), Self::I32(b)) => a.cmp(b),
            (Self::U32(a), Self::U32(b)) | (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::FileTime(a), Self::FileTime(b)) => a.cmp(b),
            (Self::Double(a), Self::Double(b)) => f64::from_bits(*a).total_cmp(&f64::from_bits(*b)),
            (Self::Blob(a), Self::Blob(b)) => a.cmp(b),
            (Self::Text(a), Self::Text(b)) => {
                let (a, b) = (String::from_utf16_lossy(a), String::from_utf16_lossy(b));
                if flags & 2 != 0 {
                    a.to_lowercase().cmp(&b.to_lowercase())
                } else {
                    a.cmp(&b)
                }
            }
            _ => Ordering::Equal,
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sort {
    pub key_flags: u16,
    pub properties: Vec<(u32, u32)>,
}
impl Sort {
    pub fn compare(&self, a: &Properties, b: &Properties) -> Ordering {
        for (id, flags) in &self.properties {
            let ordering = match (a.get(id), b.get(id)) {
                (Some(a), Some(b)) => {
                    let result = a.compare(b, *flags);
                    if flags & 1 != 0 {
                        result.reverse()
                    } else {
                        result
                    }
                }
                (None, None) => Ordering::Equal,
                (None, Some(_)) => {
                    if flags & 4 != 0 {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    }
                }
                (Some(_), None) => {
                    if flags & 4 != 0 {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    }
                }
            };
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        Ordering::Equal
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Database {
    pub name: String,
    pub kind: u32,
    pub flags: u32,
    pub sorts: Vec<Sort>,
    pub modified: u64,
    pub records: BTreeMap<u32, Properties>,
}
impl Database {
    pub fn ordered(&self, sort: &Sort) -> Vec<u32> {
        let mut result: Vec<_> = self.records.keys().copied().collect();
        if !sort.properties.is_empty() {
            result.sort_by(|a, b| {
                sort.compare(&self.records[a], &self.records[b])
                    .then_with(|| a.cmp(b))
            });
        }
        result
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Volume {
    magic: String,
    pub guid: Guid,
    pub next_oid: u32,
    pub databases: BTreeMap<u32, Database>,
}
impl Volume {
    fn new(guid: Guid) -> Self {
        Self {
            magic: "PocketHLE CEDB 1".into(),
            guid,
            // The system volume shares its OID namespace with the contact store.
            next_oid: if guid == [0; 16] {
                super::CONTACT_OID_LIMIT
            } else {
                0
            },
            databases: BTreeMap::new(),
        }
    }
    pub fn alloc_oid(&mut self) -> Option<u32> {
        self.next_oid = self.next_oid.checked_add(1)?;
        (self.next_oid != u32::MAX).then_some(self.next_oid)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cursor {
    pub volume: Guid,
    pub database: u32,
    pub record: Option<u32>,
    pub autoincrement: bool,
    pub sort: Sort,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mount {
    pub path: String,
    pub references: u32,
}
#[derive(Default)]
pub struct Store {
    pub mounts: HashMap<Guid, Mount>,
    pub cursors: HashMap<u32, Cursor>,
    next_handle: u32,
    searches: HashMap<u32, std::collections::VecDeque<(Guid, u32)>>,
}

fn read_file(vfs: &mut Vfs, path: &str) -> Result<Vec<u8>, u32> {
    vfs.read_file_bytes(path, MAX_VOLUME_BYTES)
}
fn decode(data: &[u8], guid: Guid) -> Result<Volume, u32> {
    if data.len() > MAX_VOLUME_BYTES {
        return Err(13);
    }
    let mut volume: Volume = serde_json::from_slice(data).map_err(|_| 13u32)?;
    // A copied or renamed file volume acquires the identity of its mount.
    // The system store must never be treated as a portable volume.
    if volume.guid == [255; 16] || (volume.guid == [0; 16]) != (guid == [0; 16]) {
        return Err(13);
    }
    volume.guid = guid;
    volume.validate(guid)?;
    Ok(volume)
}
fn save_file(vfs: &mut Vfs, path: &str, volume: &Volume, create_new: bool) -> Result<(), u32> {
    volume.validate(volume.guid)?;
    let bytes = serde_json::to_vec(volume).map_err(|_| 13u32)?;
    if bytes.len() > MAX_VOLUME_BYTES {
        return Err(112);
    }
    vfs.write_file_atomic(path, &bytes, create_new)
}
pub fn modified_now() -> u64 {
    let duration = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    116_444_736_000_000_000 + (duration.as_nanos() / 100) as u64
}
fn path_guid(path: &str) -> Guid {
    let path = path
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\\")
        .to_lowercase();
    let hash = |seed: u64| {
        path.bytes().fold(seed, |value, byte| {
            (value ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        })
    };
    let mut guid = [0; 16];
    guid[..8].copy_from_slice(&hash(0xcbf29ce484222325).to_le_bytes());
    guid[8..].copy_from_slice(&hash(0x9e3779b97f4a7c15).to_le_bytes());
    guid[6] = (guid[6] & 15) | 0x40;
    guid[8] = (guid[8] & 63) | 0x80;
    guid
}
impl Store {
    fn path(&self, guid: Guid) -> Result<String, u32> {
        if guid == [0; 16] {
            Ok("\\Windows\\PocketHLE-System.cedb.json".into())
        } else {
            self.mounts.get(&guid).map(|m| m.path.clone()).ok_or(6)
        }
    }
    pub fn mount(&mut self, vfs: &mut Vfs, path: &str, flags: u32) -> Result<Guid, u32> {
        let _gate = STORE_GATE.lock().map_err(|_| 29u32)?;
        let mode = flags & 0xffff;
        if !(1..=5).contains(&mode) || flags & !0x10007 != 0 {
            return Err(87);
        }
        let path = vfs.full_guest_path(path);
        let guid = path_guid(&path);
        if let Some(mount) = self.mounts.get_mut(&guid) {
            if mode == 1 {
                return Err(183);
            }
            if mode == 2 || mode == 5 {
                return Err(32);
            }
            mount.references = mount.references.checked_add(1).ok_or(8u32)?;
            return Ok(guid);
        }
        if self.mounts.len() >= 16 {
            return Err(8);
        }
        let existing = read_file(vfs, &path);
        let volume = match (mode, existing) {
            (1, Ok(_)) => return Err(183),
            (2, Ok(_)) | (2, Err(2 | 3)) => Volume::new(guid),
            (5, Err(error)) | (3, Err(error)) => return Err(error),
            (5, Ok(_)) => Volume::new(guid),
            (_, Ok(data)) => decode(&data, guid)?,
            (1 | 4, Err(2 | 3)) => Volume::new(guid),
            (_, Err(error)) => return Err(error),
        };
        if matches!(mode, 1 | 2 | 4 | 5) {
            save_file(vfs, &path, &volume, mode == 1)?;
        }
        self.mounts.insert(
            guid,
            Mount {
                path,
                references: 1,
            },
        );
        Ok(guid)
    }
    pub fn unmount(&mut self, guid: Guid) -> Result<(), u32> {
        if self.cursors.values().any(|c| c.volume == guid) {
            return Err(32);
        }
        let mount = self.mounts.get_mut(&guid).ok_or(6u32)?;
        mount.references -= 1;
        if mount.references == 0 {
            self.mounts.remove(&guid);
        }
        Ok(())
    }
    fn load(&self, vfs: &mut Vfs, guid: Guid) -> Result<Volume, u32> {
        let path = self.path(guid)?;
        match read_file(vfs, &path) {
            Ok(bytes) => decode(&bytes, guid),
            Err(2 | 3) if guid == [0; 16] => Ok(Volume::new(guid)),
            Err(error) => Err(error),
        }
    }
    pub fn snapshot(&self, vfs: &mut Vfs, guid: Guid) -> Result<Volume, u32> {
        let _gate = STORE_GATE.lock().map_err(|_| 29u32)?;
        self.load(vfs, guid)
    }
    pub fn update<T>(
        &mut self,
        vfs: &mut Vfs,
        guid: Guid,
        change: impl FnOnce(&mut Volume) -> Result<T, u32>,
    ) -> Result<T, u32> {
        self.edit(vfs, guid, |volume, _| {
            change(volume).map(|result| (result, true))
        })
    }

    /// Keep a read/modify/write pass under one lock. A read-only pass must
    /// not rewrite the volume or consume a second copy of the guest quota.
    pub fn edit<T>(
        &mut self,
        vfs: &mut Vfs,
        guid: Guid,
        change: impl FnOnce(&mut Volume, &mut Vfs) -> Result<(T, bool), u32>,
    ) -> Result<T, u32> {
        let _gate = STORE_GATE.lock().map_err(|_| 29u32)?;
        let mut volume = self.load(vfs, guid)?;
        let (result, dirty) = change(&mut volume, vfs)?;
        if dirty {
            save_file(vfs, &self.path(guid)?, &volume, false)?;
        }
        Ok(result)
    }
    fn allocate_handle(&mut self) -> Result<u32, u32> {
        if self.cursors.len() + self.searches.len() >= 64 || self.next_handle >= 0x00ff_ffff {
            return Err(8);
        }
        self.next_handle += 1;
        Ok(0xe300_0000 + self.next_handle)
    }

    /// Keep only identities, never a second copy of the database contents.
    pub fn enumerate(
        &mut self,
        vfs: &mut Vfs,
        volume: Option<Guid>,
        kind: u32,
    ) -> Result<u32, u32> {
        let volumes = if let Some(guid) = volume {
            vec![guid]
        } else {
            let mut ids = vec![[0; 16]];
            ids.extend(self.mounts.keys().copied());
            ids.sort_unstable();
            ids
        };
        let mut rows = std::collections::VecDeque::new();
        for guid in volumes {
            if guid == [0; 16] && kind == 0 {
                rows.push_back((guid, 1));
            }
            for (oid, db) in self.snapshot(vfs, guid)?.databases {
                if kind == 0 || db.kind == kind {
                    if rows.len() >= 4096 {
                        return Err(8);
                    }
                    rows.push_back((guid, oid));
                }
            }
        }
        let handle = self.allocate_handle()?;
        self.searches.insert(handle, rows);
        Ok(handle)
    }

    pub fn next_database(&mut self, vfs: &mut Vfs, handle: u32) -> Result<(Guid, u32), u32> {
        let (guid, oid) = self
            .searches
            .get_mut(&handle)
            .ok_or(6u32)?
            .pop_front()
            .ok_or(259u32)?;
        let contacts = guid == [0; 16] && oid == 1;
        if !(contacts || self.snapshot(vfs, guid)?.databases.contains_key(&oid)) {
            return Err(1018);
        }
        Ok((guid, oid))
    }

    pub fn close_search(&mut self, handle: u32) -> bool {
        self.searches.remove(&handle).is_some()
    }

    pub fn open(&mut self, cursor: Cursor) -> Result<u32, u32> {
        let handle = self.allocate_handle()?;
        self.cursors.insert(handle, cursor);
        Ok(handle)
    }
    pub fn flush(&self, vfs: &mut Vfs, guid: Guid) -> Result<(), u32> {
        let _gate = STORE_GATE.lock().map_err(|_| 29u32)?;
        let path = self.path(guid)?;
        let h = vfs.open_file(&path, 3, 3, 3, false, 0)?.handle;
        let result = vfs.flush(h).map_err(|_| 29u32);
        vfs.close(h);
        result
    }
}

impl Sort {
    fn valid(&self) -> bool {
        self.key_flags & !0x200 == 0
            && self.properties.len() <= 3
            && self
                .properties
                .iter()
                .all(|(id, flags)| valid_type(*id) && flags & !0x607 == 0)
            && self
                .properties
                .iter()
                .enumerate()
                .all(|(i, (id, _))| !self.properties[..i].iter().any(|(old, _)| old == id))
    }
}
fn valid_type(id: u32) -> bool {
    matches!(id & 0xffff, 2 | 18 | 3 | 19 | 64 | 31 | 65 | 11 | 5)
}
impl Volume {
    fn validate(&self, guid: Guid) -> Result<(), u32> {
        if self.magic != "PocketHLE CEDB 1"
            || self.guid != guid
            || self.next_oid == u32::MAX
            || self.databases.len() > 4096
        {
            return Err(13);
        }
        let mut ids = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for (&oid, db) in &self.databases {
            if oid == 0
                || oid > self.next_oid
                || !ids.insert(oid)
                || guid == [0; 16] && oid == 1
                || db.name.is_empty()
                || db.name.contains('\0')
                || db.name.encode_utf16().count() >= 32
                || !names.insert(db.name.to_ascii_lowercase())
                || db.flags & !0x30000 != 0
                || db.sorts.len() > 4
                || db
                    .sorts
                    .iter()
                    .any(|s| !s.valid() || s.properties.is_empty())
                || db.records.len() > 65535
            {
                return Err(13);
            }
            for (&oid, props) in &db.records {
                if oid == 0 || oid > self.next_oid || !ids.insert(oid) || props.len() > 1024 {
                    return Err(13);
                }
                let mut size = props.len() * 16;
                for (&id, v) in props {
                    let kind = match v {
                        Value::I16(_) => 2,
                        Value::U16(_) => 18,
                        Value::I32(_) => 3,
                        Value::U32(_) => 19,
                        Value::FileTime(_) => 64,
                        Value::Text(t) => {
                            if t.len() >= 32735 || t.contains(&0) {
                                return Err(13);
                            }
                            size += (t.len() + 1) * 2 + 3;
                            31
                        }
                        Value::Blob(b) => {
                            if b.len() > 65471 {
                                return Err(13);
                            }
                            size += b.len() + 3;
                            65
                        }
                        Value::Bool(_) => 11,
                        Value::Double(_) => 5,
                    };
                    if id & 0xffff != kind {
                        return Err(13);
                    }
                }
                if size > 128 * 1024 {
                    return Err(13);
                }
                if db.sorts.iter().any(|s| {
                    s.properties
                        .iter()
                        .any(|(id, f)| f & 0x400 != 0 && !props.contains_key(id))
                }) {
                    return Err(13);
                }
            }
            // Validate unique keys without quadratic comparisons of an untrusted file.
            for sort in db.sorts.iter().filter(|s| s.key_flags & 0x200 != 0) {
                let ordered = db.ordered(sort);
                if ordered.windows(2).any(|p| {
                    sort.compare(&db.records[&p[0]], &db.records[&p[1]]) == Ordering::Equal
                }) {
                    return Err(13);
                }
            }
        }
        Ok(())
    }
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    mounts: HashMap<Guid, Mount>,
    cursors: HashMap<u32, Cursor>,
    next_handle: u32,
    searches: HashMap<u32, std::collections::VecDeque<(Guid, u32)>>,
    volumes: Vec<(String, Volume)>,
}
impl Store {
    pub(crate) fn capture_checkpoint(&self, vfs: &mut Vfs) -> Result<Snapshot, String> {
        let _gate = STORE_GATE.lock().map_err(|_| "CEDB lock poisoned")?;
        let mut guids: std::collections::BTreeSet<_> = self.mounts.keys().copied().collect();
        guids.extend(self.cursors.values().map(|c| c.volume));
        let volumes = guids
            .into_iter()
            .map(|g| {
                Ok((
                    self.path(g).map_err(|e| format!("CEDB path: {e}"))?,
                    self.load(vfs, g).map_err(|e| format!("CEDB read: {e}"))?,
                ))
            })
            .collect::<Result<_, String>>()?;
        let saved = Snapshot {
            mounts: self.mounts.clone(),
            cursors: self.cursors.clone(),
            next_handle: self.next_handle,
            searches: self.searches.clone(),
            volumes,
        };
        saved.validate()?;
        Ok(saved)
    }
}
impl Snapshot {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let bad = || "invalid typed CEDB snapshot".to_string();
        if self.mounts.len() > 16
            || self.cursors.len() + self.searches.len() > 64
            || self.volumes.len() > 17
            || self.next_handle > 0xffffff
        {
            return Err(bad());
        }
        let mut guids = std::collections::HashSet::new();
        let mut paths = std::collections::HashSet::new();
        for (path, v) in &self.volumes {
            v.validate(v.guid).map_err(|_| bad())?;
            if serde_json::to_vec(v).map_err(|_| bad())?.len() > MAX_VOLUME_BYTES
                || !guids.insert(v.guid)
                || !paths.insert(path.to_lowercase())
                || !path.starts_with('\\')
                || path.contains(['\0', ':'])
                || path.split(['\\', '/']).any(|s| s == "." || s == "..")
            {
                return Err(bad());
            }
            if v.guid == [0; 16] {
                if path != "\\Windows\\PocketHLE-System.cedb.json" {
                    return Err(bad());
                }
            } else if self
                .mounts
                .get(&v.guid)
                .is_none_or(|m| m.path != *path || m.references == 0)
                || path_guid(path) != v.guid
            {
                return Err(bad());
            }
        }
        if self
            .mounts
            .keys()
            .any(|g| *g == [0; 16] || !guids.contains(g))
        {
            return Err(bad());
        }
        for (&h, rows) in &self.searches {
            if h <= 0xe3000000
                || h - 0xe3000000 > self.next_handle
                || self.cursors.contains_key(&h)
                || rows.len() > 4096
                || rows
                    .iter()
                    .any(|(guid, oid)| *oid == 0 || *guid == [255; 16])
            {
                return Err(bad());
            }
        }
        for (&h, c) in &self.cursors {
            if h <= 0xe3000000 || h - 0xe3000000 > self.next_handle || !c.sort.valid() {
                return Err(bad());
            }
            let v = self
                .volumes
                .iter()
                .find(|(_, v)| v.guid == c.volume)
                .ok_or_else(bad)?;
            v.1.databases.get(&c.database).ok_or_else(bad)?;
            // Sort definitions can change while a cursor is open. Its validated
            // comparison order remains process-local until that cursor closes.
            // A sibling process can remove the current record between calls.
            // Keep its OID; the next read reports the ordinary end/not-found error.
        }
        Ok(())
    }
    pub(crate) fn restore(self, store: &mut Store, vfs: &mut Vfs) -> Result<(), String> {
        self.validate()?;
        for (path, v) in &self.volumes {
            let bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?;
            vfs.queue_guest_snapshot_metadata(path, bytes)?;
        }
        store.mounts = self.mounts;
        store.cursors = self.cursors;
        store.next_handle = self.next_handle;
        store.searches = self.searches;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn obsolete_typed_record_is_rejected_before_decoding() {
        use pocket_snapshot::fields::FieldSet;
        let mut record = 1u16.to_le_bytes().to_vec();
        record.extend(0x030bu16.to_le_bytes());
        record.extend(1u16.to_le_bytes());
        record.extend(0u64.to_le_bytes());
        let error = crate::KernelSnapshot::read_archive(&mut record.as_slice())
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "unsupported state record 0x030b (typed_cedb) version 1"
        );
    }

    #[test]
    fn volume_checkpoint_defers_host_publication_and_keeps_cursor_and_types() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vfs::new();
        v.mount("\\", dir.path());
        let mut store = Store::default();
        let guid = store.mount(&mut v, "\\test.vol", 1).unwrap();
        let oid = store
            .update(&mut v, guid, |v| {
                let oid = v.alloc_oid().unwrap();
                v.databases.insert(
                    oid,
                    Database {
                        name: "typed".into(),
                        ..Default::default()
                    },
                );
                Ok(oid)
            })
            .unwrap();
        store
            .open(Cursor {
                volume: guid,
                database: oid,
                record: None,
                autoincrement: true,
                sort: Default::default(),
            })
            .unwrap();
        let search = store.enumerate(&mut v, None, 0).unwrap();
        assert_eq!(store.next_database(&mut v, search), Ok(([0; 16], 1)));
        let saved = store.capture_checkpoint(&mut v).unwrap();
        let mut bytes = Vec::new();
        pocket_snapshot::write_value(&mut bytes, &saved).unwrap();
        let saved: Snapshot =
            pocket_snapshot::read_value(bytes.as_slice(), bytes.len() as u64).unwrap();
        store
            .update(&mut v, guid, |v| {
                v.databases.get_mut(&oid).unwrap().name = "newer".into();
                Ok(())
            })
            .unwrap();
        let mut restored = Store::default();
        saved.restore(&mut restored, &mut v).unwrap();
        assert_eq!(
            restored.snapshot(&mut v, guid).unwrap().databases[&oid].name,
            "newer"
        );
        v.install_snapshot_files().unwrap().commit();
        assert_eq!(
            restored.snapshot(&mut v, guid).unwrap().databases[&oid].name,
            "typed"
        );
        assert_eq!(restored.next_database(&mut v, search), Ok((guid, oid)));
        assert_eq!(restored.next_database(&mut v, search), Err(259));
        assert!(restored.close_search(search));
        assert_eq!(restored.cursors.len(), 1);
        assert_eq!(restored.unmount(guid), Err(32));
        let bad = restored.update(&mut v, guid, |v| {
            v.databases
                .get_mut(&oid)
                .unwrap()
                .records
                .insert(oid, BTreeMap::new());
            Ok(())
        });
        assert_eq!(bad, Err(13));
        assert!(restored.snapshot(&mut v, guid).unwrap().databases[&oid]
            .records
            .is_empty());
    }
    #[test]
    fn checkpoint_retains_a_cursor_order_after_database_sort_definitions_change() {
        let mut vfs = Vfs::new();
        vfs.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
        let mut store = Store::default();
        let guid = store.mount(&mut vfs, "\\sort.vol", 1).unwrap();
        let sort = Sort {
            key_flags: 0,
            properties: vec![(0x10003, 0)],
        };
        let oid = store
            .update(&mut vfs, guid, |v| {
                let oid = v.alloc_oid().unwrap();
                v.databases.insert(
                    oid,
                    Database {
                        name: "sort".into(),
                        sorts: vec![sort.clone()],
                        ..Default::default()
                    },
                );
                Ok(oid)
            })
            .unwrap();
        let handle = store
            .open(Cursor {
                volume: guid,
                database: oid,
                record: None,
                autoincrement: false,
                sort: sort.clone(),
            })
            .unwrap();
        store
            .update(&mut vfs, guid, |v| {
                v.databases.get_mut(&oid).unwrap().sorts.clear();
                Ok(())
            })
            .unwrap();
        let saved = store.capture_checkpoint(&mut vfs).unwrap();
        let mut restored = Store::default();
        saved.restore(&mut restored, &mut vfs).unwrap();
        assert_eq!(restored.cursors[&handle].sort, sort);
    }

    #[test]
    fn copied_volumes_reopen_independently_and_cannot_replace_the_system_store() {
        let mut vfs = Vfs::new();
        vfs.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
        let mut store = Store::default();
        let original = store.mount(&mut vfs, r"\a.vol", 1).unwrap();
        let bytes = read_file(&mut vfs, r"\a.vol").unwrap();
        vfs.write_file_atomic(r"\b.vol", &bytes, true).unwrap();
        let copy = store.mount(&mut vfs, r"\b.vol", 3).unwrap();
        assert_ne!(original, copy);
        assert_eq!(store.snapshot(&mut vfs, copy).unwrap().guid, copy);
        assert_eq!(decode(&bytes, [0; 16]).unwrap_err(), 13);
    }

    #[test]
    fn alias_mounts_share_guid_and_never_truncate_an_invalid_volume_on_open() {
        let mut v = Vfs::new();
        v.attach_ram(Some(crate::memory_division::MemoryDivision::default()));
        let mut store = Store::default();
        let guid = store.mount(&mut v, "\\test.vol", 1).unwrap();
        assert_eq!(
            store.mount(&mut v, "\\folder\\..\\TEST.vol", 3).unwrap(),
            guid
        );
        assert_eq!(store.mounts[&guid].references, 2);
        store.unmount(guid).unwrap();
        store.unmount(guid).unwrap();
        v.write_file_atomic("\\test.vol", b"malformed", false)
            .unwrap();
        assert_eq!(store.mount(&mut v, "\\test.vol", 3), Err(13));
        assert_eq!(v.read_file_bytes("\\test.vol", 32).unwrap(), b"malformed");
    }
}
