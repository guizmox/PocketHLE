//! Small controller-operated text panel for the resident Gizmondo shell.
//! Application text and address lookup remain guest-owned.
use crate::{font, gdi::Surface};
pub const HWND: u32 = 0xdead6f00;
const KEYS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 .-'";
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ShellKeyboard {
    pub(crate) visible: bool,
    /// WinCE SIP request, independent of the Gizmondo shell protocol.
    pub(crate) sip: bool,
    /// Original CE6 Explorer reserves a panel rectangle above its taskbar.
    #[serde(skip)]
    pub(crate) default_sip_rect: Option<[i32; 4]>,
    pub(crate) pointer_captured: bool,
    /// Touch highlight, independent of the controller selection.
    pub(crate) pressed_key: Option<usize>,
    pub(crate) rotation: u8,
    pub(crate) requested: bool,
    pub(crate) target: u32,
    pub(crate) selection: usize,
    /// Sticky case selection for the PocketPC SIP only.
    pub(crate) lowercase: bool,
    pub(crate) shift: bool,
    pub(crate) control: bool,
    pub(crate) symbols: bool,
    pub(crate) accents: bool,
}
impl Default for ShellKeyboard {
    fn default() -> Self {
        Self {
            visible: false,
            sip: false,
            default_sip_rect: None,
            pointer_captured: false,
            pressed_key: None,
            rotation: 0,
            requested: false,
            target: 0,
            selection: 0,
            lowercase: true,
            shift: false,
            control: false,
            symbols: false,
            accents: false,
        }
    }
}
impl ShellKeyboard {
    pub fn visible(&self) -> bool {
        self.visible
    }
    pub fn requested(&self) -> bool {
        self.requested
    }
    pub fn target(&self) -> u32 {
        self.target
    }
    pub fn sip(&self) -> bool {
        self.sip
    }
    pub fn rotation(&self) -> u8 {
        self.rotation
    }
    pub fn pointer_captured(&self) -> bool {
        self.pointer_captured
    }
    pub fn default_sip_rect(&self) -> Option<[i32; 4]> {
        self.default_sip_rect
    }

    /// Focus can arrive after the shell's show request. Keep the last target
    /// while a modal window temporarily suppresses the panel.
    pub fn resolve_focus(&mut self, target: u32, blocked: bool) -> bool {
        if !self.requested {
            return false;
        }
        let previous = self.visible;
        self.retarget(target);
        self.visible = target != 0 && !blocked;
        previous != self.visible
    }

    pub fn retarget(&mut self, target: u32) {
        if target != 0 {
            self.target = target;
        }
    }

    pub fn request_shell(&mut self, show: bool) {
        self.requested = show;
        if !show {
            self.visible = false;
        }
    }

    pub fn open_shell(&mut self, target: u32) -> bool {
        if target == 0 {
            return false;
        }
        self.requested = true;
        self.resolve_focus(target, false);
        true
    }

    pub fn request_sip(&mut self, show: bool) {
        self.sip = show;
        self.requested = show;
        self.visible = false;
    }

    pub fn focus_edit(&mut self, hwnd: u32) {
        self.target = hwnd;
        self.sip = true;
        self.requested = true;
    }

    pub fn rotate(&mut self, turns: u8) {
        self.rotation = turns % 4;
    }

    pub fn update_sip_rect(&mut self, rect: [i32; 4]) -> bool {
        self.default_sip_rect.replace(rect) != Some(rect)
    }

    /// Done hides the panel on pointer down. Consume the matching up even
    /// after dismissal so the underlying application never receives it.
    pub fn press(&mut self, x: i32, y: i32, w: i32, h: i32) -> Option<u32> {
        let ch = self.tap(x, y, w, h)?;
        self.pointer_captured = true;
        Some(ch)
    }
    pub fn release_pointer(&mut self) {
        self.pointer_captured = false;
        self.pressed_key = None;
    }

    #[cfg(feature = "test-support")]
    pub fn fixture_panel(&mut self, visible: bool, sip: bool, target: u32) {
        self.visible = visible;
        self.sip = sip;
        self.target = target;
    }

    #[cfg(feature = "test-support")]
    pub fn pressed_key(&self) -> Option<usize> {
        self.pressed_key
    }
    #[cfg(feature = "test-support")]
    pub fn lowercase(&self) -> bool {
        self.lowercase
    }

    /// Same geometry as render; last row supplies delete and dismiss.
    pub fn tap(&mut self, x: i32, y: i32, w: i32, h: i32) -> Option<u32> {
        if self.sip {
            return crate::classic_sip::tap(self, x, y, w, h);
        }
        self.pressed_key = None;
        let height = Self::panel_height(h);
        let top = h - height;
        if x < 0 || x >= w || y < top || y >= h {
            return None;
        }
        if y >= h - 28 {
            return Some(if x < w / 2 { 8 } else { 0 });
        }
        let col = x / (w / 10).max(1);
        let row = (y - top - 6) / ((height - 35) / 4).max(1);
        if y < top + 6 || col >= 10 || !(0..4).contains(&row) {
            return Some(u32::MAX);
        }
        let i = (row * 10 + col) as usize;
        if i >= KEYS.len() {
            return Some(u32::MAX);
        }
        self.selection = i;
        self.pressed_key = Some(i);
        Some(self.character())
    }
    pub fn navigate(&mut self, vk: u32) {
        let columns = 10;
        self.selection = match vk {
            0x25 => self.selection.saturating_sub(1),
            0x27 => (self.selection + 1).min(KEYS.len() - 1),
            0x26 => self.selection.saturating_sub(columns),
            0x28 => (self.selection + columns).min(KEYS.len() - 1),
            _ => self.selection,
        };
    }
    pub fn character(&self) -> u32 {
        let ch = KEYS[self.selection.min(KEYS.len() - 1)];
        if self.sip && self.lowercase {
            ch.to_ascii_lowercase() as u32
        } else {
            ch as u32
        }
    }
    pub fn panel_height(h: i32) -> i32 {
        (h / 2).clamp(1, 128)
    }
    pub fn display_bounds(&self, w: i32, h: i32) -> (i32, i32, i32, i32) {
        if !self.sip {
            let height = Self::panel_height(h);
            return (0, h - height, w, height);
        }
        let (_, _, dw, dh) = self.display_point(0, 0, w, h);
        let [left, top, right, mut bottom] = crate::classic_sip::rect(self, dw, dh);
        if self.default_sip_rect.is_none() {
            bottom = dh;
        }
        let (left, top, right, bottom) = match self.rotation % 4 {
            1 => (top, h - right, bottom, h - left),
            2 => (w - right, h - bottom, w - left, h - top),
            3 => (w - bottom, left, w - top, right),
            _ => (left, top, right, bottom),
        };
        (left, top, (right - left).max(0), (bottom - top).max(0))
    }
    pub fn display_point(&self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
        match self.rotation % 4 {
            1 => (h - 1 - y, x, h, w),
            2 => (w - 1 - x, h - 1 - y, w, h),
            3 => (y, w - 1 - x, h, w),
            _ => (x, y, w, h),
        }
    }
    pub fn render(&self, surf: &mut Surface<'_>) {
        if !self.sip || self.rotation.is_multiple_of(4) {
            self.render_panel(surf);
            return;
        }
        if !self.visible {
            return;
        }
        let (w, h) = surf.dimensions();
        let (_, _, dw, dh) = self.display_point(0, 0, w as i32, h as i32);
        let mut bitmap = crate::gdi::Bitmap::new(dw as u32, dh as u32);
        self.render_panel(&mut Surface::Bitmap(&mut bitmap));
        let [left, top, right, mut bottom] = crate::classic_sip::rect(self, dw, dh);
        if self.default_sip_rect.is_none() {
            bottom = dh;
        }
        for y in top..bottom {
            for x in left..right {
                let (gx, gy) = match self.rotation % 4 {
                    1 => (y, h as i32 - 1 - x),
                    2 => (w as i32 - 1 - x, h as i32 - 1 - y),
                    _ => (w as i32 - 1 - y, x),
                };
                let i = ((y * dw + x) * 2) as usize;
                surf.put_pixel(
                    gx,
                    gy,
                    u16::from_le_bytes([bitmap.pixels[i], bitmap.pixels[i + 1]]),
                );
            }
        }
    }
    fn render_panel(&self, surf: &mut Surface<'_>) {
        if !self.visible {
            return;
        }
        if self.sip {
            crate::classic_sip::render(self, surf);
            return;
        }
        let (w, h) = surf.dimensions();
        let w = w as i32;
        let h = h as i32;
        let height = if self.sip {
            Self::panel_height(h)
        } else {
            160.min(h)
        };
        let top = h - height;
        let cell_w = (w / 10).max(1);
        let cell_h = ((height - 35) / 4).max(1);
        surf.fill_rect(0, top, w, height, 0x2104);
        for (i, ch) in KEYS.iter().enumerate() {
            let x = (i % 10) as i32 * cell_w;
            let y = top + 6 + (i / 10) as i32 * cell_h;
            let selected = if self.sip {
                self.pointer_captured && self.pressed_key == Some(i)
            } else {
                i == self.selection
            };
            surf.fill_rect(
                x + 1,
                y,
                cell_w - 2,
                cell_h - 2,
                if selected { 0x001f } else { 0xc618 },
            );
            if *ch == b' ' {
                font::draw_str(
                    surf,
                    x + (cell_w - 12) / 2,
                    y + (cell_h - 8) / 2,
                    "SP",
                    if selected { 0xffff } else { 0 },
                );
            } else {
                font::draw_char(
                    surf,
                    x + (cell_w - 6) / 2,
                    y + (cell_h - 8) / 2,
                    if self.sip && self.lowercase {
                        ch.to_ascii_lowercase() as char
                    } else {
                        *ch as char
                    },
                    if selected { 0xffff } else { 0 },
                );
            }
        }
        if self.sip {
            let case_label = if self.lowercase { "ABC" } else { "abc" };
            for (index, label) in [case_label, "Delete", "Done"].into_iter().enumerate() {
                let x = w * index as i32 / 3;
                let button_w = w * (index as i32 + 1) / 3 - x;
                surf.fill_rect(x + 1, h - 27, button_w - 2, 26, 0x8410);
                font::draw_str(
                    surf,
                    x + (button_w - label.len() as i32 * 6) / 2,
                    h - 18,
                    label,
                    0xffff,
                );
            }
            return;
        }
        font::draw_str(surf, 3, h - 22, "Play: type  A: delete  B: done", 0xffff);
        font::draw_str(surf, 3, h - 11, "Soft1: field  Soft2: close", 0xffff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sip_taps_match_key_cells_and_do_not_claim_application_area() {
        let mut k = ShellKeyboard::default();
        assert_eq!(k.tap(10, 100, 240, 320), None);
        assert_eq!(k.tap(10, 202, 240, 320), Some('A' as u32));
        assert_eq!(k.tap(35, 202, 240, 320), Some('B' as u32));
        assert_eq!(k.tap(10, 310, 240, 320), Some(8));
        assert_eq!(k.tap(200, 310, 240, 320), Some(0));
        assert_eq!(k.tap(240, 310, 240, 320), None);
    }
}

#[cfg(test)]
mod rotation_tests {
    use super::*;
    #[test]
    fn every_rotation_maps_the_whole_panel_and_its_keys() {
        for (w, h) in [(240, 320), (320, 240), (480, 640), (480, 800)] {
            for rotation in 0..4 {
                let mut k = ShellKeyboard {
                    sip: true,
                    visible: true,
                    rotation,
                    ..Default::default()
                };
                let (_, _, dw, dh) = k.display_point(0, 0, w, h);
                let (dx, dy) = crate::classic_sip::key_center("q", dw, dh).unwrap();
                let (gx, gy) = match rotation {
                    1 => (dy, h - 1 - dx),
                    2 => (w - 1 - dx, h - 1 - dy),
                    3 => (w - 1 - dy, dx),
                    _ => (dx, dy),
                };
                let (x, y, _, _) = k.display_point(gx, gy, w, h);
                assert_eq!((x, y), (dx, dy));
                assert_eq!(k.tap(x, y, dw, dh), Some('q' as u32));
                let mut bitmap = crate::gdi::Bitmap::new(w as u32, h as u32);
                k.render(&mut Surface::Bitmap(&mut bitmap));
                assert!(bitmap.pixels.iter().any(|b| *b != 0));
            }
        }
    }
}

#[cfg(test)]
mod case_tests {
    use super::*;
    #[test]
    fn sip_case_toggle_preserves_selection_digits_and_gizmondo_letters() {
        let mut k = ShellKeyboard {
            sip: true,
            ..Default::default()
        };
        let tap = |k: &mut ShellKeyboard, label: &str| {
            let (x, y) = crate::classic_sip::key_center(label, 240, 320).unwrap();
            k.tap(x, y, 240, 320)
        };
        assert_eq!(tap(&mut k, "a"), Some('a' as u32));
        assert_eq!(tap(&mut k, "CAP"), Some(u32::MAX));
        assert_eq!(tap(&mut k, "a"), Some('A' as u32));
        assert_eq!(tap(&mut k, "1"), Some('1' as u32));
        assert_eq!(tap(&mut k, "CAP"), Some(u32::MAX));
        assert_eq!(tap(&mut k, "a"), Some('a' as u32));
        assert_eq!(tap(&mut k, "⌫"), Some(crate::classic_sip::VIRTUAL_KEY | 8));
        assert_eq!(k.tap(232, 312, 240, 320), Some(0));
        k.sip = false;
        k.selection = 0;
        assert_eq!(k.character(), 'A' as u32);
    }
    #[test]
    fn case_button_keeps_its_hit_target_in_every_rotation() {
        for rotation in 0..4 {
            let mut k = ShellKeyboard {
                sip: true,
                rotation,
                ..Default::default()
            };
            let (w, h) = (240, 320);
            let (_, _, dw, dh) = k.display_point(0, 0, w, h);
            let (dx, dy) = crate::classic_sip::key_center("CAP", dw, dh).unwrap();
            let (gx, gy) = match rotation {
                1 => (dy, h - 1 - dx),
                2 => (w - 1 - dx, h - 1 - dy),
                3 => (w - 1 - dy, dx),
                _ => (dx, dy),
            };
            let (x, y, _, _) = k.display_point(gx, gy, w, h);
            assert_eq!(k.tap(x, y, dw, dh), Some(u32::MAX));
            assert!(!k.lowercase);
        }
    }
}

#[cfg(test)]
mod pressed_tests {
    use super::*;
    #[test]
    fn sip_highlight_lasts_only_during_touch_but_gizmondo_keeps_selection() {
        let mut k = ShellKeyboard {
            visible: true,
            sip: true,
            ..Default::default()
        };
        let pixel = |k: &ShellKeyboard| {
            let mut bitmap = crate::gdi::Bitmap::new(240, 320);
            k.render(&mut Surface::Bitmap(&mut bitmap));
            let at = (247 * 240 + 35) * 2;
            u16::from_le_bytes(bitmap.pixels[at..at + 2].try_into().unwrap())
        };
        assert_eq!(pixel(&k), 0xffff);
        let (x, y) = crate::classic_sip::key_center("a", 240, 320).unwrap();
        k.tap(x, y, 240, 320);
        k.pointer_captured = true;
        assert_eq!(pixel(&k), 0x001f);
        k.pointer_captured = false;
        assert_eq!(pixel(&k), 0xffff);
        let (x, y) = crate::classic_sip::key_center("CAP", 240, 320).unwrap();
        k.tap(x, y, 240, 320); // Caps must not press the previous letter.
        k.pointer_captured = true;
        assert_eq!(pixel(&k), 0xffff);
        k.pointer_captured = false;
        k.sip = false;
        // Gizmondo panel starts at y=160, so its first key is at y=166.
        let mut bitmap = crate::gdi::Bitmap::new(240, 320);
        k.render(&mut Surface::Bitmap(&mut bitmap));
        let at = (168 * 240 + 3) * 2;
        assert_eq!(
            u16::from_le_bytes(bitmap.pixels[at..at + 2].try_into().unwrap()),
            0x001f
        );
    }
}

#[test]
fn deferred_focus_survives_modal_but_dismissal_cancels_the_request() {
    let mut panel = ShellKeyboard::default();
    panel.request_shell(true);
    assert!(!panel.resolve_focus(0, false));
    assert!(panel.resolve_focus(7, false));
    assert!(panel.resolve_focus(0, true));
    assert_eq!(panel.target(), 7);
    assert!(panel.resolve_focus(8, false));
    panel.request_shell(false);
    assert!(!panel.resolve_focus(9, false));
    assert!(!panel.visible());
    assert_eq!(panel.target(), 8);
}

#[test]
fn done_keeps_pointer_capture_until_release() {
    let mut panel = ShellKeyboard::default();
    assert!(panel.open_shell(7));
    assert_eq!(panel.press(200, 319, 240, 320), Some(0));
    panel.request_shell(false);
    assert!(panel.pointer_captured());
    panel.release_pointer();
    assert!(!panel.pointer_captured());
}
