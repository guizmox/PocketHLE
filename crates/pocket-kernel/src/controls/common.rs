//! Common-control state and layout, independent of guest pointers/callbacks.
//! CERF SampleApp creates these during WM_CREATE; they must never reuse its proc.
use super::*;
use std::collections::BTreeMap;

pub const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
pub const TREE_ROOT: u32 = 0xffff_0000;
pub const TREE_FIRST: u32 = 0xffff_0001;
pub const TREE_LAST: u32 = 0xffff_0002;
pub const TREE_SORT: u32 = 0xffff_0003;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TreeItem {
    pub handle: u32,
    pub parent: u32,
    pub children: Vec<u32>,
    pub text: String,
    pub state: u32,
    pub image: i32,
    pub selected_image: i32,
    pub children_hint: i32,
    pub data: u32,
}

impl TreeItem {
    pub fn may_have_children(&self) -> bool {
        !self.children.is_empty() || self.children_hint != 0
    }

    pub fn child_hint(&self) -> i32 {
        if self.children_hint == 0 && !self.children.is_empty() {
            1
        } else {
            self.children_hint
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TreeState {
    pub items: BTreeMap<u32, TreeItem>,
    pub roots: Vec<u32>,
    pub selected: u32,
    pub drop_target: u32,
    pub first_visible: usize,
    pub indent: i32,
    pub row_height: i32,
    pub image_lists: [u32; 3],
    pub background: u32,
    pub text_color: u32,
    next_item: u32,
}
impl Default for TreeState {
    fn default() -> Self {
        Self {
            items: BTreeMap::new(),
            roots: Vec::new(),
            selected: 0,
            drop_target: 0,
            first_visible: 0,
            indent: 19,
            row_height: 20,
            image_lists: [0; 3],
            background: 0x00ff_ffff,
            text_color: 0,
            next_item: 1,
        }
    }
}
impl TreeState {
    pub fn normalize(&mut self) {
        self.first_visible = self
            .first_visible
            .min(self.visible().len().saturating_sub(1));
    }
    pub fn insert(&mut self, parent: u32, after: u32, mut item: TreeItem) -> u32 {
        let parent = if parent == TREE_ROOT { 0 } else { parent };
        if self.items.len() >= 4096
            || parent != 0 && !self.items.contains_key(&parent)
            || self
                .items
                .values()
                .map(|i| i.text.len())
                .sum::<usize>()
                .saturating_add(item.text.len())
                > MAX_TEXT_BYTES
        {
            return 0;
        }
        let siblings = if parent == 0 {
            &self.roots
        } else {
            &self.items[&parent].children
        };
        let index = match after {
            TREE_FIRST => 0,
            TREE_LAST | 0 => siblings.len(),
            TREE_SORT => siblings
                .iter()
                .position(|h| self.items[h].text.to_lowercase() > item.text.to_lowercase())
                .unwrap_or(siblings.len()),
            _ => match siblings.iter().position(|h| *h == after) {
                Some(index) => index + 1,
                None => return 0,
            },
        };
        let Some(next) = self.next_item.checked_add(1).filter(|h| *h < TREE_ROOT) else {
            return 0;
        };
        let handle = self.next_item;
        self.next_item = next;
        item.handle = handle;
        item.parent = parent;
        self.items.insert(handle, item);
        if parent == 0 {
            self.roots.insert(index, handle);
        } else {
            self.items
                .get_mut(&parent)
                .unwrap()
                .children
                .insert(index, handle);
        }
        handle
    }
    pub fn remove(&mut self, handle: u32) -> bool {
        if handle == TREE_ROOT {
            self.items.clear();
            self.roots.clear();
            self.selected = 0;
            self.drop_target = 0;
            self.first_visible = 0;
            return true;
        }
        let Some(item) = self.items.get(&handle) else {
            return false;
        };
        let parent = item.parent;
        if parent == 0 {
            self.roots.retain(|h| *h != handle);
        } else if let Some(p) = self.items.get_mut(&parent) {
            p.children.retain(|h| *h != handle);
        }
        let mut pending = vec![handle];
        while let Some(h) = pending.pop() {
            if let Some(item) = self.items.remove(&h) {
                pending.extend(item.children);
            }
            if self.selected == h {
                self.selected = 0;
            }
            if self.drop_target == h {
                self.drop_target = 0;
            }
        }
        self.first_visible = self
            .first_visible
            .min(self.visible().len().saturating_sub(1));
        true
    }
    pub fn visible(&self) -> Vec<(u32, i32)> {
        let mut rows = Vec::new();
        let mut pending: Vec<_> = self.roots.iter().rev().map(|h| (*h, 0)).collect();
        while let Some((handle, depth)) = pending.pop() {
            let Some(item) = self.items.get(&handle) else {
                continue;
            };
            rows.push((handle, depth));
            if item.state & 0x20 != 0 {
                pending.extend(item.children.iter().rev().map(|h| (*h, depth + 1)));
            }
        }
        rows
    }
    pub fn sort(&mut self, parent: u32, recursive: bool) -> bool {
        let parent = if parent == TREE_ROOT { 0 } else { parent };
        if parent != 0 && !self.items.contains_key(&parent) {
            return false;
        }
        let mut pending = vec![parent];
        while let Some(h) = pending.pop() {
            let mut children = if h == 0 {
                self.roots.clone()
            } else {
                self.items[&h].children.clone()
            };
            children.sort_by_key(|h| self.items[h].text.to_lowercase());
            if recursive {
                pending.extend(children.iter().copied());
            }
            if h == 0 {
                self.roots = children;
            } else {
                self.items.get_mut(&h).unwrap().children = children;
            }
        }
        true
    }
    pub fn ensure_visible(&mut self, handle: u32, height: i32) -> bool {
        let Some(item) = self.items.get(&handle) else {
            return false;
        };
        let mut parent = item.parent;
        while let Some(p) = self.items.get_mut(&parent) {
            p.state |= 0x20;
            parent = p.parent;
        }
        let rows = self.visible();
        if let Some(index) = rows.iter().position(|(h, _)| *h == handle) {
            let count = (height / self.row_height.max(1)).max(1) as usize;
            if index < self.first_visible {
                self.first_visible = index;
            } else if index >= self.first_visible + count {
                self.first_visible = index + 1 - count;
            }
        }
        true
    }
    pub fn item_state(&self, item: &TreeItem) -> u32 {
        (item.state & !0x0a)
            | if self.selected == item.handle { 2 } else { 0 }
            | if self.drop_target == item.handle {
                8
            } else {
                0
            }
    }
    pub fn next(&self, handle: u32, relation: u32) -> u32 {
        match relation {
            0 => self.roots.first().copied().unwrap_or(0),
            3 => self.items.get(&handle).map_or(0, |i| i.parent),
            4 => self
                .items
                .get(&handle)
                .and_then(|i| i.children.first())
                .copied()
                .unwrap_or(0),
            5 => self
                .visible()
                .get(self.first_visible)
                .map_or(0, |(h, _)| *h),
            8 => self.drop_target,
            9 => self.selected,
            1 | 2 => {
                let Some(item) = self.items.get(&handle) else {
                    return 0;
                };
                let siblings = if item.parent == 0 {
                    &self.roots
                } else {
                    &self.items[&item.parent].children
                };
                let Some(index) = siblings.iter().position(|h| *h == handle) else {
                    return 0;
                };
                let next = if relation == 1 {
                    index.checked_add(1)
                } else {
                    index.checked_sub(1)
                };
                next.and_then(|n| siblings.get(n)).copied().unwrap_or(0)
            }
            6 | 7 => {
                let rows = self.visible();
                let Some(index) = rows.iter().position(|(h, _)| *h == handle) else {
                    return 0;
                };
                let next = if relation == 6 {
                    index.checked_add(1)
                } else {
                    index.checked_sub(1)
                };
                next.and_then(|n| rows.get(n)).map_or(0, |(h, _)| *h)
            }
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct HeaderItem {
    pub text: String,
    pub width: i32,
    pub format: u32,
    pub data: u32,
    pub image: i32,
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct HeaderState {
    pub items: Vec<HeaderItem>,
    pub order: Vec<usize>,
    pub image_list: u32,
    pub pressed: Option<usize>,
}
impl HeaderState {
    pub fn rect(&self, index: usize, height: i32) -> Option<(i32, i32, i32, i32)> {
        let mut left: i32 = 0;
        for &i in &self.order {
            let item = self.items.get(i)?;
            if i == index {
                return Some((left, 0, item.width, height));
            }
            left = left.saturating_add(item.width);
        }
        None
    }
    pub fn hit(&self, x: i32, y: i32, height: i32) -> Option<usize> {
        self.order.iter().copied().find(|i| {
            self.rect(*i, height).is_some_and(|(left, _, w, h)| {
                x >= left && x < left.saturating_add(w) && y >= 0 && y < h
            })
        })
    }
}

impl ChildWindow {
    pub fn tree_hit(&self, x: i32, y: i32) -> Option<(u32, bool)> {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return None;
        }
        let row = self.tree.first_visible + (y / self.tree.row_height.max(1)) as usize;
        let (item, depth) = *self.tree.visible().get(row)?;
        let button_x = 4 + depth * self.tree.indent;
        let node = &self.tree.items[&item];
        Some((
            item,
            (button_x..button_x.saturating_add(11)).contains(&x)
                && node.may_have_children()
                && self.style & 1 != 0,
        ))
    }
    pub fn tree_rect(&self, handle: u32, text_only: bool) -> Option<[i32; 4]> {
        let rows = self.tree.visible();
        let (row, &(_, depth)) = rows.iter().enumerate().find(|(_, (h, _))| *h == handle)?;
        let y = (row as i32 - self.tree.first_visible as i32).saturating_mul(self.tree.row_height);
        let x = if text_only {
            18 + depth * self.tree.indent
        } else {
            0
        };
        Some([x, y, self.w, y.saturating_add(self.tree.row_height)])
    }
    pub(super) fn common_pointer(&mut self, x: i32, y: i32) -> Option<ControlAction> {
        let (code, index) = match self.class {
            ControlClass::TreeView => {
                let (item, expand) = self.tree_hit(x, y)?;
                (if expand { -454i32 } else { -450i32 }, item as i32)
            }
            ControlClass::Header => {
                self.header.pressed = self.header.hit(x, y, self.h);
                return Some(ControlAction::Consumed);
            }
            _ => return None,
        };
        Some(ControlAction::Notify {
            parent: self.parent,
            id: self.id,
            hwnd: self.hwnd,
            code: code as u32,
            index,
        })
    }
    pub(super) fn common_key(&mut self, vk: u16) -> Option<ControlAction> {
        let (code, index) = match self.class {
            ControlClass::TreeView if matches!(vk, 0x23..=0x28) => {
                let rows = self.tree.visible();
                let selected = self.tree.selected;
                let found = rows.iter().position(|(h, _)| *h == selected);
                let index = found.unwrap_or(0);
                let item = self.tree.items.get(&selected);
                if vk == 0x25 && item.is_some_and(|i| i.state & 0x20 != 0)
                    || vk == 0x27
                        && item.is_some_and(|i| {
                            i.state & 0x20 == 0 && i.may_have_children()
                        })
                {
                    (-454, selected as i32)
                } else {
                    let handle = match vk {
                        0x23 => rows.last().map_or(0, |(h, _)| *h),
                        0x24 => rows.first().map_or(0, |(h, _)| *h),
                        0x25 => {
                            item.map_or(
                                selected,
                                |i| if i.parent == 0 { selected } else { i.parent },
                            )
                        }
                        0x27 => item
                            .and_then(|i| i.children.first())
                            .copied()
                            .unwrap_or(selected),
                        0x26 => rows.get(index.saturating_sub(1)).map_or(0, |(h, _)| *h),
                        _ => rows
                            .get(if found.is_none() {
                                0
                            } else {
                                (index + 1).min(rows.len().saturating_sub(1))
                            })
                            .map_or(0, |(h, _)| *h),
                    };
                    (-451, handle as i32)
                }
            }
            _ => return None,
        };
        Some(ControlAction::Notify {
            parent: self.parent,
            id: self.id,
            hwnd: self.hwnd,
            code: code as u32,
            index,
        })
    }
    pub(super) fn render_tree(&self, surf: &mut Surface<'_>, gdi: Option<&crate::gdi::GdiState>) {
        surf.fill_rect(
            self.x,
            self.y,
            self.w,
            self.h,
            crate::framebuffer::colorref_to_rgb565(self.tree.background),
        );
        let face = gdi.and_then(|g| crate::text::selected(g, self.font));
        let clip = [
            self.x,
            self.y,
            self.x.saturating_add(self.w),
            self.y.saturating_add(self.h),
        ];
        let list = gdi.and_then(|g| g.image_lists.get(&self.tree.image_lists[0]));
        for (row, (handle, depth)) in self
            .tree
            .visible()
            .into_iter()
            .skip(self.tree.first_visible)
            .enumerate()
        {
            let y = self
                .y
                .saturating_add((row as i32).saturating_mul(self.tree.row_height));
            if y >= clip[3] {
                break;
            }
            let item = &self.tree.items[&handle];
            let x = self
                .x
                .saturating_add(4)
                .saturating_add(depth.saturating_mul(self.tree.indent));
            let selected = self.tree.selected == handle;
            if selected {
                surf.fill_rect(
                    self.x,
                    y,
                    self.w,
                    self.tree.row_height.min(clip[3] - y),
                    0x0010,
                );
            }
            let cy = y.saturating_add(self.tree.row_height / 2);
            if self.style & 1 != 0
                && item.may_have_children()
                && x.saturating_add(9) < clip[2]
                && cy.saturating_add(4) < clip[3]
            {
                stroke(surf, x, cy.saturating_sub(4), 9, 9, Self::TEXT);
                surf.fill_rect(x.saturating_add(2), cy, 5, 1, Self::TEXT);
                if item.state & 0x20 == 0 {
                    surf.fill_rect(x.saturating_add(4), cy.saturating_sub(2), 1, 5, Self::TEXT);
                }
            }
            let mut text_x = x.saturating_add(14);
            if let Some(image) = gdi
                .and_then(|g| g.image_lists.get(&self.tree.image_lists[2]))
                .and_then(|l| {
                    ((item.state >> 12) & 15)
                        .checked_sub(1)
                        .and_then(|i| l.images.get(i as usize))
                })
            {
                image.draw(
                    surf,
                    text_x,
                    y.saturating_add((self.tree.row_height - image.height as i32) / 2),
                    image.width,
                    image.height,
                    clip,
                );
                text_x = text_x.saturating_add(image.width as i32).saturating_add(3);
            }
            let index = if selected {
                item.selected_image
            } else {
                item.image
            };
            if let Some(image) = list.and_then(|l| {
                usize::try_from(index)
                    .ok()
                    .and_then(|i| l.image(i, item.state))
            }) {
                let w = image.width;
                let h = image.height;
                image.draw(
                    surf,
                    text_x,
                    y.saturating_add((self.tree.row_height - h as i32) / 2),
                    w,
                    h,
                    clip,
                );
                text_x = text_x.saturating_add(w as i32).saturating_add(3);
            }
            let height = crate::text::layout(face.as_ref(), &[]).height;
            let line =
                crate::text::layout(face.as_ref(), &item.text.encode_utf16().collect::<Vec<_>>());
            line.draw(
                surf,
                text_x,
                y.saturating_add((self.tree.row_height - height) / 2),
                if selected {
                    Self::WINDOW
                } else {
                    crate::framebuffer::colorref_to_rgb565(self.tree.text_color)
                },
                clip,
            );
        }
    }
    pub(super) fn render_header(&self, surf: &mut Surface<'_>, gdi: Option<&crate::gdi::GdiState>) {
        let face = gdi.and_then(|g| crate::text::selected(g, self.font));
        let face = face.as_ref();
        if self.style & 8 != 0 {
            return;
        }
        surf.fill_rect(self.x, self.y, self.w, self.h, Self::FACE);
        for &index in &self.header.order {
            let Some((left, _, width, _)) = self.header.rect(index, self.h) else {
                continue;
            };
            if left >= self.w {
                break;
            }
            let width = width.min(self.w - left);
            let x = self.x.saturating_add(left);
            draw_edge(surf, x, self.y, width, self.h, Self::LIGHT, Self::SHADOW);
            let line = crate::text::layout(
                face,
                &self.header.items[index]
                    .text
                    .encode_utf16()
                    .collect::<Vec<_>>(),
            );
            let item = &self.header.items[index];
            let mut start = x.saturating_add(3);
            let clip = [
                x.saturating_add(1),
                self.y.saturating_add(1),
                x.saturating_add(width).saturating_sub(1),
                self.y.saturating_add(self.h).saturating_sub(1),
            ];
            if item.format & 0x800 != 0 {
                if let Some(image) = gdi
                    .and_then(|g| g.image_lists.get(&self.header.image_list))
                    .and_then(|l| {
                        usize::try_from(item.image)
                            .ok()
                            .and_then(|i| l.images.get(i))
                    })
                {
                    image.draw(
                        surf,
                        start,
                        self.y.saturating_add((self.h - image.height as i32) / 2),
                        image.width,
                        image.height,
                        clip,
                    );
                    start = start.saturating_add(image.width as i32).saturating_add(3);
                }
            }
            let tx = match self.header.items[index].format & 3 {
                1 => x
                    .saturating_add(width)
                    .saturating_sub(line.width)
                    .saturating_sub(3),
                2 => start.saturating_add(
                    x.saturating_add(width)
                        .saturating_sub(start)
                        .saturating_sub(line.width)
                        / 2,
                ),
                _ => start,
            };
            line.draw(
                surf,
                tx,
                self.y.saturating_add((self.h - line.height) / 2),
                Self::TEXT,
                [
                    x.saturating_add(1),
                    self.y.saturating_add(1),
                    x.saturating_add(width).saturating_sub(1),
                    self.y.saturating_add(self.h).saturating_sub(1),
                ],
            );
        }
    }
}

/// Tree and header callbacks own their packet until the guest returns/unwinds.
pub const SCRATCH_BYTES: u32 = 104;
pub const MAX_FRAMES: usize = 128;
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum Change {
    Select { item: u32, reason: u32 },
    Expand { item: u32, action: u32 },
    Header { item: usize },
    RebarHeight,
    Delete { item: u32 },
}
/// Only these TVITEM fields are valid in selection/expansion/delete notifications.
/// Keeping the scalar packet avoids retaining an entire deleted subtree's labels.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ItemNotification {
    pub handle: u32,
    pub state: u32,
    pub data: u32,
}
impl TreeState {
    pub fn notification(&self, h: u32) -> Option<ItemNotification> {
        let i = self.items.get(&h)?;
        Some(ItemNotification {
            handle: h,
            state: self.item_state(i),
            data: i.data,
        })
    }
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NotifyFrame {
    pub thread: usize,
    pub thunk: u32,
    pub frame: crate::GuestCallFrame,
    pub hwnd: u32,
    pub scratch: u32,
    pub change: Change,
    pub old_item: Option<ItemNotification>,
    pub stage: u32,
    pub modal: bool,
    pub result: u32,
    pub pending: std::collections::VecDeque<ItemNotification>,
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub trees: BTreeMap<u32, TreeState>,
    pub headers: BTreeMap<u32, HeaderState>,
}
impl Controls {
    pub fn snapshot_common(&self) -> Snapshot {
        let mut s = Snapshot::default();
        for c in &self.children {
            match c.class {
                ControlClass::TreeView => {
                    s.trees.insert(c.hwnd, c.tree.clone());
                }
                ControlClass::Header => {
                    s.headers.insert(c.hwnd, c.header.clone());
                }
                _ => (),
            }
        }
        s
    }
    pub fn restore_common(&mut self, s: Snapshot) {
        for (h, t) in s.trees {
            if let Some(c) = self.get_mut(h) {
                c.tree = t;
            }
        }
        for (h, t) in s.headers {
            if let Some(c) = self.get_mut(h) {
                c.header = t;
            }
        }
    }
    pub fn validate_common(&self, s: &Snapshot) -> Result<(), String> {
        if s.trees.len()
            != self
                .children
                .iter()
                .filter(|c| c.class == ControlClass::TreeView)
                .count()
            || s.headers.len()
                != self
                    .children
                    .iter()
                    .filter(|c| c.class == ControlClass::Header)
                    .count()
        {
            return Err("checkpoint lacks common-control state".into());
        }
        for (&h, t) in &s.trees {
            if self
                .get(h)
                .is_none_or(|c| c.class != ControlClass::TreeView)
                || t.items.len() > 4096
                || !(8..=4096).contains(&t.indent)
                || !(2..=4096).contains(&t.row_height)
                || t.items.values().map(|i| i.text.len() as u64).sum::<u64>()
                    > MAX_TEXT_BYTES as u64
                || t.next_item == 0
                || t.next_item >= TREE_ROOT
                || (t.selected != 0 && !t.items.contains_key(&t.selected))
                || (t.drop_target != 0 && !t.items.contains_key(&t.drop_target))
            {
                return Err("invalid checkpoint tree control".into());
            }
            // Iterative validation rejects cycles, duplicate links and unreachable nodes.
            let mut seen = std::collections::HashSet::new();
            let mut pending: Vec<_> = t.roots.iter().map(|h| (*h, 0)).collect();
            while let Some((id, parent)) = pending.pop() {
                let Some(i) = t.items.get(&id) else {
                    return Err("checkpoint tree contains a dangling item".into());
                };
                if id == 0
                    || id >= t.next_item
                    || i.handle != id
                    || i.parent != parent
                    || !seen.insert(id)
                    || i.text.len() > 131072
                    || i.text.contains('\0')
                {
                    return Err("invalid checkpoint tree topology".into());
                }
                pending.extend(i.children.iter().map(|h| (*h, id)));
            }
            if seen.len() != t.items.len() || t.first_visible > t.visible().len().saturating_sub(1)
            {
                return Err("invalid checkpoint tree viewport".into());
            }
        }
        for (&h, t) in &s.headers {
            let mut order = t.order.clone();
            order.sort_unstable();
            if self.get(h).is_none_or(|c| c.class != ControlClass::Header)
                || t.items.len() > 4096
                || t.pressed.is_some_and(|i| i >= t.items.len())
                || t.items.iter().map(|i| i.text.len() as u64).sum::<u64>() > MAX_TEXT_BYTES as u64
                || order != (0..t.items.len()).collect::<Vec<_>>()
                || t.items.iter().any(|i| {
                    !(0..=32768).contains(&i.width)
                        || i.text.len() > 131072
                        || i.text.contains('\0')
                        || i.format & !0x4803 != 0
                })
            {
                return Err("invalid checkpoint header control".into());
            }
        }
        Ok(())
    }
    pub fn owns_common_scratch(&self, p: u32) -> bool {
        p != 0 && self.common_frames.iter().any(|f| f.scratch == p)
    }
    pub fn retire_common_frames(
        &mut self,
        heap: &mut crate::Heap,
        keep: impl Fn(&NotifyFrame) -> bool,
    ) {
        self.common_frames.retain(|f| {
            if keep(f) {
                true
            } else {
                heap.free(f.scratch);
                false
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Controls, u32, u32) {
        let mut c = Controls::default();
        let tree = c.create(
            0,
            ControlClass::TreeView,
            1,
            String::new(),
            0x50010001,
            0,
            0,
            120,
            100,
        );
        let header = c.create(
            0,
            ControlClass::Header,
            2,
            String::new(),
            0x50010002,
            0,
            110,
            120,
            24,
        );
        (c, tree, header)
    }
    #[test]
    fn snapshot_validation_rejects_cycles_duplicate_edges_and_bad_orders() {
        let (mut c, tree, header) = fixture();
        let t = &mut c.get_mut(tree).unwrap().tree;
        let a = t.insert(TREE_ROOT, TREE_LAST, Default::default());
        let b = t.insert(a, TREE_LAST, Default::default());
        let h = &mut c.get_mut(header).unwrap().header;
        h.items = vec![
            HeaderItem {
                width: 60,
                ..Default::default()
            },
            HeaderItem {
                width: 60,
                ..Default::default()
            },
        ];
        h.order = vec![1, 0];
        let s = c.snapshot_common();
        assert!(c.validate_common(&s).is_ok());
        let mut bad = s.clone();
        bad.trees
            .get_mut(&tree)
            .unwrap()
            .items
            .get_mut(&b)
            .unwrap()
            .children
            .push(a);
        assert!(c.validate_common(&bad).is_err());
        let mut bad = s.clone();
        bad.trees.get_mut(&tree).unwrap().roots.push(a);
        assert!(c.validate_common(&bad).is_err());
        let mut bad = s;
        bad.headers.get_mut(&header).unwrap().order = vec![0, 0];
        assert!(c.validate_common(&bad).is_err());
    }
    #[test]
    fn deep_tree_traversal_sort_and_delete_are_iterative() {
        let mut t = TreeState::default();
        let mut parent = TREE_ROOT;
        for _ in 0..4096 {
            parent = t.insert(
                parent,
                TREE_LAST,
                TreeItem {
                    state: 0x20,
                    ..Default::default()
                },
            );
            assert_ne!(parent, 0);
        }
        assert_eq!(t.visible().len(), 4096);
        assert!(t.sort(TREE_ROOT, true));
        assert_eq!(t.insert(parent, TREE_LAST, Default::default()), 0);
        assert!(t.remove(TREE_ROOT));
        assert!(t.visible().is_empty());
    }
    #[test]
    fn keyboard_and_pointer_use_local_coordinates_and_header_clicks_require_release() {
        let (mut c, tree, header) = fixture();
        let t = &mut c.get_mut(tree).unwrap().tree;
        let a = t.insert(
            TREE_ROOT,
            TREE_LAST,
            TreeItem {
                text: "first".into(),
                ..Default::default()
            },
        );
        let b = t.insert(
            TREE_ROOT,
            TREE_LAST,
            TreeItem {
                text: "next".into(),
                ..Default::default()
            },
        );
        c.focus = tree;
        assert!(
            matches!(c.key_down(0x28),Some(ControlAction::Notify{code,index,..}) if code==(-451i32) as u32 && index==a as i32)
        );
        c.get_mut(tree).unwrap().tree.selected = a;
        assert!(
            matches!(c.key_down(0x28),Some(ControlAction::Notify{index,..}) if index==b as i32)
        );
        let h = &mut c.get_mut(header).unwrap().header;
        h.items.push(HeaderItem {
            width: 120,
            ..Default::default()
        });
        h.order.push(0);
        assert!(matches!(
            c.pointer_down(20, 115),
            Some(ControlAction::Consumed)
        ));
        assert!(
            matches!(c.pointer_up(20,115),Some(ControlAction::Notify{code,index:0,..}) if code==(-322i32) as u32)
        );
        c.pointer_down(20, 115);
        assert!(matches!(
            c.pointer_up(200, 115),
            Some(ControlAction::Consumed)
        ));
    }
    #[test]
    fn normal_state_and_header_images_use_existing_masked_renderer_and_borrow_the_lists() {
        let (mut c, tree, header) = fixture();
        let mut g = crate::gdi::GdiState::default();
        let mut list = crate::imaging::ImageList::new(4, 4).unwrap();
        let mut image = crate::imaging::Image::new(4, 4).unwrap();
        image.pixels.fill(0xf800);
        list.images.push(image);
        g.image_lists.insert(123, list);
        let t = &mut c.get_mut(tree).unwrap().tree;
        t.image_lists[0] = 123;
        t.insert(
            TREE_ROOT,
            TREE_LAST,
            TreeItem {
                text: "a".into(),
                image: 0,
                ..Default::default()
            },
        );
        let h = &mut c.get_mut(header).unwrap().header;
        h.image_list = 123;
        h.items.push(HeaderItem {
            width: 120,
            image: 0,
            format: 0x800,
            ..Default::default()
        });
        h.order.push(0);
        let mut bitmap = crate::gdi::Bitmap::new(120, 150);
        c.render_with_images(&mut Surface::Bitmap(&mut bitmap), &g);
        assert!(bitmap
            .pixels
            .chunks_exact(2)
            .any(|p| p == 0xf800u16.to_le_bytes()));
        c.destroy(tree);
        c.destroy(header);
        assert!(g.image_lists.contains_key(&123));
    }
}
