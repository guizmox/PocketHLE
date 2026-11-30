//! Device clipboard contents have no pointers into another CPU's address space.
use std::collections::BTreeMap;
use std::sync::Arc;

pub const MAX_BYTES: usize = 32 * 1024 * 1024;
const NOT_OPEN: u32 = 1418;

#[derive(Debug, Clone)]
pub struct Data {
    pub format: u32,
    pub revision: u64,
    pub bytes: Arc<[u8]>,
}
#[derive(Debug, Default)]
pub struct SharedClipboard {
    opened: Option<(u32, usize, u32)>,
    owner: Option<(u32, u32)>,
    data: BTreeMap<u32, Data>,
    revision: u64,
    names: BTreeMap<String, u32>,
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SharedSnapshot {
    opened: Option<(u32, usize, u32)>,
    owner: Option<(u32, u32)>,
    data: BTreeMap<u32, (u64, Vec<u8>)>,
    revision: u64,
    names: BTreeMap<String, u32>,
}
impl SharedClipboard {
    fn require_open(&self, pid: u32, thread: usize) -> Result<(), u32> {
        if self.opened.is_some_and(|(p, t, _)| (p, t) == (pid, thread)) {
            Ok(())
        } else {
            Err(NOT_OPEN)
        }
    }
    pub fn is_open(&self) -> bool {
        self.opened.is_some()
    }
    pub fn open(&mut self, pid: u32, thread: usize, hwnd: u32) -> Result<(), u32> {
        if self.is_open() {
            return Err(5);
        }
        self.opened = Some((pid, thread, hwnd));
        Ok(())
    }
    pub fn close(&mut self, pid: u32, thread: usize) -> Result<(), u32> {
        self.require_open(pid, thread)?;
        self.opened = None;
        Ok(())
    }
    pub fn empty(&mut self, pid: u32, thread: usize) -> Result<(), u32> {
        self.require_open(pid, thread)?;
        self.owner = self.opened.map(|(p, _, hwnd)| (p, hwnd));
        self.data.clear();
        Ok(())
    }
    pub fn set(
        &mut self,
        pid: u32,
        thread: usize,
        format: u32,
        bytes: Vec<u8>,
    ) -> Result<u64, u32> {
        self.require_open(pid, thread)?;
        self.publish(format, bytes)
    }
    fn publish(&mut self, format: u32, bytes: Vec<u8>) -> Result<u64, u32> {
        if !(1..=0xffff).contains(&format) {
            return Err(87);
        }
        let total: usize = self
            .data
            .iter()
            .filter(|(f, _)| **f != format)
            .map(|(_, d)| d.bytes.len())
            .sum();
        if bytes.len() > MAX_BYTES.saturating_sub(total) {
            return Err(8);
        }
        let revision = self.revision.checked_add(1).ok_or(8u32)?;
        self.data.insert(
            format,
            Data {
                format,
                revision,
                bytes: bytes.into(),
            },
        );
        self.revision = revision;
        Ok(revision)
    }
    /// EDIT copy is one transaction; allocation/read failures happen before it.
    pub fn replace_text(&mut self, pid: u32, hwnd: u32, bytes: Vec<u8>) -> Result<u64, u32> {
        if self.is_open() {
            return Err(5);
        }
        if bytes.len() > MAX_BYTES {
            return Err(8);
        }
        let revision = self.revision.checked_add(1).ok_or(8u32)?;
        let data = Data {
            format: 13,
            revision,
            bytes: bytes.into(),
        };
        self.data.clear();
        self.data.insert(13, data);
        self.owner = Some((pid, hwnd));
        self.revision = revision;
        Ok(revision)
    }
    fn resolve(&self, format: u32) -> Option<&Data> {
        self.data.get(&format).or_else(|| match format {
            1 => self.data.get(&13),
            13 => self.data.get(&1),
            _ => None,
        })
    }
    pub fn peek(&self, format: u32) -> Option<Data> {
        self.resolve(format).cloned()
    }
    pub fn get(&self, pid: u32, thread: usize, format: u32) -> Result<Option<Data>, u32> {
        self.require_open(pid, thread)?;
        Ok(self.peek(format))
    }
    pub fn next(&self, pid: u32, thread: usize, previous: u32) -> Result<u32, u32> {
        self.require_open(pid, thread)?;
        if previous != 0 && !self.data.contains_key(&previous) {
            return Err(87);
        }
        Ok(self
            .data
            .range((
                std::ops::Bound::Excluded(previous),
                std::ops::Bound::Unbounded,
            ))
            .next()
            .map_or(0, |(&format, _)| format))
    }
    pub fn count(&self) -> u32 {
        self.data.len() as u32
    }
    pub fn owner(&self) -> u32 {
        self.owner.map_or(0, |(_, hwnd)| hwnd)
    }
    pub fn validate_process_threads(
        &self,
        pid: u32,
        exists: impl Fn(usize) -> bool,
    ) -> Result<(), String> {
        if self.opened.is_some_and(|(p, t, _)| p == pid && !exists(t)) {
            return Err("checkpoint clipboard lock has no matching guest thread".into());
        }
        Ok(())
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn source_revision(&self, format: u32) -> Option<(u32, u64)> {
        self.resolve(format)
            .map(|data| (data.format, data.revision))
    }
    pub fn register(&mut self, name: &str) -> Result<u32, u32> {
        if name.is_empty() || name.contains('\0') || name.encode_utf16().count() > 255 {
            return Err(87);
        }
        let name = name.to_lowercase();
        if name.encode_utf16().count() > 255 {
            return Err(87);
        }
        if let Some(&format) = self.names.get(&name) {
            return Ok(format);
        }
        let format = 0xc000 + u32::try_from(self.names.len()).map_err(|_| 8u32)?;
        if format > 0xffff {
            return Err(8);
        }
        self.names.insert(name, format);
        Ok(format)
    }
    pub fn release(&mut self, pid: u32, thread: Option<usize>) {
        if self
            .opened
            .is_some_and(|(p, t, _)| p == pid && thread.is_none_or(|x| x == t))
        {
            self.opened = None;
        }
        if thread.is_none() && self.owner.is_some_and(|(p, _)| p == pid) {
            self.owner = None;
        }
    }
    pub fn release_window(&mut self, pid: u32, hwnd: u32) {
        if let Some((process, _, window)) = &mut self.opened {
            if *process == pid && *window == hwnd {
                *window = 0;
            }
        }
        if self.owner == Some((pid, hwnd)) {
            self.owner = None;
        }
    }
    pub fn reap_threads(&mut self, pid: u32, finished: impl Fn(usize) -> bool) {
        if self.opened.is_some_and(|(p, t, _)| p == pid && finished(t)) {
            self.opened = None;
        }
    }
    pub fn capture(&self) -> SharedSnapshot {
        SharedSnapshot {
            opened: self.opened,
            owner: self.owner,
            revision: self.revision,
            names: self.names.clone(),
            data: self
                .data
                .iter()
                .map(|(&f, d)| (f, (d.revision, d.bytes.to_vec())))
                .collect(),
        }
    }
}
impl SharedSnapshot {
    pub fn restore(
        self,
        live_thread: impl Fn(u32, usize) -> bool,
        live_process: impl Fn(u32) -> bool,
    ) -> Result<SharedClipboard, String> {
        if self.opened.is_some_and(|(p, t, _)| !live_thread(p, t))
            || self.owner.is_some_and(|(p, _)| !live_process(p))
            || self.names.len() > 0x4000
            || self.data.len() > 0xffff
        {
            return Err("invalid saved clipboard ownership".into());
        }
        let mut ids = std::collections::HashSet::new();
        for (name, &id) in &self.names {
            if name.is_empty()
                || name.contains('\0')
                || name.encode_utf16().count() > 255
                || *name != name.to_lowercase()
                || !(0xc000..=0xffff).contains(&id)
                || !ids.insert(id)
            {
                return Err("invalid saved clipboard format registry".into());
            }
        }
        for id in 0xc000..0xc000 + self.names.len() as u32 {
            if !ids.contains(&id) {
                return Err("invalid saved clipboard format sequence".into());
            }
        }
        let mut total = 0usize;
        let mut revisions = std::collections::HashSet::new();
        for (&format, (revision, bytes)) in &self.data {
            total = total
                .checked_add(bytes.len())
                .ok_or("clipboard byte count overflow")?;
            if !(1..=0xffff).contains(&format)
                || *revision == 0
                || *revision > self.revision
                || !revisions.insert(*revision)
                || total > MAX_BYTES
            {
                return Err("invalid saved clipboard contents".into());
            }
        }
        Ok(SharedClipboard {
            opened: self.opened,
            owner: self.owner,
            names: self.names,
            revision: self.revision,
            data: self
                .data
                .into_iter()
                .map(|(format, (revision, bytes))| {
                    (
                        format,
                        Data {
                            format,
                            revision,
                            bytes: bytes.into(),
                        },
                    )
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_lock_lifecycle_and_contents_outlive_the_writer() {
        let mut service = SharedClipboard::default();
        assert_eq!(service.get(1, 0, 13).unwrap_err(), NOT_OPEN);
        service.open(1, 0, 100).unwrap();
        assert_eq!(service.open(1, 0, 100), Err(5));
        assert_eq!(service.open(2, 0, 200), Err(5));
        assert_eq!(service.close(1, 1), Err(NOT_OPEN));
        service.empty(1, 0).unwrap();
        service.set(1, 0, 13, vec![65, 0, 0, 0]).unwrap();
        assert_eq!(service.owner(), 100);
        service.release_window(2, 100);
        assert_eq!(service.owner(), 100);
        service.release_window(1, 100);
        assert_eq!(service.owner(), 0);
        service.release(1, None);
        service.open(2, 0, 200).unwrap();
        assert_eq!(
            service.get(2, 0, 1).unwrap().unwrap().bytes.as_ref(),
            [65, 0, 0, 0]
        );
        service.reap_threads(1, |_| true);
        assert!(service.is_open());
        service.reap_threads(2, |_| true);
        assert!(!service.is_open());
    }

    #[test]
    fn snapshots_preserve_the_registry_revisions_and_owner_but_reject_dangling_owners() {
        let mut service = SharedClipboard::default();
        let format = service.register("Pocket data").unwrap();
        assert_eq!(format, service.register("POCKET DATA").unwrap());
        service.open(2, 3, 42).unwrap();
        service.empty(2, 3).unwrap();
        service.set(2, 3, format, vec![1, 2, 3]).unwrap();
        let saved = service.capture();
        assert!(saved.clone().restore(|_, _| false, |_| true).is_err());
        assert!(saved.clone().restore(|_, _| true, |_| false).is_err());
        let mut restored = saved
            .clone()
            .restore(|p, t| (p, t) == (2, 3), |p| p == 2)
            .unwrap();
        assert_eq!(restored.register("pocket data").unwrap(), format);
        assert_eq!(restored.register("other").unwrap(), format + 1);
        assert_eq!(
            restored.get(2, 3, format).unwrap().unwrap().bytes.as_ref(),
            [1, 2, 3]
        );
        assert_eq!(restored.next(2, 3, 0).unwrap(), format);
        assert_eq!(restored.next(2, 3, format).unwrap(), 0);
        assert_eq!(restored.next(2, 3, 42), Err(87));
        assert_eq!(restored.owner(), 42);
        let mut corrupt = saved.clone();
        corrupt.revision = 0;
        assert!(corrupt.restore(|_, _| true, |_| true).is_err());
        let mut corrupt = saved;
        corrupt.names.insert("duplicate".into(), format);
        assert!(corrupt.restore(|_, _| true, |_| true).is_err());
    }

    #[test]
    fn failed_publications_are_atomic_and_aggregate_capacity_is_bounded() {
        let mut service = SharedClipboard::default();
        service.open(1, 0, 0).unwrap();
        service.set(1, 0, 13, vec![1; MAX_BYTES]).unwrap();
        assert_eq!(service.set(1, 0, 99, vec![2]), Err(8));
        assert_eq!(service.count(), 1);
        assert_eq!(service.set(1, 0, 0, vec![]), Err(87));
        service.revision = u64::MAX;
        assert_eq!(service.set(1, 0, 13, vec![3]), Err(8));
        service.close(1, 0).unwrap();
        assert_eq!(service.replace_text(1, 0, vec![4]), Err(8));
        assert_eq!(service.peek(13).unwrap().bytes.len(), MAX_BYTES);
        assert_eq!(service.register(""), Err(87));
        assert_eq!(service.register("a\0b"), Err(87));
        assert_eq!(service.register(&"a".repeat(256)), Err(87));
    }
}
