//! CPU-local global-memory handles for the device-wide guest clipboard.
use std::collections::{BTreeMap, HashSet};

mod shared;
pub use shared::{Data, SharedClipboard, SharedSnapshot, MAX_BYTES};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub source: u32,
    pub revision: u64,
    pub pointer: u32,
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Clipboard {
    pub entries: BTreeMap<u32, Entry>,
}
impl Clipboard {
    pub fn owns(&self, pointer: u32) -> bool {
        self.entries.values().any(|entry| entry.pointer == pointer)
    }

    pub fn validate(&self, heap: &crate::HeapSnapshot) -> Result<(), String> {
        self.validate_with(|pointer| heap.owns_global_block(pointer))
    }
    pub fn validate_live(&self, heap: &crate::Heap) -> Result<(), String> {
        self.validate_with(|pointer| heap.owns_global_block(pointer))
    }
    fn validate_with(&self, owns: impl Fn(u32) -> bool) -> Result<(), String> {
        let mut pointers = HashSet::new();
        for (&format, entry) in &self.entries {
            if !(1..=0xffff).contains(&format)
                || entry.revision == 0
                || (entry.source != format && !matches!((format, entry.source), (1, 13) | (13, 1)))
                || !pointers.insert(entry.pointer)
                || !owns(entry.pointer)
            {
                return Err("checkpoint clipboard has an invalid global-memory owner".into());
            }
        }
        Ok(())
    }
    pub fn validate_revision(&self, revision: u64) -> Result<(), String> {
        if self.entries.values().any(|entry| entry.revision > revision) {
            return Err("checkpoint clipboard cache is newer than its device".into());
        }
        Ok(())
    }
}

/// Shared bytes appear here only for a standalone process. A coordinated device
/// archives them once in its device domain, never once for every reader CPU.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub client: Clipboard,
    pub shared: Option<SharedSnapshot>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            client: Clipboard::default(),
            shared: Some(SharedSnapshot::default()),
        }
    }
}
