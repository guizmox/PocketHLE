//! Guest taskbar window identities and projected metadata. Window procedures
//! and resource pointers stay in the process that owns the window.
use std::collections::BTreeMap;

pub const SYNTHETIC_DESKTOP: u32 = 0xDEAD_DE5C;
// CE's taskbar uses signed comparisons to distinguish window handles
// from negative sentinel values. Leave bit zero available for activation.
const FOREIGN_BASE: u32 = 0x6800_0000;
const FOREIGN_END: u32 = 0x7000_0000;
// Existing snapshots can still contain these handles in guest USER state.
const LEGACY_FOREIGN_RANGE: std::ops::Range<u32> = 0xe000_0000..0xe800_0000;

pub fn is_foreign_handle(hwnd: u32) -> bool {
    hwnd & 1 == 0
        && ((FOREIGN_BASE..FOREIGN_END).contains(&hwnd) || LEGACY_FOREIGN_RANGE.contains(&hwnd))
}

pub(crate) fn new_foreign_handle(offset: u32) -> Option<u32> {
    let hwnd = FOREIGN_BASE.checked_add(offset.checked_mul(2)?)?;
    (hwnd < FOREIGN_END).then_some(hwnd)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplicationWindow {
    pub hwnd: u32,
    pub handle: u32,
    pub title: String,
    pub style: u32,
    pub extended_style: u32,
    pub icon: Option<crate::imaging::Image>,
}

#[derive(Default, Clone)]
pub struct TaskbarWindows {
    pub foreign: BTreeMap<u32, (u32, ApplicationWindow)>,
    pub foreground: Option<u32>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Announcement {
    pub owner: u32,
    pub title: String,
    pub identity: u32,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct TaskbarState {
    pub handles: BTreeMap<u32, u32>,
    pub registered: Option<u32>,
    pub shown: BTreeMap<u32, Announcement>,
    pub active: Option<u32>,
    pub icon_handles: BTreeMap<u32, u32>,
    /// Retained until the target process has observed the request.
    pub activation: Option<(u32, u32)>,
}

impl TaskbarState {
    pub fn validate(
        &self,
        windows: &std::collections::HashMap<u32, String>,
        taskbar: Option<(u32, bool)>,
    ) -> Result<(), String> {
        let unique: std::collections::BTreeSet<_> = self.handles.values().copied().collect();
        if self.handles.len() > 4096
            || unique.len() != self.handles.len()
            || !unique.into_iter().all(is_foreign_handle)
            || !self.handles.keys().all(|hwnd| windows.contains_key(hwnd))
            || self.shown.len() > 16384
            || self.shown.values().any(|entry| {
                entry.owner == 0 || entry.title.len() > 16384 || !is_foreign_handle(entry.identity)
            })
            || self.icon_handles.len() > 16384
            || self
                .registered
                .is_some_and(|hwnd| taskbar.map(|(taskbar, _)| taskbar) != Some(hwnd))
            || self
                .activation
                .is_some_and(|(pid, handle)| pid == 0 || !is_foreign_handle(handle))
        {
            return Err("Invalid CE taskbar checkpoint".into());
        }
        Ok(())
    }

    pub fn remove(&mut self, hwnd: u32) {
        self.handles.remove(&hwnd);
        if self.registered == Some(hwnd) {
            self.registered = None;
            self.shown.clear();
            self.active = None;
            self.activation = None;
        }
    }
}

impl crate::KernelState {
    /// Import the class icon as a shell-owned GDI object. Repeated queries
    /// return the same handle until the source pixels or window change.
    pub fn taskbar_window_icon(&mut self, hwnd: u32) -> Option<u32> {
        let (_, window) = self.shell_registration.taskbar_windows.foreign.get(&hwnd)?;
        let image = window.icon.as_ref();
        let previous = self
            .shell_registration
            .taskbar_notifications
            .icon_handles
            .get(&hwnd)
            .copied();
        if previous.and_then(|icon| self.gdi.icons.get(&icon)) == image {
            return Some(
                previous
                    .filter(|icon| self.gdi.icons.contains_key(icon))
                    .unwrap_or(0),
            );
        }
        // Keep the handle if Explorer already borrowed it for this window.
        if let (Some(handle), Some(image)) = (previous, image) {
            self.gdi.icons.insert(handle, image.clone());
            return Some(handle);
        }
        if let Some(image) = image {
            let handle = self.gdi.register_icon(image.clone());
            self.shell_registration
                .taskbar_notifications
                .icon_handles
                .insert(hwnd, handle);
            return Some(handle);
        }
        Some(0)
    }

    pub fn is_taskbar_application_window(&self, hwnd: u32) -> bool {
        let Some(&(style, extended_style)) = self.window_styles.get(&hwnd) else {
            return false;
        };
        let owner = self.window_parents.get(&hwnd).copied().unwrap_or_default();
        style & 0x4000_0000 == 0
            && extended_style & 0x0400_0080 == 0
            && (style & 0x8000_0000 == 0
                || matches!(owner, 0 | SYNTHETIC_DESKTOP)
                || self.shell_registration.desktop == Some(owner))
            && self.shell_registration.desktop != Some(hwnd)
            && self
                .shell_registration
                .taskbar
                .is_none_or(|(taskbar, _)| taskbar != hwnd)
            && self.window_classes.contains_key(&hwnd)
            && self.controls.get(hwnd).is_none()
            && self.window_tree_visible(hwnd, |_| false)
    }

    pub fn taskbar_application_windows(&mut self) -> Vec<ApplicationWindow> {
        let mut windows: Vec<_> = self
            .window_styles
            .keys()
            .copied()
            .filter(|&hwnd| self.is_taskbar_application_window(hwnd))
            .collect();
        windows.sort_unstable();
        windows
            .into_iter()
            .filter_map(|hwnd| {
                let (style, extended_style) = self.window_styles[&hwnd];
                let entry = self
                    .shell_registration
                    .taskbar_notifications
                    .handles
                    .entry(hwnd);
                let handle = match entry {
                    std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let handle = self.object_handles.allocate_window_alias()?;
                        *entry.insert(handle)
                    }
                };
                let icon = self
                    .window_classes
                    .get(&hwnd)
                    .and_then(|class| self.gdi.class_values.get(&(class.to_lowercase(), -14)))
                    .and_then(|handle| self.gdi.icons.get(handle))
                    .filter(|image| image.width <= 64 && image.height <= 64)
                    .cloned();
                Some(ApplicationWindow {
                    hwnd,
                    icon,
                    handle,
                    title: self.window_titles.get(&hwnd).cloned().unwrap_or_default(),
                    style,
                    extended_style,
                })
            })
            .collect()
    }
}
