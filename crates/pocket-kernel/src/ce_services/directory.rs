//! Directory change handles are manual-reset events shared by the device.
//! Keep the queue and event transition under the same service lock.
use super::FileChange;
use crate::KernelState;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

const DETAILS: u32 = 0x8000_0000;
const MAX_RECORDS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Watch {
    owner: u32,
    directory: String,
    subtree: bool,
    filter: u32,
    records: VecDeque<(u32, String)>,
    overflow: bool,
}

impl Watch {
    pub(super) fn owner(&self) -> u32 {
        self.owner
    }
    pub(super) fn valid(&self) -> bool {
        self.owner != 0
            && self.directory.starts_with('\\')
            && self.directory.ends_with('\\')
            && self.directory.encode_utf16().count() <= 261
            && self.records.len() <= MAX_RECORDS
            && self.records.iter().all(|(action, s)| {
                (1..=5).contains(action) && !s.is_empty() && s.encode_utf16().count() <= 1024
            })
    }
    fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        let prefix = path.get(..self.directory.len())?;
        let name = &path[prefix.len()..];
        (prefix.eq_ignore_ascii_case(&self.directory)
            && !name.is_empty()
            && (self.subtree || !name.contains('\\')))
        .then_some(name)
    }
    fn push(&mut self, action: u32, name: &str) {
        if self.filter & DETAILS == 0 || self.overflow {
            return;
        }
        if self.records.len() == MAX_RECORDS || name.encode_utf16().count() > 1024 {
            self.records.clear();
            self.overflow = true;
        } else {
            self.records.push_back((action, name.into()));
        }
    }
    fn notify(&mut self, change: &FileChange) -> bool {
        let mask = match change.event {
            1 | 2 | 4 => 1,
            8 | 16 | 0x20000 => 2,
            0x800 => 4,
            0x2000 => 8 | 16,
            _ => return false,
        };
        if self.filter & mask == 0 {
            return false;
        }
        let old = self.relative(&change.path);
        let new = change
            .destination
            .as_deref()
            .and_then(|path| self.relative(path));
        match (old, new) {
            (Some(a), Some(b)) => {
                self.push(4, a);
                self.push(5, b);
            }
            (None, Some(b)) => self.push(1, b),
            (Some(a), None) => self.push(
                match change.event {
                    2 | 8 => 1,
                    0x800 | 0x2000 => 3,
                    _ => 2,
                },
                a,
            ),
            _ => return false,
        }
        true
    }
    fn size(name: &str) -> u32 {
        // CE shell consumers also read the relative name as a wide string.
        // Leave a zero WCHAR in the padding, outside FileNameLength.
        (14 + 2 * name.encode_utf16().count() as u32).next_multiple_of(4)
    }
    fn read(&mut self, capacity: u32) -> (Vec<u8>, u32) {
        let mut available = self.records.iter().map(|(_, n)| Self::size(n)).sum::<u32>();
        let mut data = Vec::new();
        let mut last = None;
        while let Some((action, name)) = self.records.front() {
            let size = Self::size(name);
            // The old-name record points to its new-name partner in this buffer.
            let required = if *action == 4 {
                size + self.records.get(1).map_or(0, |(_, n)| Self::size(n))
            } else {
                size
            };
            if required > capacity - data.len() as u32 {
                break;
            }
            last = Some(data.len());
            data.extend(size.to_le_bytes());
            data.extend(action.to_le_bytes());
            data.extend((2 * name.encode_utf16().count() as u32).to_le_bytes());
            data.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
            data.extend([0, 0]);
            data.resize(data.len().next_multiple_of(4), 0);
            available -= size;
            self.records.pop_front();
        }
        if let Some(i) = last {
            data[i..i + 4].fill(0);
        }
        (data, available)
    }
}

impl KernelState {
    pub fn watch_directory(
        &self,
        key: u32,
        path: &str,
        subtree: bool,
        filter: u32,
    ) -> Result<(), u32> {
        let mut directory = self.vfs.full_guest_path(path);
        if !directory.ends_with('\\') {
            directory.push('\\');
        }
        let owner = self.object_handles.process_id();
        self.object_handles.services.with(|s| {
            let watches = &mut s.legacy_notifications.watches;
            if watches.len() >= 1024 {
                return Err(8);
            }
            watches.insert(
                key,
                Watch {
                    owner,
                    directory,
                    subtree,
                    filter,
                    records: VecDeque::new(),
                    overflow: false,
                },
            );
            Ok(())
        })
    }

    pub fn remove_directory_watch(&self, key: u32) {
        if !self.object_handles.services.has_directory_watches() {
            return;
        }
        if let Err(e) = self.object_handles.services.with(|s| {
            s.legacy_notifications.watches.remove(&key);
            Ok(())
        }) {
            log::error!("Failed to release directory watch: {e}");
        }
    }

    pub fn notify_directories(&self, change: &FileChange) -> Result<(), u32> {
        self.object_handles.services.with(|s| {
            for (key, watch) in &mut s.legacy_notifications.watches {
                if watch.notify(change) {
                    if let Some(mut event) = self.events.get_mut(key) {
                        event.signalled = true;
                    }
                }
            }
            Ok(())
        })
    }

    pub fn read_directory_changes(&self, key: u32, capacity: u32) -> Result<(Vec<u8>, u32), u32> {
        self.object_handles.services.with(|s| {
            let watch = s.legacy_notifications.watches.get_mut(&key).ok_or(6u32)?;
            if watch.filter & DETAILS == 0 {
                return Err(87);
            }
            let mut event = self.events.get_mut(&key).ok_or(6u32)?;
            if std::mem::take(&mut watch.overflow) {
                event.signalled = false;
                return Err(1022); // ERROR_NOTIFY_ENUM_DIR
            }
            let (data, available) = watch.read(capacity);
            event.signalled = available != 0;
            Ok((data, available))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn watch(subtree: bool) -> Watch {
        Watch {
            owner: 1,
            directory: "\\Docs\\".into(),
            subtree,
            filter: DETAILS | 1,
            records: VecDeque::new(),
            overflow: false,
        }
    }
    fn change(event: u32, path: &str, destination: Option<&str>) -> FileChange {
        FileChange {
            event,
            path: path.into(),
            destination: destination.map(str::to_owned),
        }
    }

    #[test]
    fn watches_match_directory_boundaries_and_relative_names() {
        let mut direct = watch(false);
        let mut tree = watch(true);
        assert!(!tree.notify(&change(2, r"\Docs2\foo", None)));
        assert!(!tree.notify(&change(8, r"\Docs\sub", None)));
        let item = change(2, r"\docs\sub\a", None);
        assert!(!direct.notify(&item));
        assert!(tree.notify(&item));
        assert_eq!(tree.records[0], (1, r"sub\a".into()));
        let moved = change(1, r"\Docs\sub\a", Some(r"\Docs\éé"));
        assert!(direct.notify(&moved));
        assert_eq!(direct.records[0], (1, "éé".into()));
        let (data, left) = direct.read(20);
        assert_eq!(left, 0);
        assert_eq!(&data[8..], &[4, 0, 0, 0, 0xe9, 0, 0xe9, 0, 0, 0, 0, 0]);
        assert!(direct.notify(&change(1, r"\Docs\a", Some(r"\Temp\a"))));
        assert_eq!(direct.records[0], (2, "a".into()));
    }

    #[test]
    fn overflow_requires_enumeration_and_basic_watches_do_not_buffer() {
        let mut detailed = watch(true);
        let mut basic = watch(false);
        basic.filter = 1;
        let item = change(2, r"\Docs\a", None);
        for _ in 0..=MAX_RECORDS {
            assert!(detailed.notify(&item));
            assert!(basic.notify(&item));
        }
        assert!(detailed.overflow && detailed.records.is_empty());
        assert!(!basic.overflow && basic.records.is_empty());
    }
}
