//! A shared CE desktop for independently running application processes.
//! BlankApp must cover only its own windows, leaving Portable Explorer and its
//! taskbar visible. No process's framebuffer is written into another process.
use crate::kernel::{
    framebuffer::PresentationStats,
    shell_menu::PopupPresentation,
    window_aux::{self, HotKey, WindowRegions, MOD_NOREPEAT},
    windowing, InputEvent, KernelState,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LayerKind {
    Desktop,
    Window,
    Topmost,
    Overlay,
    /// Retain popup hit testing until the first complete owner-drawn bitmap.
    PendingOverlay,
    InputDecoration,
}

impl LayerKind {
    fn z_rank(self) -> Self {
        match self {
            Self::PendingOverlay => Self::Overlay,
            _ => self,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub id: u64,
    /// Logical CE screen coordinates: x, y, width, height.
    pub bounds: (i32, i32, i32, i32),
    pub kind: LayerKind,
    /// Independent transparent pixels; None selects the process's opaque frame.
    pub image: Option<Arc<crate::kernel::imaging::Image>>,
}

#[derive(Debug, Clone)]
pub struct ProcessFrame {
    pub logical: [u32; 2],
    pub image: [u32; 2],
    /// Immutable, top-down RGBA; brightness has already been applied.
    pub rgba: Arc<[u8]>,
    pub layers: Vec<Layer>,
    window_regions: WindowRegions,
    hotkeys: Vec<HotKey>,
    all_keys: bool,
    window_outline: Option<[[i32; 4]; 4]>,
    pub text_input: bool,
    pub console_owner: Option<u32>,
    pub stats: PresentationStats,
}

impl ProcessFrame {
    /// A directly presented process has already composited its own windows.
    /// Keep its pixels below all independent windows, even on a background click.
    pub fn into_backdrop(mut self) -> Self {
        self.layers.clear();
        self.layers.push(Layer {
            id: 0,
            bounds: (0, 0, self.logical[0] as i32, self.logical[1] as i32),
            kind: LayerKind::Desktop,
            image: None,
        });
        self.window_regions.clear();
        self.hotkeys.clear();
        self.all_keys = false;
        self
    }

    pub fn capture(state: &mut KernelState) -> Result<Self, String> {
        let logical = [state.framebuffer.width, state.framebuffer.height];
        let window_outline = state.window_outline_borders();
        let frame = state.window_presentation_framebuffer()?;
        let image = frame.presentation_size();
        let mut rgba = Vec::new();
        frame.snapshot_presentation_rgba8888_into(&mut rgba);
        let mut order = state.window_aux.classic.z_order.clone();
        let mut extra: Vec<_> = state
            .window_rects
            .keys()
            .copied()
            .filter(|h| !order.contains(h))
            .collect();
        extra.sort_unstable();
        order.extend(extra);
        let mut layers = Vec::new();
        for hwnd in order {
            let (style, extended) = state.window_styles.get(&hwnd).copied().unwrap_or_default();
            if style & 0x4000_0000 != 0
                || state.controls.get(hwnd).is_some()
                || state.controls.panel(hwnd).is_some()
                || !state.window_tree_visible(hwnd, |_| false)
            {
                continue;
            }
            let Some(bounds) = state
                .native_window_screen_rect(hwnd)
                .filter(|r| r.2 > 0 && r.3 > 0)
            else {
                continue;
            };
            const WS_EX_TOPMOST: u32 = 0x0000_0008;
            const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
            const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
            const DECORATION: u32 = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let kind = if state.is_desktop_window(hwnd) {
                LayerKind::Desktop
            } else if extended & DECORATION == DECORATION
                && state.window_aux.regions.contains_key(&hwnd)
            {
                LayerKind::InputDecoration
            } else if extended & WS_EX_TOPMOST != 0
                || state.shell_registration.taskbar.is_none()
                    && style & 0x8000_0000 != 0
                    && style & windowing::WS_CAPTION == 0
                    && bounds.0 <= 0
                    && bounds.2 >= logical[0] as i32
                    && bounds.1 >= logical[1] as i32 - 2 * crate::kernel::shell_menu::HEIGHT
                    && bounds.3 <= 2 * crate::kernel::shell_menu::HEIGHT
            {
                LayerKind::Topmost
            } else {
                LayerKind::Window
            };
            layers.push(Layer {
                id: u64::from(hwnd),
                bounds,
                kind,
                image: None,
            });
        }
        // Work-area applications (including CE's border-only card games) use
        // the shared navigation title above their HWND. Those pixels are
        // already rendered, but lie outside the window's layer bounds.
        if state.pocket_pc_taskbar_visible()
            && layers.iter().any(|layer| layer.kind == LayerKind::Window)
        {
            layers.push(Layer {
                id: 5 << 32,
                bounds: (0, 0, logical[0] as i32, crate::kernel::shell_menu::HEIGHT),
                kind: LayerKind::Window,
                image: None,
            });
        }
        for hwnd in state
            .controls
            .panel_handles()
            .filter(|&h| state.embedded_dialog_parent(h).is_none())
        {
            if let Some(p) = state.controls.panel(hwnd).filter(|p| p.visible) {
                layers.push(Layer {
                    id: u64::from(hwnd),
                    bounds: (p.x, p.y, p.w, p.h),
                    kind: LayerKind::Window,
                    image: None,
                });
            }
        }
        for (hwnd, bounds) in state.controls.choice_popup_rects() {
            layers.push(Layer {
                id: (6 << 32) | u64::from(hwnd),
                bounds,
                kind: LayerKind::Overlay,
                image: None,
            });
        }
        for (popup, presentation) in state.gdi.shell_menus.popup_presentation(
            logical[0] as i32,
            logical[1] as i32,
            &state.menu_items,
        ) {
            layers.push(Layer {
                id: (1 << 32) | u64::from(popup.menu),
                bounds: (popup.left, popup.top, popup.width, popup.height),
                kind: if matches!(presentation, PopupPresentation::Pending) {
                    LayerKind::PendingOverlay
                } else {
                    LayerKind::Overlay
                },
                image: None,
            });
        }
        if let Some(hwnd) = state.window_aux.classic.system_menu {
            if let Some(rect) = state.native_window_screen_rect(hwnd) {
                let r = windowing::system_menu_rect(rect, state.window_metrics(hwnd));
                layers.push(Layer {
                    id: 2 << 32,
                    bounds: (r[0], r[1], r[2] - r[0], r[3] - r[1]),
                    kind: LayerKind::Overlay,
                    image: None,
                });
            }
        }
        if let Some(bounds) = state.image_drag_rect() {
            let pixels = state
                .gdi
                .image_drag
                .as_ref()
                .and_then(|drag| state.gdi.image_lists.get(&drag.list_handle))
                .and_then(|list| list.images.first())
                .cloned()
                .map(Arc::new);
            layers.push(Layer {
                id: 5 << 32,
                bounds,
                kind: LayerKind::Overlay,
                image: pixels,
            });
        }
        if let Some(m) = &state.modal {
            layers.push(Layer {
                id: 3 << 32,
                bounds: (m.x, m.y, m.w, m.h),
                kind: LayerKind::Overlay,
                image: None,
            });
        }
        if state.shell_keyboard.visible() {
            layers.push(Layer {
                id: 4 << 32,
                bounds: state
                    .shell_keyboard
                    .display_bounds(logical[0] as i32, logical[1] as i32),
                kind: LayerKind::Overlay,
                image: None,
            });
        }
        let console_owner = if let Some(device) = state.vfs.console_device() {
            device
                .lock()
                .map_err(|_| "CE console state unavailable")?
                .owner_process
        } else {
            None
        };
        // Windowless GAPI/GLES applications still own their whole display.
        // A classic process whose last window was destroyed owns no pixels.
        // Pocket CMD children share CON: and have no independent display.
        if layers.is_empty()
            && !state.window_aux.classic.enabled
            && state.window_rects.is_empty()
            && (!state.console.inherited || state.framebuffer.presentation_stats.completed() != 0)
        {
            layers.push(Layer {
                id: 0,
                bounds: (0, 0, logical[0] as i32, logical[1] as i32),
                kind: LayerKind::Window,
                image: None,
            });
        }
        let text_input = state.accepts_text_input();
        Ok(Self {
            logical,
            image: [image.0, image.1],
            rgba: rgba.into(),
            layers,
            window_regions: state.window_aux.regions.clone(),
            hotkeys: state.window_aux.hotkeys.clone(),
            all_keys: state.captures_all_keys(),
            window_outline,
            text_input,
            console_owner,
            stats: state.framebuffer.presentation_stats.clone(),
        })
    }
}

pub struct ComposedFrame {
    pub logical: [u32; 2],
    pub image: [u32; 2],
    pub rgba: Vec<u8>,
    pub text_input: bool,
    pub stats: PresentationStats,
    /// Changes only when displayed pixels or image dimensions change.
    pub image_revision: u64,
}

#[derive(Default)]
pub struct Desktop {
    frames: HashMap<u32, ProcessFrame>,
    order: Vec<(u32, u64)>,
    input: VecDeque<(u32, InputEvent)>,
    key_owners: HashMap<u16, u32>,
    held_hotkeys: HashMap<u16, (u32, HotKey)>,
    pressed_modifiers: std::collections::BTreeSet<u16>,
    pointer_owner: Option<u32>,
    pointer_buttons: u8,
    focus: u32,
    revision: u64,
    composed_revision: u64,
    last_size: [u32; 2],
    last_pixels: Vec<u8>,
    image_revision: u64,
    images: PresentationStats,
}

impl Desktop {
    fn layer(&self, key: (u32, u64)) -> Option<&Layer> {
        self.frames
            .get(&key.0)?
            .layers
            .iter()
            .find(|l| l.id == key.1)
    }
    pub fn publish(&mut self, pid: u32, frame: ProcessFrame) -> Result<(), String> {
        if !self.frames.contains_key(&pid) && self.frames.len() >= 128 {
            return Err("Too many CE process displays".into());
        }
        if frame
            .layers
            .iter()
            .filter_map(|layer| layer.image.as_ref())
            .any(|image| !image.valid())
        {
            return Err("invalid CE overlay image".into());
        }
        if frame.logical.contains(&0)
            || frame.image.contains(&0)
            || (frame.image[0] as usize)
                .checked_mul(frame.image[1] as usize)
                .and_then(|n| n.checked_mul(4))
                != Some(frame.rgba.len())
        {
            return Err("invalid CE desktop image geometry".into());
        }
        if self.frames.values().any(|f| f.logical != frame.logical) {
            return Err("CE processes disagree on logical screen dimensions".into());
        }
        let local_order_changed = self.frames.get(&pid).is_some_and(|previous| {
            previous
                .layers
                .iter()
                .map(|l| (l.id, l.kind.z_rank()))
                .collect::<Vec<_>>()
                != frame
                    .layers
                    .iter()
                    .map(|l| (l.id, l.kind.z_rank()))
                    .collect::<Vec<_>>()
        });
        self.order
            .retain(|&(owner, id)| owner != pid || frame.layers.iter().any(|l| l.id == id));
        for layer in &frame.layers {
            if !self.order.contains(&(pid, layer.id)) {
                self.order.push((pid, layer.id));
            }
        }
        self.frames.insert(pid, frame);
        // Desktop and shell overlays keep their global rank when an ordinary
        // application gets focus. Clicking Start must not hide BlankApp.
        let ranks: HashMap<_, _> = self
            .order
            .iter()
            .filter_map(|&key| self.layer(key).map(|l| (key, l.kind.z_rank())))
            .collect();
        self.order.sort_by_key(|key| ranks[key]);
        if local_order_changed {
            // Synchronize a guest SetWindowPos without raising all Explorer
            // windows every time its background repaints.
            for kind in [
                LayerKind::Desktop,
                LayerKind::Window,
                LayerKind::Topmost,
                LayerKind::Overlay,
                LayerKind::InputDecoration,
            ] {
                let local: Vec<_> = self.frames[&pid]
                    .layers
                    .iter()
                    .filter(|l| l.kind.z_rank() == kind)
                    .map(|l| (pid, l.id))
                    .collect();
                let mut ordered = local.into_iter();
                for key in &mut self.order {
                    if key.0 == pid && ranks[key] == kind {
                        if let Some(next) = ordered.next() {
                            *key = next;
                        }
                    }
                }
            }
        }
        if self.focus == 0 {
            self.focus = pid;
        }
        // A console child shares its parent's CON: window. Its output must not
        // take keyboard focus away from the only process with that window.
        self.focus = self.visible_input_owner(self.focus);
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }
    pub fn activate(&mut self, pid: u32) {
        let pid = self.visible_input_owner(pid);
        if self.focus != pid {
            self.focus = pid;
            self.revision = self.revision.wrapping_add(1);
        }
    }
    fn visible_input_owner(&self, pid: u32) -> u32 {
        self.frames
            .get(&pid)
            .filter(|frame| frame.layers.is_empty())
            .and_then(|frame| frame.console_owner)
            .filter(|owner| {
                self.frames
                    .get(owner)
                    .is_some_and(|frame| !frame.layers.is_empty())
            })
            .unwrap_or(pid)
    }
    pub fn focused_process(&self) -> u32 {
        self.focus
    }
    pub fn remove(&mut self, pid: u32, next: u32) {
        self.frames.remove(&pid);
        self.order.retain(|key| key.0 != pid);
        self.input.retain(|(owner, _)| *owner != pid);
        self.key_owners.retain(|_, owner| *owner != pid);
        self.held_hotkeys.retain(|_, (owner, _)| *owner != pid);
        if self.pointer_owner == Some(pid) {
            self.pointer_owner = None;
            self.pointer_buttons = 0;
        }
        if self.focus == pid {
            let next = if self.frames.contains_key(&next) {
                next
            } else {
                self.order
                    .iter()
                    .rev()
                    .find(|k| self.layer(**k).is_some_and(|l| l.kind == LayerKind::Window))
                    .map(|k| k.0)
                    .or_else(|| self.frames.keys().min().copied())
                    .unwrap_or(0)
            };
            self.focus = self.visible_input_owner(next);
        }
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn raise_window(&mut self, pid: u32, hwnd: u32) {
        self.raise((pid, u64::from(hwnd)));
    }
    fn raise(&mut self, key: (u32, u64)) {
        let Some(kind) = self.layer(key).map(|l| l.kind.z_rank()) else {
            return;
        };
        if kind == LayerKind::Desktop {
            return;
        }
        self.order.retain(|k| *k != key);
        let index = self
            .order
            .iter()
            .position(|&k| self.layer(k).is_some_and(|l| l.kind.z_rank() > kind))
            .unwrap_or(self.order.len());
        self.order.insert(index, key);
        self.revision = self.revision.wrapping_add(1);
    }
    fn at(&self, x: u16, y: u16) -> Option<(u32, u64)> {
        self.order.iter().rev().copied().find(|&key| {
            self.layer(key).is_some_and(|l| {
                if l.kind == LayerKind::InputDecoration {
                    return false;
                }
                let r = l.bounds;
                i32::from(x) >= r.0
                    && i32::from(y) >= r.1
                    && i32::from(x) < r.0.saturating_add(r.2)
                    && i32::from(y) < r.1.saturating_add(r.3)
                    && self.window_region(key).is_none_or(|region| {
                        region.iter().any(|&piece| {
                            windowing::contains(
                                piece,
                                i32::from(x).saturating_sub(r.0),
                                i32::from(y).saturating_sub(r.1),
                            )
                        })
                    })
            })
        })
    }
    fn window_region(&self, key: (u32, u64)) -> Option<&[[i32; 4]]> {
        self.frames[&key.0]
            .window_regions
            .get(&u32::try_from(key.1).ok()?)
            .map(Vec::as_slice)
    }
    fn hotkey_input(&mut self, vk: u16, down: bool, focused: u32) -> Option<(u32, InputEvent)> {
        if matches!(vk, 0x10..=0x12 | 0x5b..=0x5c | 0xa0..=0xa5) {
            if down {
                self.pressed_modifiers.insert(vk);
            } else {
                self.pressed_modifiers.remove(&vk);
            }
        }
        // Preserve the original owner through key-up, even if capture changes.
        let owner = self.key_owners.get(&vk).copied().unwrap_or(focused);
        if !self.held_hotkeys.contains_key(&vk)
            && self.frames.get(&owner).is_some_and(|frame| frame.all_keys)
        {
            return None;
        }
        let modifiers = window_aux::key_modifiers(|key| self.pressed_modifiers.contains(&key));
        let matching = self
            .frames
            .iter()
            .filter_map(|(&pid, frame)| {
                frame
                    .hotkeys
                    .iter()
                    .find(|key| key.matches(vk, modifiers, down))
                    .map(|&key| (pid, key))
            })
            .min_by_key(|&(pid, _)| pid);
        let previously_held = if down {
            self.held_hotkeys.get(&vk).copied()
        } else {
            self.held_hotkeys.remove(&vk)
        };
        if let Some((owner, registration)) = matching {
            if down {
                self.held_hotkeys.insert(vk, (owner, registration));
            } else if let Some((previous, key)) = previously_held.filter(|&(pid, _)| pid != owner) {
                self.input.push_back((
                    previous,
                    InputEvent::HotKey {
                        registration: key,
                        down: false,
                        notify: false,
                    },
                ));
            } else if let Some(previous) = self.key_owners.remove(&vk).filter(|pid| *pid != owner) {
                // A release-only hotkey does not steal the other process's
                // physical key-up, which would otherwise leave that key held.
                self.input.push_back((previous, InputEvent::KeyUp { vk }));
            }
            return Some((
                owner,
                InputEvent::HotKey {
                    registration,
                    down,
                    notify: !down
                        || previously_held.is_none()
                        || registration.modifiers & MOD_NOREPEAT == 0,
                },
            ));
        }
        previously_held.map(|(owner, registration)| {
            (
                owner,
                InputEvent::HotKey {
                    registration,
                    down,
                    notify: false,
                },
            )
        })
    }
    /// Preserve the recipient of a drag and every held-key release across a
    /// focus change. Each process drains only its own addressed input.
    pub fn queue(&mut self, event: InputEvent, fallback: u32) -> u32 {
        let focused = if self.focus != 0 {
            self.focus
        } else {
            fallback
        };
        if event.key_edge().is_some() {
            return self.queue_keyboard(event, focused);
        }
        let owner = match event {
            InputEvent::PointerDown { x, y }
            | InputEvent::MouseMessage {
                message: 0x204,
                x,
                y,
                ..
            } => {
                let key = self.at(x, y);
                if self.pointer_owner.is_none() {
                    if let Some(key) = key {
                        self.raise(key);
                    }
                }
                let owner = self
                    .pointer_owner
                    .unwrap_or_else(|| key.map_or(focused, |k| k.0));
                self.pointer_owner = Some(owner);
                self.pointer_buttons |= if matches!(event, InputEvent::PointerDown { .. }) {
                    1
                } else {
                    2
                };
                self.activate(owner);
                owner
            }
            InputEvent::PointerMove { x, y }
            | InputEvent::MouseMessage {
                message: 0x0200 | 0x020a,
                x,
                y,
                ..
            } => self
                .pointer_owner
                .or_else(|| self.at(x, y).map(|k| k.0))
                .unwrap_or(focused),
            InputEvent::PointerUp { .. } | InputEvent::MouseMessage { message: 0x205, .. } => {
                let owner = self.pointer_owner.unwrap_or(focused);
                self.pointer_buttons &= if matches!(event, InputEvent::PointerUp { .. }) {
                    !1
                } else {
                    !2
                };
                if self.pointer_buttons == 0 {
                    self.pointer_owner = None;
                }
                owner
            }
            _ => focused,
        };
        self.input.push_back((owner, event));
        owner
    }
    pub fn queue_keyboard(&mut self, event: InputEvent, focused: u32) -> u32 {
        if let Some((vk, down)) = event.key_edge() {
            if let Some((owner, event)) = self.hotkey_input(vk, down, focused) {
                self.input.push_back((owner, event));
                return owner;
            }
        }
        let owner = match event {
            InputEvent::KeyDown { vk } => *self.key_owners.entry(vk).or_insert(focused),
            InputEvent::KeyUp { vk } => self.key_owners.remove(&vk).unwrap_or(focused),
            _ => focused,
        };
        self.input.push_back((owner, event));
        owner
    }
    pub fn pending_inputs(&self) -> usize {
        self.input.len()
    }

    pub fn drain(&mut self, pid: u32, pending: &mut VecDeque<InputEvent>) {
        self.input.retain(|(owner, event)| {
            if *owner == pid {
                pending.push_back(*event);
                false
            } else {
                true
            }
        });
    }
    pub fn compose(&mut self) -> Result<Option<ComposedFrame>, String> {
        if self.composed_revision == self.revision {
            return Ok(None);
        }
        self.composed_revision = self.revision;
        let Some(first) = self.frames.values().next() else {
            return Ok(None);
        };
        let logical = first.logical;
        let scale = self
            .frames
            .values()
            .map(|f| {
                f.image[0]
                    .div_ceil(logical[0])
                    .max(f.image[1].div_ceil(logical[1]))
            })
            .max()
            .unwrap_or(1)
            .max(1);
        let image = [
            logical[0]
                .checked_mul(scale)
                .ok_or("CE desktop size overflow")?,
            logical[1]
                .checked_mul(scale)
                .ok_or("CE desktop size overflow")?,
        ];
        let length = (image[0] as usize)
            .checked_mul(image[1] as usize)
            .and_then(|n| n.checked_mul(4))
            .filter(|n| *n <= 256 * 1024 * 1024)
            .ok_or("CE desktop image is too large")?;
        let bg = crate::kernel::framebuffer::rgb565_to_rgba8888(
            crate::kernel::framebuffer::colorref_to_rgb565(windowing::system_color(1)),
        )
        .to_le_bytes();
        let mut rgba: Vec<u8> = (0..length / 4).flat_map(|_| bg).collect();
        for &key in &self.order {
            let frame = &self.frames[&key.0];
            let Some(layer) = self.layer(key) else {
                continue;
            };
            if layer.kind == LayerKind::PendingOverlay {
                continue;
            }
            let (x, y, w, h) = layer.bounds;
            let bounds = [x, y, x.saturating_add(w), y.saturating_add(h)];
            let to_pixels = |[l, t, r, b]: [i32; 4]| {
                let scale_axis = |value, extent| {
                    (i64::from(value) * i64::from(scale)).clamp(0, i64::from(extent)) as usize
                };
                [
                    scale_axis(l, image[0]),
                    scale_axis(t, image[1]),
                    scale_axis(r, image[0]),
                    scale_axis(b, image[1]),
                ]
            };
            let [left, top, right, bottom] = to_pixels(bounds);
            if left >= right || top >= bottom {
                continue;
            }
            if let Some(overlay) = &layer.image {
                for row in top..bottom {
                    let sy = sample(
                        i64::try_from(row).unwrap() - i64::from(y) * i64::from(scale),
                        overlay.height,
                        h as u64 * u64::from(scale),
                    );
                    for column in left..right {
                        let sx = sample(
                            i64::try_from(column).unwrap() - i64::from(x) * i64::from(scale),
                            overlay.width,
                            w as u64 * u64::from(scale),
                        );
                        let offset = (row * image[0] as usize + column) * 4;
                        let background = rgba[offset..offset + 4].try_into().unwrap();
                        rgba[offset..offset + 4].copy_from_slice(
                            &overlay.pixel_over_rgba(sy * overlay.width as usize + sx, background),
                        );
                    }
                }
                continue;
            }
            let mut draw = |piece| {
                let [left, top, right, bottom] = to_pixels(piece);
                for row in top..bottom {
                    let dst = (row * image[0] as usize + left) * 4;
                    if frame.image == image {
                        rgba[dst..dst + (right - left) * 4]
                            .copy_from_slice(&frame.rgba[dst..dst + (right - left) * 4]);
                    } else {
                        let sy = sample(row as i64, frame.image[1], u64::from(image[1]));
                        for column in left..right {
                            let sx = sample(column as i64, frame.image[0], u64::from(image[0]));
                            let src = (sy * frame.image[0] as usize + sx) * 4;
                            let target = dst + (column - left) * 4;
                            rgba[target..target + 4].copy_from_slice(&frame.rgba[src..src + 4]);
                        }
                    }
                }
            };
            if let Some(region) = self.window_region(key) {
                for piece in window_aux::clipped_region(region, (x, y), bounds) {
                    draw(piece);
                }
            } else {
                draw(bounds);
            }
        }
        // GWES draws the outline over the entire desktop, independently of
        // which process owns the pixels underneath.
        let scale = scale as usize;
        let stride = image[0] as usize * 4;
        for borders in self.frames.values().filter_map(|f| f.window_outline) {
            for [left, top, right, bottom] in borders {
                for row in top as usize * scale..bottom as usize * scale {
                    let start = row * stride + left as usize * scale * 4;
                    let end = row * stride + right as usize * scale * 4;
                    for pixel in rgba[start..end].chunks_exact_mut(4) {
                        for component in &mut pixel[..3] {
                            *component = !*component;
                        }
                    }
                }
            }
        }
        if self.last_size != image || self.last_pixels != rgba {
            self.last_size = image;
            self.last_pixels.clone_from(&rgba);
            self.image_revision = crate::kernel::framebuffer::next_image_identity();
            self.images.record_image_update();
        }
        let focused = self.frames.get(&self.focus).unwrap_or(first);
        Ok(Some(ComposedFrame {
            logical,
            image,
            rgba,
            text_input: focused.text_input,
            stats: focused.stats.with_image_updates_from(&self.images),
            image_revision: self.image_revision,
        }))
    }
}

/// Clip coordinates before sampling; u128 also prevents 32-bit host overflow.
fn sample(offset: i64, pixels: u32, extent: u64) -> usize {
    (offset as u128 * u128::from(pixels) / u128::from(extent)) as usize
}
#[cfg(test)]
mod tests {
    use super::*;
    type TestLayer = (u64, (i32, i32, i32, i32), LayerKind);
    fn frame(color: u8, layers: &[TestLayer]) -> ProcessFrame {
        ProcessFrame {
            window_outline: None,
            window_regions: WindowRegions::new(),
            hotkeys: Vec::new(),
            all_keys: false,
            logical: [8, 6],
            image: [8, 6],
            rgba: vec![color; 8 * 6 * 4].into(),
            layers: layers
                .iter()
                .map(|&(id, bounds, kind)| Layer {
                    id,
                    bounds,
                    kind,
                    image: None,
                })
                .collect(),
            text_input: false,
            console_owner: None,
            stats: PresentationStats::default(),
        }
    }

    #[test]
    fn shaped_topmost_window_preserves_background_and_hit_testing() {
        let mut desktop = Desktop::default();
        desktop
            .publish(1, frame(20, &[(1, (0, 0, 8, 6), LayerKind::Desktop)]))
            .unwrap();
        let mut shaped = frame(200, &[(2, (2, 1, 4, 4), LayerKind::Topmost)]);
        shaped
            .window_regions
            .insert(2, vec![[0, 0, 1, 4], [1, 2, 3, 3]]);
        desktop.publish(2, shaped).unwrap();
        let image = desktop.compose().unwrap().unwrap().rgba;
        assert_eq!(image[(8 + 2) * 4], 200);
        assert_eq!(image[(8 + 3) * 4], 20);
        assert_eq!(desktop.at(2, 1), Some((2, 2)));
        assert_eq!(desktop.at(3, 1), Some((1, 1)));
    }

    #[test]
    fn pointer_decoration_stays_above_the_taskbar_without_taking_clicks() {
        let mut desktop = Desktop::default();
        desktop
            .publish(
                2,
                frame(200, &[(2, (2, 4, 3, 2), LayerKind::InputDecoration)]),
            )
            .unwrap();
        desktop
            .publish(1, frame(20, &[(1, (0, 5, 8, 1), LayerKind::Topmost)]))
            .unwrap();
        let image = desktop.compose().unwrap().unwrap().rgba;
        assert_eq!(image[(8 * 5 + 2) * 4], 200);
        assert_eq!(desktop.queue(InputEvent::PointerDown { x: 2, y: 5 }, 2), 1);
    }

    #[test]
    fn focused_capture_prevents_background_hotkey_interception() {
        let mut desktop = Desktop::default();
        let mut background = frame(20, &[]);
        background.hotkeys.push(HotKey {
            window: 2,
            thread: 0,
            id: 8,
            modifiers: 0,
            key: 0xc1,
        });
        desktop.publish(2, background).unwrap();
        let mut foreground = frame(21, &[]);
        foreground.all_keys = true;
        desktop.publish(1, foreground).unwrap();
        let down = InputEvent::KeyDown { vk: 0xc1 };
        assert_eq!(desktop.queue_keyboard(down, 1), 1);
        assert_eq!(desktop.queue_keyboard(InputEvent::KeyUp { vk: 0xc1 }, 1), 1);
        desktop.publish(1, frame(22, &[])).unwrap();
        assert_eq!(desktop.queue_keyboard(down, 1), 2);
    }

    #[test]
    fn desktop_hotkey_reports_both_edges_when_keyup_is_requested() {
        let mut desktop = Desktop::default();
        let mut background = frame(20, &[]);
        let registration = HotKey {
            window: 2,
            thread: 0,
            id: 8,
            modifiers: window_aux::MOD_KEYUP,
            key: 0x0d,
        };
        background.hotkeys.push(registration);
        desktop.publish(2, background).unwrap();
        desktop.activate(1);
        assert_eq!(desktop.queue(InputEvent::KeyDown { vk: 0x0d }, 1), 2);
        assert_eq!(desktop.queue(InputEvent::KeyUp { vk: 0x0d }, 1), 2);
        let mut queue = VecDeque::new();
        desktop.drain(2, &mut queue);
        assert_eq!(
            queue,
            VecDeque::from([
                InputEvent::HotKey {
                    registration,
                    down: true,
                    notify: true
                },
                InputEvent::HotKey {
                    registration,
                    down: false,
                    notify: true
                },
            ]),
        );
        assert_eq!(registration.message(true).3, 0x000d_0000);
        assert_eq!(registration.message(false).3, 0x000d_1000);
    }

    #[test]
    fn desktop_hotkey_reaches_its_owner_without_changing_focus() {
        let mut desktop = Desktop::default();
        desktop
            .publish(1, frame(20, &[(1, (0, 0, 8, 6), LayerKind::Desktop)]))
            .unwrap();
        let mut background = frame(200, &[]);
        let registration = HotKey {
            window: 2,
            thread: 0,
            id: 8,
            modifiers: 2,
            key: 0x27,
        };
        background.hotkeys.push(registration);
        desktop.publish(2, background).unwrap();
        desktop.activate(1);
        assert_eq!(desktop.queue(InputEvent::KeyDown { vk: 0x11 }, 1), 1);
        assert_eq!(desktop.queue(InputEvent::KeyDown { vk: 0x27 }, 1), 2);
        assert_eq!(desktop.queue(InputEvent::KeyUp { vk: 0x11 }, 1), 1);
        assert_eq!(desktop.queue(InputEvent::KeyUp { vk: 0x27 }, 1), 2);
        assert_eq!(desktop.focused_process(), 1);
        let mut queue = VecDeque::new();
        desktop.drain(2, &mut queue);
        assert_eq!(
            queue,
            VecDeque::from([
                InputEvent::HotKey {
                    registration,
                    down: true,
                    notify: true
                },
                InputEvent::HotKey {
                    registration,
                    down: false,
                    notify: false
                },
            ])
        );
    }

    #[test]
    fn window_outline_inverts_the_composed_pixels_without_taking_input() {
        let mut desktop = Desktop::default();
        let mut owner = frame(20, &[(1, (0, 0, 8, 6), LayerKind::Desktop)]);
        owner.window_outline = Some([[4, 3, 5, 4], [0; 4], [0; 4], [0; 4]]);
        desktop.publish(1, owner.clone()).unwrap();
        desktop
            .publish(2, frame(200, &[(2, (0, 0, 8, 6), LayerKind::Window)]))
            .unwrap();
        assert_eq!(desktop.at(4, 3), Some((2, 2)));
        assert_eq!(
            desktop.compose().unwrap().unwrap().rgba[(3 * 8 + 4) * 4],
            55
        );
        owner.window_outline = None;
        desktop.publish(1, owner).unwrap();
        assert_eq!(
            desktop.compose().unwrap().unwrap().rgba[(3 * 8 + 4) * 4],
            200
        );
    }
    #[test]
    fn pending_popup_keeps_input_without_covering_the_foreground_window() {
        let mut desktop = Desktop::default();
        desktop
            .publish(
                1,
                frame(
                    20,
                    &[
                        (1, (0, 0, 8, 6), LayerKind::Desktop),
                        (2, (3, 2, 4, 3), LayerKind::PendingOverlay),
                    ],
                ),
            )
            .unwrap();
        desktop
            .publish(2, frame(200, &[(1, (0, 0, 8, 6), LayerKind::Window)]))
            .unwrap();
        desktop.activate(2);
        assert_eq!(desktop.at(4, 3), Some((1, 2)));
        assert_eq!(
            desktop.compose().unwrap().unwrap().rgba[(3 * 8 + 4) * 4],
            200
        );

        desktop
            .publish(1, frame(20, &[(2, (3, 2, 4, 3), LayerKind::Overlay)]))
            .unwrap();
        assert_eq!(desktop.at(4, 3), Some((1, 2)));
        assert_eq!(
            desktop.compose().unwrap().unwrap().rgba[(3 * 8 + 4) * 4],
            20
        );
    }

    #[test]
    fn child_window_preserves_explorer_and_taskbar_and_exit_removes_its_pixels() {
        let mut desktop = Desktop::default();
        desktop
            .publish(
                1,
                frame(
                    20,
                    &[
                        (1, (0, 0, 8, 6), LayerKind::Window),
                        (2, (0, 5, 8, 1), LayerKind::Topmost),
                    ],
                ),
            )
            .unwrap();
        desktop
            .publish(2, frame(200, &[(1, (2, 1, 4, 5), LayerKind::Window)]))
            .unwrap();
        desktop.activate(2);
        let combined = desktop.compose().unwrap().unwrap();
        assert_eq!(combined.rgba[(2 * 8 + 3) * 4], 200);
        assert_eq!(combined.rgba[0], 20);
        assert_eq!(combined.rgba[(5 * 8 + 3) * 4], 20);
        desktop.remove(2, 1);
        assert!(desktop
            .compose()
            .unwrap()
            .unwrap()
            .rgba
            .iter()
            .all(|p| *p == 20));
    }
    #[test]
    fn start_and_background_repaints_do_not_raise_explorer_over_blankapp() {
        let mut d = Desktop::default();
        let explorer = frame(
            20,
            &[
                (1, (0, 0, 8, 6), LayerKind::Window),
                (2, (0, 5, 8, 1), LayerKind::Topmost),
            ],
        );
        d.publish(1, explorer.clone()).unwrap();
        d.publish(2, frame(200, &[(1, (2, 1, 4, 4), LayerKind::Window)]))
            .unwrap();
        assert_eq!(d.queue(InputEvent::PointerDown { x: 3, y: 5 }, 2), 1);
        d.queue(InputEvent::PointerUp { x: 3, y: 5 }, 1);
        d.publish(1, explorer).unwrap();
        assert_eq!(d.compose().unwrap().unwrap().rgba[(2 * 8 + 3) * 4], 200);
    }
    #[test]
    fn right_click_targets_the_hit_process_and_keeps_mixed_button_capture() {
        let mut d = Desktop::default();
        d.publish(1, frame(20, &[(1, (0, 0, 8, 6), LayerKind::Window)]))
            .unwrap();
        d.publish(2, frame(200, &[(1, (2, 1, 4, 4), LayerKind::Window)]))
            .unwrap();
        d.activate(1);
        let mouse = |message, x, y| InputEvent::MouseMessage {
            message,
            x,
            y,
            data: 0,
        };
        assert_eq!(d.queue(mouse(0x0200, 3, 2), 1), 2);
        assert_eq!(d.queue(mouse(0x020a, 3, 2), 1), 2);
        assert_eq!(d.focus, 1);
        assert_eq!(d.queue(mouse(0x0204, 3, 2), 1), 2);
        assert_eq!(d.queue(InputEvent::PointerDown { x: 0, y: 0 }, 1), 2);
        assert_eq!(d.queue(mouse(0x0205, 0, 0), 1), 2);
        assert_eq!(d.queue(InputEvent::PointerMove { x: 0, y: 0 }, 1), 2);
        assert_eq!(d.queue(InputEvent::PointerUp { x: 0, y: 0 }, 1), 2);
        assert_eq!(d.queue(mouse(0x0204, 0, 0), 2), 1);
        assert_eq!(d.queue(mouse(0x0205, 0, 0), 2), 1);
        assert_eq!(d.pointer_buttons, 0);
        assert!(d.pointer_owner.is_none());
    }

    #[test]
    fn drag_and_key_releases_stay_with_their_original_process() {
        let mut d = Desktop::default();
        d.publish(1, frame(20, &[(1, (0, 0, 8, 6), LayerKind::Window)]))
            .unwrap();
        d.publish(2, frame(200, &[(1, (2, 1, 4, 4), LayerKind::Window)]))
            .unwrap();
        d.activate(2);
        assert_eq!(d.queue(InputEvent::KeyDown { vk: 65 }, 2), 2);
        assert_eq!(d.queue(InputEvent::PointerDown { x: 3, y: 2 }, 2), 2);
        assert_eq!(d.queue(InputEvent::PointerMove { x: 0, y: 0 }, 2), 2);
        assert_eq!(d.queue(InputEvent::PointerUp { x: 0, y: 0 }, 2), 2);
        assert_eq!(d.queue(InputEvent::PointerDown { x: 0, y: 0 }, 2), 1);
        assert_eq!(d.queue(InputEvent::KeyUp { vk: 65 }, 1), 2);
        let mut input = VecDeque::new();
        d.drain(2, &mut input);
        assert_eq!(input.len(), 5);
    }
    #[test]
    fn a_child_keyboard_owns_pixels_and_clicks_outside_its_dialog() {
        let mut desktop = Desktop::default();
        desktop
            .publish(1, frame(20, &[(1, (0, 0, 8, 6), LayerKind::Window)]))
            .unwrap();
        desktop
            .publish(
                2,
                frame(
                    200,
                    &[
                        (1, (2, 1, 4, 3), LayerKind::Window),
                        (4 << 32, (0, 3, 8, 3), LayerKind::Overlay),
                    ],
                ),
            )
            .unwrap();
        desktop.activate(2);
        assert_eq!(
            desktop.compose().unwrap().unwrap().rgba[(5 * 8 + 7) * 4],
            200
        );
        assert_eq!(desktop.queue(InputEvent::PointerDown { x: 7, y: 5 }, 1), 2);
        assert_eq!(desktop.queue(InputEvent::PointerUp { x: 7, y: 5 }, 1), 2);
        desktop
            .publish(2, frame(200, &[(1, (2, 1, 4, 3), LayerKind::Window)]))
            .unwrap();
        assert_eq!(desktop.focused_process(), 2);
        let combined = desktop.compose().unwrap().unwrap();
        assert_eq!(combined.rgba[(2 * 8 + 3) * 4], 200);
        assert_eq!(combined.rgba[(5 * 8 + 7) * 4], 20);
    }
    #[test]
    fn unchanged_repaint_keeps_image_identity_and_high_density_child_pixels() {
        let mut d = Desktop::default();
        let root = frame(20, &[(1, (0, 0, 8, 6), LayerKind::Window)]);
        d.publish(1, root.clone()).unwrap();
        let before = d.compose().unwrap().unwrap().image_revision;
        d.publish(1, root).unwrap();
        assert_eq!(d.compose().unwrap().unwrap().image_revision, before);
        let mut child = frame(200, &[(1, (2, 1, 4, 4), LayerKind::Window)]);
        child.image = [16, 12];
        child.rgba = vec![200; 16 * 12 * 4].into();
        d.publish(2, child).unwrap();
        let combined = d.compose().unwrap().unwrap();
        assert_eq!(combined.image, [16, 12]);
        assert_eq!(combined.rgba[(4 * 16 + 6) * 4], 200);
        assert_eq!(combined.rgba[0], 20);
    }
    #[test]
    fn windowless_cmd_child_keeps_console_pixels_text_focus_and_explorer_taskbar() {
        let mut desktop = Desktop::default();
        desktop
            .publish(
                1,
                frame(
                    20,
                    &[
                        (1, (0, 0, 8, 6), LayerKind::Desktop),
                        (2, (0, 5, 8, 1), LayerKind::Topmost),
                    ],
                ),
            )
            .unwrap();
        let mut console = frame(100, &[(1, (1, 1, 6, 4), LayerKind::Window)]);
        console.text_input = true;
        console.console_owner = Some(2);
        desktop.publish(2, console).unwrap();
        desktop.activate(2);
        let before = desktop.compose().unwrap().unwrap();
        let mut child = frame(0, &[]);
        child.console_owner = Some(2);
        desktop.publish(3, child).unwrap();
        desktop.activate(3);
        assert_eq!(desktop.focused_process(), 2);
        let combined = desktop.compose().unwrap().unwrap();
        assert!(combined.text_input);
        assert_eq!(combined.rgba, before.rgba);
        assert_eq!(combined.image_revision, before.image_revision);
        assert_eq!(desktop.queue(InputEvent::Text { character: 'Ж' }, 3), 2);
        let mut input = VecDeque::new();
        desktop.drain(2, &mut input);
        assert_eq!(input.pop_front(), Some(InputEvent::Text { character: 'Ж' }));
        assert_eq!(desktop.queue(InputEvent::PointerDown { x: 2, y: 5 }, 3), 1);
        assert_eq!(desktop.queue(InputEvent::PointerUp { x: 2, y: 5 }, 3), 1);
        desktop.activate(3);
        desktop.remove(3, 2);
        assert_eq!(desktop.focused_process(), 2);
        assert_eq!(desktop.compose().unwrap().unwrap().rgba, before.rgba);
    }
}

#[cfg(test)]
mod overlay_tests {
    use super::*;
    fn frame(color: u8, id: u64, bounds: (i32, i32, i32, i32), kind: LayerKind) -> ProcessFrame {
        let rgba: Vec<_> = (0..48).flat_map(|_| [color, color, color, 255]).collect();
        ProcessFrame {
            window_outline: None,
            window_regions: WindowRegions::new(),
            hotkeys: Vec::new(),
            all_keys: false,
            logical: [8, 6],
            image: [8, 6],
            rgba: rgba.into(),
            layers: vec![Layer {
                id,
                bounds,
                kind,
                image: None,
            }],
            text_input: false,
            console_owner: None,
            stats: Default::default(),
        }
    }
    #[test]
    fn transparent_drag_blends_with_other_process_pixels_instead_of_its_own_background() {
        let mut desktop = Desktop::default();
        let mut source = frame(10, 1, (0, 0, 8, 6), LayerKind::Desktop);
        let mut image = crate::kernel::imaging::Image::new(2, 1).unwrap();
        image.pixels.fill(0x07e0);
        image.alpha[1] = 0;
        source.layers.push(Layer {
            id: 5 << 32,
            bounds: (3, 2, 2, 1),
            kind: LayerKind::Overlay,
            image: Some(Arc::new(image)),
        });
        desktop.publish(1, source).unwrap();
        desktop
            .publish(2, frame(200, 2, (2, 1, 4, 4), LayerKind::Window))
            .unwrap();
        let frame = desktop.compose().unwrap().unwrap();
        let at = |x: usize, y: usize| (y * 8 + x) * 4;
        assert_eq!(&frame.rgba[at(3, 2)..at(3, 2) + 4], &[0, 255, 0, 255]);
        assert_eq!(&frame.rgba[at(4, 2)..at(4, 2) + 4], &[200, 200, 200, 255]);
    }
}
