//! Property page descriptors own guest copies; sheet windows borrow their pages.
//! Pixel buffers, dialog controls and callback stacks stay in their usual owners.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
pub const MAX_PAGES: usize = 64;
pub const MAX_SHEETS: usize = 32;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    pub bytes: u32,
    pub instance: u32,
    pub template: u32,
    pub flags: u32,
    pub procedure: u32,
    pub callback: u32,
    pub reference: u32,
    pub title: String,
    pub sheet: Option<u32>,
    pub hwnd: u32,
    pub dirty: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sheet {
    pub storage: u32,
    pub bytes: u32,
    pub thread: usize,
    pub hwnd: u32,
    pub parent: u32,
    pub flags: u32,
    pub pages: Vec<u32>,
    pub selected: usize,
    pub tab: u32,
    pub callback: u32,
    pub caption: String,
    pub result: Option<u32>,
    pub wizard_buttons: u32,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub pages: BTreeMap<u32, Page>,
    pub sheets: BTreeMap<u32, Sheet>,
}
impl State {
    pub fn window(&self, hwnd: u32) -> Option<u32> {
        self.sheets
            .iter()
            .find_map(|(&k, s)| (s.hwnd == hwnd && hwnd != 0).then_some(k))
    }
    pub fn validate(
        &self,
        heap: &crate::HeapSnapshot,
        live: impl Fn(u32) -> bool,
        thread: impl Fn(usize) -> bool,
    ) -> Result<(), String> {
        if self.pages.len() > MAX_PAGES * MAX_SHEETS || self.sheets.len() > MAX_SHEETS {
            return Err("checkpoint property sheet quota".into());
        }
        let mut owned = BTreeSet::new();
        for (&key, s) in &self.sheets {
            if key != s.storage
                || !owned.insert(key)
                || !heap.has_allocation_at_least(key, s.bytes)
                || s.bytes < 18
                || s.bytes > 65536
                || !thread(s.thread)
                || (s.hwnd != 0 && !live(s.hwnd))
                || s.pages.is_empty()
                || s.pages.len() > MAX_PAGES
                || s.selected >= s.pages.len()
                || s.caption.encode_utf16().count() > 4096
            {
                return Err("invalid checkpoint property sheet".into());
            }
            let mut ids = BTreeSet::new();
            for id in &s.pages {
                if !ids.insert(*id)
                    || self
                        .pages
                        .get(id)
                        .map_or(s.result.is_none(), |p| p.sheet != Some(key))
                {
                    return Err("invalid checkpoint property page owner".into());
                }
            }
        }
        for (&key, p) in &self.pages {
            if !owned.insert(key)
                || p.bytes < 40
                || p.bytes > 24576
                || !heap.has_allocation_at_least(key, p.bytes)
                || p.title.encode_utf16().count() > 4096
                || p.procedure == 0
                || p.hwnd != 0 && !live(p.hwnd)
                || p.sheet
                    .is_some_and(|s| self.sheets.get(&s).is_none_or(|s| !s.pages.contains(&key)))
            {
                return Err("invalid checkpoint property page".into());
            }
        }
        Ok(())
    }
    /// Forced GUI-thread teardown cannot invoke application procedures. All
    /// owned storage still ends here; ordinary destruction sends page callbacks.
    pub fn discard_window(&mut self, heap: &mut crate::Heap, hwnd: u32) {
        let Some(token) = self.window(hwnd) else {
            return;
        };
        if self
            .sheets
            .get(&token)
            .is_some_and(|s| s.flags & 0x400 == 0 && s.result.is_some())
        {
            self.sheets.get_mut(&token).unwrap().hwnd = 0;
        } else {
            self.discard(heap, token);
        }
    }
    pub fn discard(&mut self, heap: &mut crate::Heap, token: u32) {
        if let Some(s) = self.sheets.remove(&token) {
            for id in s.pages {
                if self.pages.remove(&id).is_some() {
                    heap.free(id);
                }
            }
            heap.free(s.storage);
        }
    }
}
