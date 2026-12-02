//! Process-owned Automation error objects and per-thread transferred references.
use crate::{Heap, HeapSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Error {
    pub reader: u32,
    pub refs: u32,
    pub guid: [u8; 16],
    pub source: String,
    pub description: String,
    pub help_file: String,
    pub help_context: u32,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct State {
    pub objects: BTreeMap<u32, Error>,
    pub slots: BTreeMap<usize, u32>,
}
impl State {
    pub fn id(&self, pointer: u32) -> Option<u32> {
        if self.objects.contains_key(&pointer) {
            Some(pointer)
        } else {
            self.objects
                .iter()
                .find_map(|(&p, e)| (e.reader == pointer).then_some(p))
        }
    }
    pub fn owns(&self, p: u32) -> bool {
        self.id(p).is_some()
    }
    pub fn release(&mut self, heap: &mut Heap, p: u32) -> Option<u32> {
        let id = self.id(p)?;
        let e = self.objects.get_mut(&id)?;
        e.refs = e.refs.saturating_sub(1);
        let count = e.refs;
        if count == 0 {
            let e = self.objects.remove(&id).unwrap();
            heap.free(e.reader);
            heap.free(id);
        }
        Some(count)
    }
    pub fn retire_threads(&mut self, heap: &mut Heap, finished: impl Fn(usize) -> bool) {
        let dead: Vec<_> = self
            .slots
            .keys()
            .copied()
            .filter(|t| finished(*t))
            .collect();
        for t in dead {
            if let Some(p) = self.slots.remove(&t) {
                self.release(heap, p);
            }
        }
    }
    pub fn validate(
        &self,
        heap: &HeapSnapshot,
        thread: impl Fn(usize) -> bool,
        other: impl Fn(u32) -> bool,
    ) -> Result<(), String> {
        let bad = || "invalid saved COM error owner".to_owned();
        if self.objects.len() > 4096 || self.slots.len() > 4096 {
            return Err(bad());
        }
        let mut blocks = HashSet::new();
        let mut bytes = 0usize;
        for (&p, e) in &self.objects {
            bytes = bytes
                .saturating_add(e.source.len())
                .saturating_add(e.description.len())
                .saturating_add(e.help_file.len());
            if e.refs == 0
                || [&e.source, &e.description, &e.help_file]
                    .iter()
                    .any(|s| s.encode_utf16().count() > 32768)
                || bytes > 16 * 1024 * 1024
            {
                return Err(bad());
            }
            for block in [p, e.reader] {
                if !blocks.insert(block) || !heap.has_allocation_at_least(block, 36) || other(block)
                {
                    return Err(bad());
                }
            }
            if self
                .slots
                .values()
                .filter(|&&slot| slot == p || slot == e.reader)
                .count()
                > e.refs as usize
            {
                return Err(bad());
            }
        }
        if self.slots.iter().any(|(&t, &p)| !thread(t) || p == 0) {
            return Err(bad());
        }
        Ok(())
    }
}
