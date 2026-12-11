//! Process-owned window properties and deferred geometry continuations.
//! Property values are borrowed guest values; HDWP blocks are system-owned.
use crate::{Heap, HeapSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

// Window-extra keys shared by shell-bar construction and kernel retirement.
pub const SHELL_BAR_OWNED_ROOT: i32 = -1510;
pub const SHELL_BAR_OWNED_DISPLAY: i32 = -1511;
pub const SHELL_BAR_SOURCE_ROOT: i32 = -1512;
pub const MAX_BATCHES: usize = 128;
pub const MAX_POSITIONS: usize = 4096;
pub const MAX_PROPERTIES: usize = 16384;
pub const POSITION_BYTES: u32 = 28;
pub fn supported_position_flags(flags: u32) -> bool {
    flags & !0x27ff == 0 && flags & 0xc0 != 0xc0
}
pub const MAX_WINDOW_REGION_RECTS: usize = 4096;
pub const MAX_WINDOW_REGION_TOTAL_RECTS: usize = 65536;

pub type WindowRegions = BTreeMap<u32, Vec<[i32; 4]>>;

pub fn clipped_region(
    region: &[[i32; 4]],
    origin: (i32, i32),
    clip: [i32; 4],
) -> impl Iterator<Item = [i32; 4]> + '_ {
    region.iter().filter_map(move |rect| {
        let edges = [
            origin.0.saturating_add(rect[0]).max(clip[0]),
            origin.1.saturating_add(rect[1]).max(clip[1]),
            origin.0.saturating_add(rect[2]).min(clip[2]),
            origin.1.saturating_add(rect[3]).min(clip[3]),
        ];
        (edges[0] < edges[2] && edges[1] < edges[3]).then_some(edges)
    })
}

pub fn validate_regions(
    regions: &WindowRegions,
    window: impl Fn(u32) -> bool,
) -> Result<(), String> {
    if regions.len() > MAX_PROPERTIES
        || regions.values().map(Vec::len).sum::<usize>() > MAX_WINDOW_REGION_TOTAL_RECTS
        || regions.iter().any(|(&hwnd, rects)| {
            !window(hwnd)
                || rects.len() > MAX_WINDOW_REGION_RECTS
                || rects.iter().any(|r| r[0] >= r[2] || r[1] >= r[3])
        })
    {
        return Err("invalid checkpoint window regions".into());
    }
    Ok(())
}

impl crate::KernelState {
    pub fn window_region_contains(&self, hwnd: u32, x: i32, y: i32) -> bool {
        let mut current = hwnd;
        for _ in 0..64 {
            if let Some(region) = self.window_aux.regions.get(&current) {
                let Some(rect) = self
                    .controls
                    .screen_rect(current)
                    .or_else(|| self.native_window_screen_rect(current))
                else {
                    return false;
                };
                if !region.iter().any(|&r| {
                    crate::windowing::contains(
                        r,
                        x.saturating_sub(rect.0),
                        y.saturating_sub(rect.1),
                    )
                }) {
                    return false;
                }
            }
            let child = self.controls.get(current).is_some()
                || self
                    .window_styles
                    .get(&current)
                    .is_some_and(|s| s.0 & 0x40000000 != 0);
            let Some(parent) = child
                .then(|| {
                    self.window_parents
                        .get(&current)
                        .copied()
                        .or_else(|| self.controls.get(current).map(|c| c.parent))
                        .filter(|&p| p != 0)
                })
                .flatten()
            else {
                return true;
            };
            current = parent;
        }
        false
    }
}

pub const MOD_KEYUP: u16 = 0x1000;
pub const MOD_NOREPEAT: u16 = 0x4000;
pub const HOTKEY_MODIFIERS: u16 = 0x000f | MOD_KEYUP | MOD_NOREPEAT;
pub const MAX_HOTKEYS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HotKey {
    pub window: u32,
    pub thread: usize,
    pub id: u32,
    pub modifiers: u16,
    pub key: u16,
}

impl HotKey {
    pub fn chord(self) -> (u16, u16) {
        (self.key, self.modifiers & 0x000f)
    }

    pub fn matches(self, vk: u16, modifiers: u16, down: bool) -> bool {
        self.chord() == (vk, modifiers) && (down || self.modifiers & MOD_KEYUP != 0)
    }

    pub fn message(self, down: bool) -> (u32, u32, u32, u32) {
        let modifiers = self.chord().1 | if down { 0 } else { MOD_KEYUP };
        (
            self.window,
            0x0312,
            self.id,
            u32::from(self.key) << 16 | u32::from(modifiers),
        )
    }
}

pub fn key_modifiers(pressed: impl Fn(u16) -> bool) -> u16 {
    [
        (1, &[0x12, 0xa4, 0xa5][..]),
        (2, &[0x11, 0xa2, 0xa3]),
        (4, &[0x10, 0xa0, 0xa1]),
        (8, &[0x5b, 0x5c]),
    ]
    .into_iter()
    .filter(|(_, keys)| keys.iter().copied().any(&pressed))
    .fold(0, |flags, (flag, _)| flags | flag)
}

pub fn validate_hotkeys(
    hotkeys: &[HotKey],
    window_thread: impl Fn(u32) -> Option<usize>,
    thread: impl Fn(usize) -> bool,
) -> Result<(), String> {
    let mut chords = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    if hotkeys.len() > MAX_HOTKEYS
        || hotkeys.iter().any(|key| {
            key.key == 0
                || key.key > 255
                || key.modifiers & !HOTKEY_MODIFIERS != 0
                || !thread(key.thread)
                || (key.window != 0 && window_thread(key.window) != Some(key.thread))
                // Earlier snapshots may contain both registrations for a chord.
                || !chords.insert((key.key, key.modifiers & !MOD_NOREPEAT))
                || !ids.insert((key.window, key.thread, key.id))
        })
    {
        return Err("invalid checkpoint hotkey registrations".into());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PropertyName {
    Atom(u16),
    Text(Vec<u16>),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowBatch {
    pub thread: usize,
    pub parent: Option<u32>,
    pub positions: Vec<[u32; 7]>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowChange {
    pub values: [u32; 7],
    pub old_client: Option<(i32, i32)>,
    pub size_sent: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeferFrame {
    pub handle: u32,
    pub thread: usize,
    pub thunk: u32,
    pub sp: u32,
    pub pending: VecDeque<WindowChange>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WindowAux {
    #[serde(skip)]
    pub desktop_input: Option<(u32, crate::keyboard_hook::DesktopInput)>,
    #[serde(skip)]
    pub keyboard_hook: Option<crate::keyboard_hook::Registration>,
    #[serde(skip)]
    pub keyboard_callback: Option<crate::keyboard_hook::Callback>,
    #[serde(skip)]
    pub regions: WindowRegions,
    #[serde(skip)]
    pub hotkeys: Vec<HotKey>,
    /// Held chords are tied to the live input stream, which snapshots reset.
    #[serde(skip)]
    pub held_hotkeys: BTreeMap<u16, HotKey>,
    #[serde(skip)]
    pub carets: crate::caret::Carets,
    #[serde(skip)]
    pub classic: crate::windowing::ClassicWindows,
    #[serde(skip)]
    pub dialog_units: BTreeMap<u32, [i32; 2]>,
    pub properties: BTreeMap<u32, BTreeMap<PropertyName, u32>>,
    pub batches: BTreeMap<u32, WindowBatch>,
    pub frames: Vec<DeferFrame>,
}
impl WindowAux {
    pub fn snapshot(&self) -> Self {
        Self {
            properties: self.properties.clone(),
            batches: self.batches.clone(),
            frames: self.frames.clone(),
            ..Self::default()
        }
    }

    pub fn owns(&self, pointer: u32) -> bool {
        self.batches.contains_key(&pointer) || self.frames.iter().any(|f| f.handle == pointer)
    }
    pub fn retire_frames(&mut self, heap: &mut Heap, keep: impl Fn(&DeferFrame) -> bool) {
        self.frames.retain(|frame| {
            if keep(frame) {
                true
            } else {
                heap.free(frame.handle);
                false
            }
        });
    }
    pub fn retire_threads(&mut self, heap: &mut Heap, finished: impl Fn(usize) -> bool) {
        self.carets.threads.retain(|thread, _| !finished(*thread));
        if self.keyboard_hook.is_some_and(|hook| finished(hook.thread)) {
            self.keyboard_hook = None;
            if let Some((pid, keyboard)) = &self.desktop_input {
                keyboard.remove(*pid);
            }
        }
        if self
            .keyboard_callback
            .as_ref()
            .is_some_and(|frame| finished(frame.thread))
        {
            let frame = self.keyboard_callback.take().unwrap();
            heap.free(frame.parameter);
        }
        self.hotkeys.retain(|key| !finished(key.thread));
        self.held_hotkeys.retain(|_, key| !finished(key.thread));
        self.batches.retain(|handle, batch| {
            if finished(batch.thread) {
                heap.free(*handle);
                false
            } else {
                true
            }
        });
        self.retire_frames(heap, |frame| !finished(frame.thread));
    }
    pub fn discard_window(&mut self, heap: &mut Heap, hwnd: u32) {
        self.carets.threads.retain(|_, c| c.hwnd != hwnd);
        self.properties.remove(&hwnd);
        self.regions.remove(&hwnd);
        self.hotkeys.retain(|key| key.window != hwnd);
        self.held_hotkeys.retain(|_, key| key.window != hwnd);
        self.dialog_units.remove(&hwnd);
        self.batches.retain(|handle, batch| {
            if batch.parent == Some(hwnd)
                || batch
                    .positions
                    .iter()
                    .any(|v| v[0] == hwnd || (v[6] & 4 == 0 && v[1] == hwnd))
            {
                heap.free(*handle);
                false
            } else {
                true
            }
        });
        // A callback may destroy its own window. Its borrowed WINDOWPOS remains
        // allocated until the ordinary callback return or nonlocal unwind.
    }
    pub fn validate(
        &self,
        heap: &HeapSnapshot,
        window: impl Fn(u32) -> Option<(usize, u32)>,
        thread: impl Fn(usize) -> bool,
        continuation: impl Fn(usize, u32, u32) -> bool,
    ) -> Result<(), String> {
        if self.properties.len() > 4096
            || self.properties.values().map(|p| p.len()).sum::<usize>() > MAX_PROPERTIES
            || self.batches.len() + self.frames.len() > MAX_BATCHES
        {
            return Err("checkpoint window auxiliary state exceeds its limit".into());
        }
        for (&hwnd, names) in &self.properties {
            if window(hwnd).is_none()
                || names.len() > 256
                || names.keys().any(|name| match name {
                    PropertyName::Atom(atom) => *atom == 0,
                    PropertyName::Text(text) => text.len() > 255 || text.contains(&0),
                })
            {
                return Err("invalid checkpoint window property owner or name".into());
            }
        }
        let mut owners = std::collections::HashSet::new();
        let mut own =
            |pointer| heap.has_allocation(pointer, POSITION_BYTES) && owners.insert(pointer);
        for (&handle, batch) in &self.batches {
            let mut windows = std::collections::HashSet::new();
            if !own(handle)
                || !thread(batch.thread)
                || batch.positions.len() > MAX_POSITIONS
                || (batch.positions.is_empty() != batch.parent.is_none())
                || batch.positions.iter().any(|v| {
                    !supported_position_flags(v[6])
                        || window(v[0]) != Some((batch.thread, batch.parent.unwrap_or(0)))
                        || (v[6] & 4 == 0
                            && !matches!(v[1], 0 | 1 | 0xffff_ffff | 0xffff_fffe)
                            && window(v[1]).is_none_or(|(_, parent)| Some(parent) != batch.parent))
                        || !windows.insert(v[0])
                })
            {
                return Err("invalid checkpoint deferred window batch".into());
            }
        }
        let mut keys = std::collections::HashSet::new();
        for frame in &self.frames {
            let mut windows = std::collections::HashSet::new();
            if !own(frame.handle)
                || !thread(frame.thread)
                || frame.pending.len() > MAX_POSITIONS
                || frame.pending.iter().any(|c| {
                    c.values[0] == 0
                        || !supported_position_flags(c.values[6])
                        || !windows.insert(c.values[0])
                })
                || !keys.insert((frame.thread, frame.thunk, frame.sp))
                || !continuation(frame.thread, frame.thunk, frame.sp)
            {
                return Err("invalid checkpoint deferred window continuation".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_saved_owners_and_unpaired_continuations_are_rejected() {
        let mut heap = Heap::new(0x100000, 0x10000);
        let h = heap.alloc(POSITION_BYTES).unwrap();
        let mut aux = WindowAux::default();
        aux.batches.insert(
            h,
            WindowBatch {
                thread: 0,
                parent: Some(0),
                positions: vec![[1, 0, 0, 0, 10, 10, 4]],
            },
        );
        let validate = |a: &WindowAux| {
            a.validate(
                &heap.capture_snapshot(),
                |h| if h == 1 { Some((0, 0)) } else { None },
                |t| t == 0,
                |_, _, _| false,
            )
        };
        assert!(validate(&aux).is_ok());
        let mut invalid = aux.clone();
        invalid.batches.get_mut(&h).unwrap().thread = 7;
        assert!(validate(&invalid).is_err());
        let mut invalid = aux.clone();
        invalid
            .batches
            .get_mut(&h)
            .unwrap()
            .positions
            .push([1, 0, 0, 0, 20, 20, 4]);
        assert!(validate(&invalid).is_err());
        aux.batches.clear();
        aux.frames.push(DeferFrame {
            handle: h,
            thread: 0,
            thunk: 0x70001000,
            sp: 0x10000,
            pending: Default::default(),
        });
        assert!(validate(&aux).is_err());
        assert!(aux
            .validate(
                &heap.capture_snapshot(),
                |_| Some((0, 0)),
                |_| true,
                |_, _, _| true
            )
            .is_ok());
        aux.properties
            .entry(1)
            .or_default()
            .insert(PropertyName::Text(vec![0]), 0);
        assert!(aux
            .validate(
                &heap.capture_snapshot(),
                |_| Some((0, 0)),
                |_| true,
                |_, _, _| true
            )
            .is_err());
        aux.retire_frames(&mut heap, |_| false);
        assert!(heap.msize(h).is_none());
    }
}
