//! Built-in `BUTTON`, `EDIT` and `STATIC` window controls.
//!
//! On a real device these come from the OS: `CreateWindowExW` with a
//! system class name hands back a window whose procedure lives inside
//! `coredll`. That procedure owns the control's pixels, keeps its text,
//! tracks focus, and turns stylus taps into `WM_COMMAND` notifications
//! for the parent — the application never draws a button itself.
//!
//! PocketHLE had no such procedure, so every child collapsed onto the
//! application's own `HWND` and `WndProc`. That was not merely a
//! cosmetic gap: because the child reused the parent's handle it also
//! re-entered the parent's `WM_CREATE`, which creates the children, so
//! CERF BlankApp looped creating `BUTTON`/`BUTTON`/`EDIT` forever and
//! never reached its first `WM_PAINT`.
//!
//! This module models the controls instead. Each one gets its own
//! handle, its own rectangle in parent-client coordinates, and paints
//! itself after the parent's `WM_PAINT` — the same "control owns its
//! pixels" reasoning as [`crate::StatusBar`].

pub mod bars;
mod checks;
pub mod common;
mod cursor;
pub mod doc_list;
pub mod edit;
mod edit_control;
pub mod edit_layout;
pub(crate) mod list_callbacks;
mod list_scroll;
pub mod updown;
pub use cursor::{system_cursor, system_cursor_handle, SystemCursor};

use crate::font;
use crate::gdi::Surface;
use edit::EditState;

/// Which built-in window class a control was created from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ControlClass {
    Button,
    Edit,
    Static,
    ListView,
    ListBox,
    ComboBox,
    TrackBar,
    Progress,
    Tab,
    Toolbar,
    ScrollBar,
    UpDown,
    TreeView,
    Header,
    StatusBar,
    Rebar,
}

impl ControlClass {
    /// Match a `CreateWindowExW` class name against the built-in
    /// classes. Win32 class names are case-insensitive, and apps are
    /// inconsistent about it — CERF BlankApp passes `BUTTON` and
    /// `EDIT`, MFC-generated code tends to pass `Button` / `Edit`.
    pub fn from_class_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("BUTTON") {
            Some(Self::Button)
        } else if name.eq_ignore_ascii_case("EDIT") {
            Some(Self::Edit)
        } else if name.eq_ignore_ascii_case("STATIC") {
            Some(Self::Static)
        } else if name.eq_ignore_ascii_case("LISTBOX") {
            Some(Self::ListBox)
        } else if name.eq_ignore_ascii_case("COMBOBOX") {
            Some(Self::ComboBox)
        } else if name.eq_ignore_ascii_case("msctls_progress32") {
            Some(Self::Progress)
        } else if name.eq_ignore_ascii_case("msctls_trackbar32") {
            Some(Self::TrackBar)
        } else if name.eq_ignore_ascii_case("ToolbarWindow32") {
            Some(Self::Toolbar)
        } else if name.eq_ignore_ascii_case("SCROLLBAR") {
            Some(Self::ScrollBar)
        } else if name.eq_ignore_ascii_case("msctls_statusbar32") {
            Some(Self::StatusBar)
        } else if name.eq_ignore_ascii_case("ReBarWindow32") {
            Some(Self::Rebar)
        } else if name.eq_ignore_ascii_case("SysTreeView32") {
            Some(Self::TreeView)
        } else if name.eq_ignore_ascii_case("SysHeader32") {
            Some(Self::Header)
        } else if name.eq_ignore_ascii_case("msctls_updown32") {
            Some(Self::UpDown)
        } else if name.eq_ignore_ascii_case("SysTabControl32") {
            Some(Self::Tab)
        } else if name.eq_ignore_ascii_case("SysListView32") {
            Some(Self::ListView)
        } else {
            None
        }
    }
}

/// `BS_*` button type, held in the low nibble of a `BUTTON`'s style.
const BS_TYPE_MASK: u32 = 0x000F;
const BS_DEFPUSHBUTTON: u32 = 0x0001;
const BS_CHECKBOX: u32 = 0x0002;
const BS_MULTILINE: u32 = 0x2000;
const BS_AUTOCHECKBOX: u32 = 0x0003;
const BS_RADIOBUTTON: u32 = 0x0004;
const BS_3STATE: u32 = 0x0005;
const BS_AUTO3STATE: u32 = 0x0006;
/// `BS_GROUPBOX` — not a button at all: an etched frame with its
/// caption let into the top-left of the border. Solitaire's Options
/// dialog uses three (Draw, Scoring, Card back), each enclosing the
/// radio buttons it labels.
const BS_GROUPBOX: u32 = 0x0007;
const BS_AUTORADIOBUTTON: u32 = 0x0009;

/// `IDOK`, reported when the caption bar's OK box is tapped.
pub const IDOK: u32 = 1;
/// Standard cancel command understood by the dialog manager.
pub const IDCANCEL: u32 = 2;

/// `WS_VISIBLE`.
const WS_VISIBLE: u32 = 0x1000_0000;
/// `WS_DISABLED`.
const WS_DISABLED: u32 = 0x0800_0000;

/// A dialog window that owns controls, positioned in screen space.
///
/// Dialogs built from a `DLGTEMPLATE` are containers: the template gives
/// the panel a rectangle and every item a rectangle *inside* it. Keeping
/// the panel here — rather than flattening its children to screen
/// coordinates at creation — is what lets the application move the whole
/// thing afterwards, which Solitaire does: it reads the panel's width
/// back with `GetWindowRect` and `SetWindowPos`es it against the right
/// edge of the screen.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DialogPanel {
    pub hwnd: u32,
    /// Window origin, relative to the parent for embedded classic dialogs.
    /// Children are laid out inside the client area.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub visible: bool,
    /// `WS_BORDER` — the one-pixel black frame around the panel.
    pub border: bool,
    /// Title shown in the caption bar, for a dialog that has one.
    ///
    /// `None` is a bare panel — Solitaire's button strip is a
    /// `WS_CHILD` dialog with no caption, and drawing one over the card
    /// table would be wrong. `Some` adds the Windows CE chrome: a
    /// coloured bar above the client area carrying the OK box.
    pub caption: Option<String>,
    /// Shell-managed fullscreen captions share the PocketPC navigation strip.
    /// None retains ordinary popup/dialog caption metrics.
    pub caption_height: Option<i32>,
    pub caption_command: Option<u32>,
    pub caption_help: bool,
    /// Is the caption button currently held down?
    pub ok_pressed: bool,
}

impl DialogPanel {
    /// Height of the caption bar. Our font is 8 px tall; a Pocket PC
    /// caption is a little over twice that, and 14 px leaves 3 px of
    /// padding above and below the text.
    pub const CAPTION_H: i32 = 14;

    /// Height of the boxes in the caption, and the width of the OK one.
    ///
    /// A device labels it with the word "OK", not a tick, so the box has
    /// to be wide enough for two glyphs plus a pixel of padding either
    /// side. The `?` box beside it is square.
    const BOX_H: i32 = 11;
    const NAVIGATION_BOX: i32 = 20;
    const OK_BOX: i32 = 2 * font::GLYPH_W + 4;
    const HELP_BOX: i32 = Self::BOX_H;
    /// Gap between the two boxes.
    const BOX_GAP: i32 = 2;

    /// Caption background — the CE title bar blue.
    const CAPTION_BG: u16 = 0x0010;
    /// Caption text, white on that blue.
    const CAPTION_FG: u16 = 0xFFFF;
    /// The OK label is drawn in the caption blue, as on a device.
    const OK_FG: u16 = 0x0010;

    pub const WS_EX_CAPTIONOKBTN: u32 = 0x8000_0000;

    pub fn set_caption_styles(&mut self, style: u32, extended: u32) {
        const WS_SYSMENU: u32 = 0x0008_0000;
        self.caption_command = if extended & Self::WS_EX_CAPTIONOKBTN != 0 {
            Some(IDOK)
        } else if style & WS_SYSMENU != 0 {
            Some(IDCANCEL)
        } else {
            None
        };
        const DS_CONTEXTHELP: u32 = 0x0000_2000;
        const WS_EX_CONTEXTHELP: u32 = 0x0000_0400;
        self.caption_help = style & DS_CONTEXTHELP != 0 || extended & WS_EX_CONTEXTHELP != 0;
    }

    /// Height the caption takes off the top of the window, or 0.
    pub fn caption_h(&self) -> i32 {
        if self.caption.is_some() {
            match self.caption_height {
                Some(navigation) if navigation > 0 => {
                    (navigation - self.y - i32::from(self.border)).max(0)
                }
                Some(_) => 0,
                None => Self::CAPTION_H,
            }
        } else {
            0
        }
    }

    /// Client origin: one pixel in from each edge when the panel has a
    /// border, and below the caption bar when it has one.
    pub fn client_origin(&self) -> (i32, i32) {
        let inset = i32::from(self.border);
        (self.x + inset, self.y + inset + self.caption_h())
    }

    /// Screen rectangle of the OK box, for a captioned dialog.
    ///
    /// Windows CE has no close button on a dialog: the shell puts a
    /// single OK box at the right end of the caption, and tapping it is
    /// how the user accepts the dialog. There is no Cancel — which is
    /// why an app like Solitaire applies its Options as they are
    /// toggled rather than on the way out.
    pub fn ok_box(&self) -> Option<(i32, i32, i32, i32)> {
        self.caption_command?;
        self.caption_button_rect()
    }

    fn caption_button_rect(&self) -> Option<(i32, i32, i32, i32)> {
        self.caption.as_ref()?;
        let (top, height, width, box_height) = if let Some(height) = self.caption_height {
            (0, height, Self::NAVIGATION_BOX, Self::NAVIGATION_BOX)
        } else {
            (
                self.y + i32::from(self.border),
                Self::CAPTION_H,
                Self::OK_BOX,
                Self::BOX_H,
            )
        };
        if height < box_height {
            return None;
        }
        let pad = (height - box_height) / 2;
        Some((
            self.x + self.w - i32::from(self.border) - pad - width,
            top + pad,
            width,
            box_height,
        ))
    }

    /// Screen rectangle of the help box, immediately left of the OK box.
    pub fn help_box(&self) -> Option<(i32, i32, i32, i32)> {
        if !self.caption_help {
            return None;
        }
        let (bx, by, bw, bh) = self.caption_button_rect()?;
        let width = if self.uses_navigation_bar() {
            Self::NAVIGATION_BOX
        } else {
            Self::HELP_BOX
        };
        let right = if self.caption_command.is_some() {
            bx - Self::BOX_GAP
        } else {
            bx + bw
        };
        Some((right - width, by, width, bh))
    }

    /// Is `(x, y)`, in screen coordinates, inside the OK box?
    pub fn ok_box_contains(&self, x: i32, y: i32) -> bool {
        match self.ok_box() {
            Some((bx, by, bw, bh)) => x >= bx && x < bx + bw && y >= by && y < by + bh,
            None => false,
        }
    }

    /// Is `(x, y)` anywhere inside this panel's window rectangle?
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub(crate) fn render(&self, surf: &mut Surface<'_>) {
        if !self.visible || self.w <= 0 || self.h <= 0 {
            return;
        }
        surf.fill_rect(self.x, self.y, self.w, self.h, ChildWindow::FACE);
        if self.border {
            stroke(surf, self.x, self.y, self.w, self.h, ChildWindow::TEXT);
        }
        if !self.uses_navigation_bar() {
            self.render_caption(surf);
        }
    }

    pub fn uses_navigation_bar(&self) -> bool {
        self.caption_height.is_some()
    }

    /// Paint the caption bar and its OK box.
    fn render_caption(&self, surf: &mut Surface<'_>) {
        let Some(title) = self.caption.as_deref() else {
            return;
        };
        let inset = i32::from(self.border);
        let (cx, cy) = (self.x + inset, self.y + inset);
        let cw = self.w - 2 * inset;
        if cw <= 0 {
            return;
        }
        let caption_h = self.caption_h();
        if caption_h == 0 {
            return;
        }
        surf.fill_rect(cx, cy, cw, caption_h, Self::CAPTION_BG);
        let ty = cy + (caption_h - font::GLYPH_H) / 2;
        // Stop the title before the boxes rather than under them.
        let right = self
            .help_box()
            .or_else(|| self.ok_box())
            .map(|(bx, ..)| bx - 2)
            .unwrap_or(cx + cw)
            .min(cx + cw);
        draw_clipped(surf, cx + 3, ty, title, Self::CAPTION_FG, right);

        self.render_caption_buttons(surf);
    }

    pub(crate) fn render_caption_buttons(&self, surf: &mut Surface<'_>) {
        if let Some((bx, by, bw, bh)) = self.help_box() {
            self.render_caption_box(surf, (bx, by, bw, bh), "?", false);
        }
        if let Some((bx, by, bw, bh)) = self.ok_box() {
            let label = if self.caption_command == Some(IDCANCEL) {
                "X"
            } else {
                "OK"
            };
            self.render_caption_box(surf, (bx, by, bw, bh), label, self.ok_pressed);
        }
    }

    /// One raised box in the caption bar, with its label centred.
    ///
    /// The label is drawn in the caption blue on the button face, which
    /// is how a device renders both the `?` and the `OK`; pressing it
    /// swaps the edge and nudges the label a pixel down and right.
    fn render_caption_box(
        &self,
        surf: &mut Surface<'_>,
        (bx, by, bw, bh): (i32, i32, i32, i32),
        label: &str,
        pressed: bool,
    ) {
        surf.fill_rect(bx, by, bw, bh, ChildWindow::FACE);
        let (tl, br) = if pressed {
            (ChildWindow::SHADOW, ChildWindow::LIGHT)
        } else {
            (ChildWindow::LIGHT, ChildWindow::SHADOW)
        };
        draw_edge(surf, bx, by, bw, bh, tl, br);
        let nudge = i32::from(pressed);
        if self.uses_navigation_bar() {
            let font = crate::gdi::Font::new(-14);
            let label = crate::text::layout(Some(&font), &label.encode_utf16().collect::<Vec<_>>());
            label.draw(
                surf,
                bx + (bw - label.width) / 2 + nudge,
                by + (bh - label.height) / 2 + nudge,
                Self::OK_FG,
                [bx + 1, by + 1, bx + bw - 1, by + bh - 1],
            );
            return;
        }
        let tx = bx + (bw - font::str_width(label)).max(0) / 2 + nudge;
        let ty = by + (bh - font::GLYPH_H) / 2 + nudge;
        draw_clipped(surf, tx, ty, label, Self::OK_FG, bx + bw - 1);
    }
}

/// Column metadata for a report-mode list view.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ListColumn {
    pub title: String,
    pub width: i32,
    pub format: u32,
    pub subitem: u32,
}

/// One built-in control owned by the HLE rather than by the guest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChildWindow {
    /// Handle handed back to the guest from `CreateWindowExW`.
    pub hwnd: u32,
    /// Owning top-level window.
    pub parent: u32,
    pub class: ControlClass,
    /// Control id — the `hMenu` argument of `CreateWindowExW` for a
    /// child window. This is what `GetDlgItem` looks up and what the
    /// parent matches on in `LOWORD(wParam)` of `WM_COMMAND`.
    pub id: u32,
    pub style: u32,
    /// Current caption / edit contents.
    pub text: String,
    pub text_color: u32,
    pub background_color: Option<u32>,
    /// Rectangle in parent-client coordinates. Controls are routinely
    /// created `0x0` and positioned later from the parent's `WM_SIZE`
    /// handler via `MoveWindow`, which is exactly what BlankApp does.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub visible: bool,
    /// `WS_DISABLED` clear. A disabled control draws its caption in the
    /// etched grey Win32 uses, never takes the focus, and swallows taps
    /// without notifying its parent — Solitaire ships its Undo button
    /// disabled until there is a move to undo.
    pub enabled: bool,
    /// Depressed while the stylus is held down inside a push button.
    pub pressed: bool,
    /// `BM_SETCHECK` state of a check box or radio button.
    pub checked: bool,
    /// Stored separately by optional record 0x0837; keep the original control
    /// record byte-compatible with existing snapshots.
    #[serde(skip)]
    pub indeterminate: bool,
    pub list_items: Vec<(String, u32)>,
    #[serde(skip)]
    pub list_text_callbacks: Vec<bool>,
    #[serde(skip)]
    pub list_cached_text: Vec<std::collections::BTreeSet<u32>>,
    #[serde(skip)]
    pub list_image_callbacks: Vec<bool>,
    pub list_images: Vec<i32>,
    #[serde(skip)]
    pub list_states: Vec<u32>,
    pub list_image_lists: [u32; 3],
    pub list_image_sizes: [(u32, u32); 3],
    /// Cached selected-font cell height, shared by row layout and hit testing.
    pub list_font_height: i32,
    pub list_scroll_y: i32,
    pub list_positions: Vec<Option<(i32, i32)>>,
    pub list_spacing: (i32, i32),
    pub list_background: u32,
    pub list_text_color: u32,
    pub image: u32,
    pub list_selected: Option<usize>,
    #[serde(skip)]
    pub list_selection: Option<ListSelection>,
    #[serde(skip)]
    list_state_changes: Vec<(usize, u32, u32)>,
    pub list_report_columns: Vec<ListColumn>,
    pub list_subitems: Vec<std::collections::BTreeMap<u32, String>>,
    pub font: u32,
    pub choice_open: bool,
    pub choice_row_height: i32,
    pub choice_popup_y: i32,
    pub choice_popup_h: i32,
    pub progress_colors: (u32, u32),
    pub track_range: (i32, i32),
    pub track_pos: i32,
    pub track_line: i32,
    pub track_page: i32,
    pub track_tick_freq: u32,
    pub track_ticks: Vec<i32>,
    pub toolbar: ToolbarState,
    pub tab: TabState,
    #[serde(skip)]
    pub edit: EditState,
    #[serde(skip)]
    pub updown: updown::UpDownState,
    #[serde(skip)]
    pub tree: common::TreeState,
    #[serde(skip)]
    pub header: common::HeaderState,
    #[serde(skip)]
    pub status_bar: bars::NativeStatus,
    #[serde(skip)]
    pub rebar: bars::RebarState,
}

/// Native tab items keep guest application data separate from their labels.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TabItem {
    pub text: String,
    pub image: i32,
    pub data: u32,
    pub state: u32,
    pub extra: Vec<u8>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TabState {
    pub items: Vec<TabItem>,
    pub selected: Option<usize>,
    pub focus: Option<usize>,
    pub size: (i32, i32),
    pub padding: (i32, i32),
    pub image_list: u32,
    pub extra: usize,
    pub minimum_width: i32,
    pub extended_style: u32,
}
impl Default for TabState {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            selected: None,
            focus: None,
            size: (0, 20),
            padding: (6, 3),
            image_list: 0,
            extra: 4,
            minimum_width: 0,
            extended_style: 0,
        }
    }
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TabNotifyFrame {
    pub thread: usize,
    pub thunk: u32,
    pub frame: crate::GuestCallFrame,
    pub hwnd: u32,
    pub index: usize,
    pub scratch: u32,
    pub stage: u32,
    pub modal: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolbarState {
    pub buttons: Vec<[u32; 5]>,
    pub button_size: (i32, i32),
    pub bitmap_size: (i32, i32),
    pub bitmaps: Vec<(u32, u32)>,
    pub native_paint: bool,
    #[serde(skip)]
    pub tooltips: Vec<Vec<u16>>,
    pub pressed: Option<usize>,
    #[serde(skip)]
    pub labels: std::collections::BTreeMap<usize, Vec<u16>>,
}
impl Default for ToolbarState {
    fn default() -> Self {
        Self {
            buttons: Vec::new(),
            button_size: (24, 22),
            bitmap_size: (16, 15),
            bitmaps: Vec::new(),
            native_paint: false,
            tooltips: Vec::new(),
            pressed: None,
            labels: Default::default(),
        }
    }
}
impl ToolbarState {
    pub fn insert_button(&mut self, index: usize, button: [u32; 5]) {
        self.buttons.insert(index, button);
        self.labels = std::mem::take(&mut self.labels)
            .into_iter()
            .map(|(i, label)| (i + usize::from(i >= index), label))
            .collect();
    }

    pub fn remove_button(&mut self, index: usize) {
        self.buttons.remove(index);
        self.labels.remove(&index);
        self.labels = std::mem::take(&mut self.labels)
            .into_iter()
            .map(|(i, label)| (i - usize::from(i > index), label))
            .collect();
    }

    pub fn explicit_button_width(button: &[u32; 5]) -> Option<i32> {
        // CE stores cx in the reserved halfword of its internal TBBUTTON.
        let width = (button[2] >> 16) as i32;
        (width != 0).then_some(width)
    }

    pub fn button_width(&self, button: &[u32; 5]) -> i32 {
        Self::explicit_button_width(button).unwrap_or_else(|| {
            if button[2] & 0x100 != 0 {
                (button[0] as i32).clamp(1, 4096)
            } else {
                self.button_size.0
            }
        })
    }

    /// Local bounds shared by toolbar painting, item queries and hit testing.
    pub fn button_rects(&self) -> impl Iterator<Item = (usize, [i32; 4])> + '_ {
        let height = self.button_size.1;
        let mut x = 0i32;
        let mut y = 0i32;
        self.buttons
            .iter()
            .enumerate()
            .filter_map(move |(index, button)| {
                if button[2] & 8 != 0 {
                    return None;
                }
                let width = self.button_width(button);
                let right = x.saturating_add(width);
                let bottom = y.saturating_add(height);
                let rect = [x, y, right, bottom];
                // TBSTATE_WRAP ends the current row after this button.
                if button[2] & 0x20 != 0 {
                    x = 0;
                    y = bottom;
                } else {
                    x = right;
                }
                Some((index, rect))
            })
    }

    /// TBSTYLE_GROUP joins adjacent buttons into an exclusive check group.
    /// Hidden/disabled members remain members; a separator ends the group.
    pub fn set_checked(&mut self, index: usize, checked: bool) {
        let Some(button) = self.buttons.get(index) else {
            return;
        };
        if checked && button[2] & 0x500 == 0x400 {
            let member = |b: &[u32; 5]| b[2] & 0x500 == 0x400;
            let mut first = index;
            let mut end = index + 1;
            while first > 0 && member(&self.buttons[first - 1]) {
                first -= 1;
            }
            while end < self.buttons.len() && member(&self.buttons[end]) {
                end += 1;
            }
            for button in &mut self.buttons[first..end] {
                button[2] &= !1;
            }
        }
        self.buttons[index][2] = (self.buttons[index][2] & !1) | u32::from(checked);
    }

    pub fn valid_help(&self) -> bool {
        self.tooltips.len() <= 4096
            && self.tooltips.iter().all(|t| t.len() <= 4096)
            && self.tooltips.iter().map(Vec::len).sum::<usize>() <= 65536
    }
    fn cancel_press(&mut self) {
        if let Some(i) = self.pressed.take() {
            if let Some(button) = self.buttons.get_mut(i) {
                button[2] &= !2;
            }
        }
    }

    pub fn draw_image(
        &self,
        surface: &mut Surface<'_>,
        gdi: &crate::gdi::GdiState,
        mut index: u32,
        x: i32,
        y: i32,
    ) -> bool {
        for &(handle, count) in &self.bitmaps {
            if index >= count {
                index -= count;
                continue;
            }
            if let Some(image) = gdi
                .bitmap(handle)
                .and_then(crate::imaging::Image::from_bitmap)
            {
                let (iw, ih) = self.bitmap_size;
                let sx = i64::from(index) * i64::from(iw);
                for yy in 0..ih.min(image.height as i32) {
                    for xx in 0..iw.min(image.width as i32) {
                        let source_x = sx + i64::from(xx);
                        if source_x >= 0 && source_x < i64::from(image.width) {
                            let pixel =
                                image.pixels[(yy as u32 * image.width + source_x as u32) as usize];
                            if pixel != ChildWindow::FACE {
                                surface.put_pixel(x + xx, y + yy, pixel);
                            }
                        }
                    }
                }
                return true;
            }
            break;
        }
        false
    }
}
const LIST_VIEW_ROW_HEIGHT: i32 = 14;

impl ChildWindow {
    pub fn list_item_state(&self, index: usize) -> u32 {
        if index >= self.list_items.len() {
            return 0;
        }
        let flags = self.list_states.get(index).copied().unwrap_or(0);
        let Some(selection) = &self.list_selection else {
            return (flags & !3)
                | if self.list_selected == Some(index) {
                    3
                } else {
                    0
                };
        };
        (flags & !3)
            | u32::from(selection.focused == Some(index))
            | (u32::from(selection.selected.contains(&index)) << 1)
    }
    fn current_list_selection(&self) -> ListSelection {
        self.list_selection
            .clone()
            .unwrap_or_else(|| ListSelection {
                selected: (0..self.list_items.len())
                    .filter(|&i| self.list_item_state(i) & 2 != 0)
                    .collect(),
                focused: self.list_selected,
                anchor: self.list_selected,
            })
    }
    fn change_list_selection(&mut self, update: impl FnOnce(&mut ListSelection)) {
        let mut next = self.current_list_selection();
        update(&mut next);
        for i in 0..self.list_items.len() {
            let old = self.list_item_state(i);
            let new = (old & !3)
                | u32::from(next.focused == Some(i))
                | (u32::from(next.selected.contains(&i)) << 1);
            if old != new {
                self.list_state_changes.push((i, old, new));
            }
        }
        self.list_selected = next.focused;
        self.list_selection = Some(next);
    }
    pub fn set_list_item_state(&mut self, index: usize, state: u32, mask: u32) -> bool {
        if index >= self.list_items.len() {
            return false;
        }
        let single = self.style & 4 != 0;
        self.change_list_selection(|s| {
            if mask & 2 != 0 {
                if state & 2 != 0 {
                    if single {
                        s.selected.clear();
                    }
                    s.selected.insert(index);
                } else {
                    s.selected.remove(&index);
                }
            }
            if mask & 1 != 0 {
                if state & 1 != 0 {
                    s.focused = Some(index);
                } else if s.focused == Some(index) {
                    s.focused = None;
                }
            }
        });
        self.list_states.resize(self.list_items.len(), 0);
        let mask = mask & !3;
        self.list_states[index] = (self.list_states[index] & !mask) | (state & mask);
        true
    }
    pub fn set_all_list_item_states(&mut self, state: u32, mask: u32) {
        let count = self.list_items.len();
        let single = self.style & 4 != 0;
        self.change_list_selection(|s| {
            if mask & 2 != 0 {
                s.selected = if state & 2 == 0 {
                    Default::default()
                } else {
                    (0..if single { count.min(1) } else { count }).collect()
                };
            }
            // There can never be more than one focused item.
            if mask & 1 != 0 {
                s.focused = (state & 1 != 0 && count != 0).then_some(0);
            }
        });
        self.list_states.resize(count, 0);
        for flags in &mut self.list_states {
            *flags = (*flags & !(mask & !3)) | (state & mask & !3);
        }
    }
    fn select_list_item(&mut self, index: usize, shift: bool, control: bool) {
        let single = self.style & 4 != 0;
        self.change_list_selection(|s| {
            if single || !shift && !control {
                s.selected.clear();
            }
            if shift && !single {
                let anchor = s.anchor.or(s.focused).unwrap_or(index);
                if !control {
                    s.selected.clear();
                }
                s.selected.extend(anchor.min(index)..=anchor.max(index));
            } else if control && !single {
                if !s.selected.remove(&index) {
                    s.selected.insert(index);
                }
                s.anchor = Some(index);
            } else {
                s.selected.insert(index);
                s.anchor = Some(index);
            }
            s.focused = Some(index);
        });
    }
    pub fn list_selection_mark(&self) -> Option<usize> {
        self.list_selection
            .as_ref()
            .map_or(self.list_selected, |s| s.anchor)
    }
    pub fn set_list_selection_mark(&mut self, mark: Option<usize>) -> Option<usize> {
        let old = self.list_selection_mark();
        let mark = mark.filter(|&i| i < self.list_items.len());
        self.change_list_selection(|s| s.anchor = mark);
        old
    }
    pub fn clear_list_selection(&mut self) {
        self.list_selected = None;
        self.list_selection = None;
        self.list_state_changes.clear();
    }
    pub fn list_inserted(&mut self, index: usize) {
        if let Some(s) = &mut self.list_selection {
            s.selected = s
                .selected
                .iter()
                .map(|&i| if i >= index { i + 1 } else { i })
                .collect();
            for i in [&mut s.focused, &mut s.anchor] {
                if let Some(v) = i {
                    if *v >= index {
                        *v += 1;
                    }
                }
            }
            self.list_selected = s.focused;
        } else if let Some(i) = &mut self.list_selected {
            if *i >= index {
                *i += 1;
            }
        }
    }
    pub fn clamp_list_scroll(&mut self) {
        let page = self.h.saturating_sub(self.list_header_height()).max(0);
        self.list_scroll_y = self
            .list_scroll_y
            .clamp(0, self.list_content_height().saturating_sub(page).max(0));
    }

    /// Keep item data, display caches and selection in lockstep. Explicit
    /// icon positions describe the slots, not the items occupying them.
    pub fn swap_list_rows(&mut self, a: usize, b: usize) {
        let n = self.list_items.len();
        if a >= n || b >= n || a == b {
            return;
        }
        self.list_items.swap(a, b);
        macro_rules! swap {
            ($field:ident,$default:expr) => {
                if !self.$field.is_empty() {
                    self.$field.resize_with(n, || $default);
                    self.$field.swap(a, b);
                }
            };
        }
        swap!(list_images, -1);
        swap!(list_states, 0);
        swap!(list_text_callbacks, false);
        swap!(list_cached_text, Default::default());
        swap!(list_image_callbacks, false);
        swap!(list_subitems, Default::default());
        let index = |i| {
            if i == a {
                b
            } else if i == b {
                a
            } else {
                i
            }
        };
        self.list_selected = self.list_selected.map(index);
        if let Some(s) = &mut self.list_selection {
            s.focused = s.focused.map(index);
            s.anchor = s.anchor.map(index);
            let left = s.selected.remove(&a);
            let right = s.selected.remove(&b);
            if left {
                s.selected.insert(b);
            }
            if right {
                s.selected.insert(a);
            }
        }
        for (i, _, _) in &mut self.list_state_changes {
            *i = index(*i);
        }
    }
    pub fn list_deleted(&mut self, index: usize) {
        if let Some(s) = &mut self.list_selection {
            s.selected = s
                .selected
                .iter()
                .filter(|&&i| i != index)
                .map(|&i| if i > index { i - 1 } else { i })
                .collect();
            for i in [&mut s.focused, &mut s.anchor] {
                *i = i.and_then(|v| {
                    if v == index {
                        None
                    } else {
                        Some(if v > index { v - 1 } else { v })
                    }
                });
            }
            self.list_selected = s.focused;
        } else {
            self.list_selected = self.list_selected.and_then(|i| {
                if i == index {
                    None
                } else {
                    Some(if i > index { i - 1 } else { i })
                }
            });
        }
        self.list_state_changes.clear();
    }
    pub fn has_combo_edit(&self) -> bool {
        self.class == ControlClass::ComboBox && self.style & 3 != 3
    }

    pub fn is_text_editable(&self) -> bool {
        (self.class == ControlClass::Edit && self.style & 0x800 == 0) || self.has_combo_edit()
    }

    pub fn select_choice(&mut self, index: Option<usize>) {
        self.list_selected = index.filter(|&i| i < self.list_items.len());
        if self.has_combo_edit() {
            self.text = self
                .list_selected
                .map_or_else(String::new, |i| self.list_items[i].0.clone());
        }
    }

    /// A drop-down list has no editable text buffer: its window text is the
    /// selected item's label (WM_GETTEXT / GetWindowText), or empty if unset.
    pub fn window_text(&self) -> &str {
        if self.class == ControlClass::ComboBox && self.style & 3 == 3 {
            self.list_selected
                .and_then(|index| self.list_items.get(index))
                .map_or("", |(text, _)| text.as_str())
        } else {
            &self.text
        }
    }

    fn tab_rectangles(&self) -> impl Iterator<Item = (i32, i32, i32, i32)> + '_ {
        let multiline = self.style & 0x200 != 0;
        let bottom = self.style & 2 != 0;
        let height = self.tab.size.1.max(1);
        let mut x = 2;
        let mut row = 0;
        self.tab.items.iter().map(move |item| {
            let width = if self.tab.size.0 > 0 {
                self.tab.size.0
            } else {
                ((item.text.chars().count() as i32 * font::GLYPH_W) + 2 * self.tab.padding.0)
                    .max(self.tab.minimum_width)
                    .max(20)
            }
            .min((self.w - 4).max(1));
            if multiline && x > 2 && x + width > self.w - 2 {
                x = 2;
                row += 1;
            }
            let y = if bottom {
                self.h - (row + 1) * height - 2
            } else {
                2 + row * height
            };
            let rect = (x, y, width, height);
            x += width;
            rect
        })
    }

    /// Tab rectangles are shared by painting, TCM_GETITEMRECT and hit testing.
    pub fn tab_rect(&self, index: usize) -> Option<(i32, i32, i32, i32)> {
        self.tab_rectangles().nth(index)
    }

    pub fn tab_rows(&self) -> i32 {
        self.tab_rectangles().last().map_or(0, |(_, y, _, h)| {
            if self.style & 2 != 0 {
                (self.h - 2 - y) / h
            } else {
                (y - 2) / h + 1
            }
        })
    }

    pub fn tab_hit(&self, x: i32, y: i32) -> Option<usize> {
        self.tab_rectangles()
            .position(|(a, b, w, h)| x >= a && x < a + w && y >= b && y < b + h)
    }

    fn render_tabs(&self, surf: &mut Surface<'_>, focused: bool, face: Option<&crate::gdi::Font>) {
        if self.tab.items.is_empty() {
            return;
        }
        let bottom = self.style & 2 != 0;
        let buttons = self.style & 0x100 != 0;
        let face_color = self
            .background_color
            .map_or(Self::FACE, crate::framebuffer::colorref_to_rgb565);
        let height = (self.tab_rows() * self.tab.size.1.max(1) + 2).min(self.h);
        let strip_y = if bottom { self.h - height } else { 0 };
        surf.fill_rect(self.x, self.y + strip_y, self.w, height, face_color);
        if !buttons && height < self.h {
            // Reserve the one-pixel seam at the edge of the strip. The
            // application owns the page interior and may already have painted it.
            let (page_y, page_h) = if bottom {
                (self.y, self.h - height + 1)
            } else {
                (self.y + height - 1, self.h - height + 1)
            };
            draw_edge(
                surf,
                self.x,
                page_y,
                self.w,
                page_h,
                Self::LIGHT,
                Self::SHADOW,
            );
        }

        let paint = |surf: &mut Surface<'_>, index: usize, (x, y, w, h): (i32, i32, i32, i32)| {
            let w = w.min(self.w - x - 1);
            if w < 5 || h < 4 || y < 0 || y + h > self.h {
                return;
            }
            let selected = self.tab.selected == Some(index);
            let (x, y) = (self.x + x, self.y + y);
            if buttons {
                let (light, shadow) = if selected {
                    (Self::SHADOW, Self::LIGHT)
                } else {
                    (Self::LIGHT, Self::SHADOW)
                };
                draw_edge(surf, x, y + 1, w - 1, h - 2, light, shadow);
            } else {
                let adjacent = if bottom {
                    y == self.y + strip_y
                } else {
                    y + h == self.y + height
                };
                let inset = i32::from(!selected || !adjacent);
                let (top, lower) = if bottom {
                    (y, y + h - 1 - inset)
                } else {
                    (y + inset, y + h - 1)
                };
                let outer = if bottom { lower } else { top };
                let outer_color = if bottom { Self::SHADOW } else { Self::LIGHT };
                surf.fill_rect(x + 2, outer, w - 4, 1, outer_color);
                let sides_top = top + i32::from(!bottom);
                let sides_height = lower - top;
                surf.fill_rect(x, sides_top, 1, sides_height, Self::LIGHT);
                surf.fill_rect(x + w - 1, sides_top, 1, sides_height, Self::SHADOW);
                surf.fill_rect(
                    x + 1,
                    if bottom { top } else { lower },
                    w - 2,
                    1,
                    if selected && adjacent {
                        face_color
                    } else {
                        Self::SHADOW
                    },
                );
            }
            let label = &self.tab.items[index].text;
            let layout = crate::text::layout(face, &label.encode_utf16().collect::<Vec<_>>());
            let text_x = x + ((w - layout.width) / 2).max(3);
            let text_y = y + ((h - layout.height) / 2).max(1);
            layout.draw(
                surf,
                text_x,
                text_y,
                Self::TEXT,
                [x + 2, y + 1, x + w - 2, y + h - 1],
            );
            if focused && self.style & 0x8000 == 0 && self.tab.focus == Some(index) {
                dotted_rect(surf, x + 2, y + 2, w - 4, h - 4, Self::TEXT);
            }
        };
        let mut selected = None;
        for (index, rect) in self.tab_rectangles().enumerate() {
            if self.tab.selected == Some(index) {
                selected = Some((index, rect));
            } else {
                paint(surf, index, rect);
            }
        }
        if let Some((index, rect)) = selected {
            paint(surf, index, rect);
        }
    }
    pub fn list_image_list(&self) -> (u32, u32, u32) {
        let preferred = usize::from(self.style & 3 != 0);
        let slot = if self.list_image_lists[preferred] != 0 {
            preferred
        } else {
            1 - preferred
        };
        let (w, h) = self.list_image_sizes[slot];
        (self.list_image_lists[slot], w, h)
    }
    pub fn list_row_height(&self) -> i32 {
        LIST_VIEW_ROW_HEIGHT
            .max(self.list_font_height.saturating_add(2))
            .max(self.list_image_list().2.min(4096) as i32 + 2)
    }
    pub fn list_icon_view(&self) -> bool {
        self.style & 3 == 0 && self.list_image_list().0 != 0
    }
    pub fn list_icon_cell(&self) -> (i32, i32) {
        const LVS_NOLABELWRAP: u32 = 0x0080;
        let (width, height) = self.list_spacing;
        // Grid placement needs room for both the icon and the label.
        // Keep the requested spacing available to the ListView messages.
        let (_, image_width, image_height) = self.list_image_list();
        let label_lines = if self.style & LVS_NOLABELWRAP != 0 {
            1
        } else {
            2
        };
        (
            width.max(image_width.min(4096) as i32 + 4),
            height.max(
                image_height.min(4096) as i32
                    + 5
                    + label_lines * self.list_font_height.clamp(1, 4096).saturating_add(1),
            ),
        )
    }

    pub fn list_item_size(&self) -> (i32, i32) {
        if self.list_icon_view() {
            self.list_icon_cell()
        } else {
            (self.w, self.list_row_height())
        }
    }

    pub fn list_content_height(&self) -> i32 {
        let count = self.list_items.len();
        if !self.list_icon_view() {
            return (count as i64 * i64::from(self.list_row_height())).min(i64::from(i32::MAX))
                as i32;
        }
        let positions = &self.list_positions[..count.min(self.list_positions.len())];
        let last_auto = if count > positions.len() {
            Some(count - 1)
        } else {
            positions.iter().rposition(Option::is_none)
        };
        let auto_y = last_auto.map(|index| self.list_item_position(index).1);
        let (_, height) = self.list_icon_cell();
        positions
            .iter()
            .flatten()
            .map(|&(_, y)| y)
            .chain(auto_y)
            .max()
            .map_or(0, |y| y.saturating_add(height).max(0))
    }

    pub fn list_columns(&self) -> usize {
        (self.w.max(1) / self.list_icon_cell().0.max(4)).max(1) as usize
    }
    pub fn list_header_height(&self) -> i32 {
        if self.style & 3 == 1 && self.style & 0x4000 == 0 && !self.list_report_columns.is_empty() {
            self.list_row_height()
        } else {
            0
        }
    }
    pub fn list_text(&self, row: usize, column: u32) -> &str {
        if column == 0 {
            return self.list_items.get(row).map_or("", |item| item.0.as_str());
        }
        self.list_subitems
            .get(row)
            .and_then(|cells| cells.get(&column))
            .map_or("", String::as_str)
    }
    pub fn set_list_text(&mut self, row: usize, column: u32, text: String) -> bool {
        let Some(item) = self.list_items.get_mut(row) else {
            return false;
        };
        if column == 0 {
            item.0 = text;
        } else {
            self.list_subitems
                .resize_with(self.list_items.len(), Default::default);
            if text.is_empty() {
                self.list_subitems[row].remove(&column);
            } else {
                self.list_subitems[row].insert(column, text);
            }
        }
        true
    }
    pub fn list_item_position(&self, index: usize) -> (i32, i32) {
        self.list_positions
            .get(index)
            .copied()
            .flatten()
            .unwrap_or_else(|| {
                if self.list_icon_view() {
                    let columns = self.list_columns();
                    let (width, height) = self.list_icon_cell();
                    (
                        ((index % columns) as i32).saturating_mul(width),
                        ((index / columns) as i32).saturating_mul(height),
                    )
                } else {
                    (
                        0,
                        (index as i64 * i64::from(self.list_row_height())
                            + i64::from(self.list_header_height()))
                        .min(i64::from(i32::MAX)) as i32,
                    )
                }
            })
    }
    /// The client viewport used by native ListView drawing and item callbacks.
    pub fn list_item_in_view(&self, index: usize) -> bool {
        let (x, y) = self.list_item_position(index);
        let y = y.saturating_sub(self.list_scroll_y);
        let (width, height) = self.list_item_size();
        x < self.w
            && x.saturating_add(width) > 0
            && y < self.h
            && y.saturating_add(height) > self.list_header_height()
    }

    pub fn list_item_at_point(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || x >= self.w - self.list_scrollbar_width() || y < 0 || y >= self.h {
            return None;
        }
        if !self.list_icon_view() {
            return self.list_item_at(y);
        }
        let y = y.saturating_add(self.list_scroll_y);
        let (width, height) = self.list_icon_cell();
        (0..self.list_items.len()).find(|i| {
            let (left, top) = self.list_item_position(*i);
            x >= left
                && x < left.saturating_add(width)
                && y >= top
                && y < top.saturating_add(height)
        })
    }
    pub fn list_ensure_visible(&mut self, index: usize) {
        let top = self.list_item_position(index).1;
        let (_, height) = self.list_item_size();
        let header = self.list_header_height();
        if top.saturating_sub(header) < self.list_scroll_y {
            self.list_scroll_y = top.saturating_sub(header);
        } else if top.saturating_add(height) > self.list_scroll_y.saturating_add(self.h) {
            self.list_scroll_y = top.saturating_add(height).saturating_sub(self.h).max(0);
        }
    }
    fn render_icon_list(
        &self,
        surf: &mut Surface<'_>,
        gdi: Option<&crate::gdi::GdiState>,
        only: Option<usize>,
    ) {
        let face = gdi.and_then(|g| crate::text::selected(g, self.font));
        let face = face.as_ref();

        let (handle, iw, ih) = self.list_image_list();
        let clip = [
            self.x,
            self.y,
            self.x.saturating_add(self.w),
            self.y.saturating_add(self.h),
        ];
        let count = self.list_items.len();
        let indices = only.map_or(0..count, |index| index..index.saturating_add(1).min(count));
        let height = crate::text::layout(face, &[]).height;
        let (cell, _) = self.list_icon_cell();
        for index in indices {
            if !self.list_item_in_view(index) {
                continue;
            }
            let text = &self.list_items[index].0;
            let (left, top) = self.list_item_position(index);
            let x = self.x.saturating_add(left);
            let y = self
                .y
                .saturating_add(top.saturating_sub(self.list_scroll_y));
            if let Some(image) = gdi.and_then(|g| g.image_lists.get(&handle)).and_then(|l| {
                self.list_images
                    .get(index)
                    .and_then(|i| usize::try_from(*i).ok())
                    .and_then(|i| l.image(i, self.list_item_state(index)))
            }) {
                image.draw(
                    surf,
                    x.saturating_add((cell - iw as i32) / 2),
                    y + 2,
                    iw,
                    ih,
                    clip,
                );
            }
            let mut lines = vec![String::new()];
            for word in text.split_whitespace() {
                let line = lines.last_mut().unwrap();
                if !line.is_empty()
                    && crate::text::layout(
                        face,
                        &format!("{line} {word}").encode_utf16().collect::<Vec<_>>(),
                    )
                    .width
                        > cell - 4
                    && self.style & 0x80 == 0
                    && lines.len() < 2
                {
                    lines.push(word.to_string());
                } else {
                    let line = lines.last_mut().unwrap();
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(word);
                }
            }
            let selected = self.list_item_state(index) & 2 != 0;
            for (row, line) in lines.iter().enumerate() {
                let text = crate::text::layout(face, &line.encode_utf16().collect::<Vec<_>>());
                let text_width = text.width.min(cell - 4);
                let tx = x.saturating_add((cell - text_width) / 2).max(clip[0]);
                let ty = y.saturating_add(ih as i32 + 5 + row as i32 * (height + 1));
                let right = x.saturating_add(cell - 2).min(clip[2]);
                let top = ty.saturating_sub(1).max(clip[1]);
                let bottom = ty.saturating_add(height + 1).min(clip[3]);
                if top >= bottom || tx >= right {
                    continue;
                }
                if selected {
                    let left = tx.saturating_sub(1).max(clip[0]);
                    let end = tx.saturating_add(text_width + 1).min(clip[2]);
                    surf.fill_rect(left, top, end - left, bottom - top, 0x001f);
                }
                let color = if selected {
                    Self::WINDOW
                } else {
                    crate::framebuffer::colorref_to_rgb565(self.list_text_color)
                };
                text.draw(surf, tx, ty, color, [tx, clip[1], right, clip[3]]);
            }
        }
    }
    /// Default item paint following an item's NM_CUSTOMDRAW prepaint.
    /// In icon mode do not erase the background already painted by the guest.
    pub fn render_custom_draw_item(
        &self,
        surf: &mut Surface<'_>,
        gdi: &crate::gdi::GdiState,
        index: usize,
    ) {
        if self.list_icon_view() {
            self.render_icon_list(surf, Some(gdi), Some(index));
        } else {
            let mut item = self.clone();
            item.list_items = self.list_items.get(index).cloned().into_iter().collect();
            item.list_images = self.list_images.get(index).copied().into_iter().collect();
            item.list_states = vec![self.list_item_state(index)];
            item.list_selection = Some(ListSelection {
                selected: if self.list_item_state(index) & 2 != 0 {
                    [0].into_iter().collect()
                } else {
                    Default::default()
                },
                focused: (self.list_item_state(index) & 1 != 0).then_some(0),
                anchor: None,
            });
            item.list_subitems = self.list_subitems.get(index).cloned().into_iter().collect();
            item.style |= 0x4000; // The header belongs to the full control paint.
            item.list_selected = (self.list_item_state(index) & 1 != 0).then_some(0);
            let y = i64::from(self.list_item_position(index).1) - i64::from(self.list_scroll_y);
            item.y = self
                .y
                .saturating_add(y.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
            item.h = self
                .list_row_height()
                .min(self.h.saturating_sub(item.y - self.y));
            item.list_scroll_y = 0;
            if item.y >= self.y.saturating_add(self.list_header_height()) && item.h > 0 {
                item.render_list(surf, Some(gdi));
            }
        }
    }

    pub fn list_item_at(&self, y: i32) -> Option<usize> {
        let header = self.list_header_height();
        if y < header || y >= self.h {
            return None;
        }
        let index = (i64::from(y - header) + i64::from(self.list_scroll_y))
            / i64::from(self.list_row_height());
        usize::try_from(index)
            .ok()
            .filter(|i| *i < self.list_items.len())
    }
    fn render_list(&self, surf: &mut Surface<'_>, gdi: Option<&crate::gdi::GdiState>) {
        let face = gdi.and_then(|g| crate::text::selected(g, self.font));
        let face = face.as_ref();

        surf.fill_rect(
            self.x,
            self.y,
            self.w,
            self.h,
            crate::framebuffer::colorref_to_rgb565(self.list_background),
        );
        if self.list_icon_view() {
            self.render_icon_list(surf, gdi, None);
            return;
        }
        let row_height = self.list_row_height();
        let header = self.list_header_height();
        let body_top = self.y.saturating_add(header);
        let right = self.x.saturating_add(self.w);
        let bottom_edge = self.y.saturating_add(self.h);
        let report = self.style & 3 == 1 && !self.list_report_columns.is_empty();
        let (handle, iw, ih) = self.list_image_list();
        let first = (self.list_scroll_y.max(0) / row_height) as usize;
        for (index, (text, _)) in self.list_items.iter().enumerate().skip(first) {
            let y = i64::from(body_top) + index as i64 * i64::from(row_height)
                - i64::from(self.list_scroll_y);
            if y >= i64::from(self.y) + i64::from(self.h) {
                break;
            }
            let y = y as i32;
            let top = y.max(body_top);
            let bottom = y.saturating_add(row_height).min(bottom_edge);
            let selected = self.list_item_state(index) & 2 != 0;
            if selected {
                surf.fill_rect(self.x, top, self.w, bottom - top, 0x001f);
            }
            if let Some(image) = gdi.and_then(|g| g.image_lists.get(&handle)).and_then(|l| {
                self.list_images
                    .get(index)
                    .and_then(|i| usize::try_from(*i).ok())
                    .and_then(|i| l.image(i, self.list_item_state(index)))
            }) {
                image.draw(
                    surf,
                    self.x + 2,
                    y + (row_height - ih as i32) / 2,
                    iw,
                    ih,
                    [self.x, body_top, right, bottom_edge],
                );
            }
            let font_height = crate::text::layout(face, &[]).height;
            let ty = y + (row_height - font_height) / 2;
            if ty >= body_top && ty.saturating_add(font_height) <= bottom_edge {
                if report {
                    let mut left = self.x;
                    for column in &self.list_report_columns {
                        let end = left.saturating_add(column.width).min(right);
                        let inset = if column.subitem == 0 && iw > 0 {
                            iw as i32 + 5
                        } else {
                            2
                        };
                        let cell = self.list_text(index, column.subitem);
                        let start = left.saturating_add(inset);
                        let x = list_aligned_x(face, cell, start, end - 2, column.format);
                        if start < end {
                            draw_clipped_font(
                                surf,
                                x,
                                ty,
                                cell,
                                if selected { Self::WINDOW } else { Self::TEXT },
                                end - 1,
                                face,
                            );
                        }
                        left = end;
                        if left >= right {
                            break;
                        }
                    }
                    continue;
                }
                draw_clipped_font(
                    surf,
                    self.x + 2 + if iw > 0 { iw as i32 + 3 } else { 0 },
                    ty,
                    text,
                    if selected { Self::WINDOW } else { Self::TEXT },
                    self.x + self.w - 1,
                    face,
                );
            }
        }
        self.render_list_header(surf, face);
    }

    /// Paint the header separately from the list item's custom draw stages.
    pub fn render_list_header(&self, surf: &mut Surface<'_>, face: Option<&crate::gdi::Font>) {
        let header = self.list_header_height().min(self.h);
        if header <= 0 {
            return;
        }
        surf.fill_rect(self.x, self.y, self.w, header, Self::FACE);
        let font_height = crate::text::layout(face, &[]).height;
        let right = self.x.saturating_add(self.w);
        let mut left = self.x;
        for column in &self.list_report_columns {
            let end = left.saturating_add(column.width).min(right);
            if end > left {
                surf.fill_rect(end - 1, self.y, 1, header, Self::SHADOW);
                if font_height <= header {
                    let y = self.y + (header - font_height) / 2;
                    let x = list_aligned_x(face, &column.title, left + 2, end - 2, column.format);
                    draw_clipped_font(surf, x, y, &column.title, Self::TEXT, end - 1, face);
                }
            }
            left = end;
            if left >= right {
                break;
            }
        }
    }

    /// Face colour — `COLOR_BTNFACE`, the same light grey the status
    /// bar uses.
    const FACE: u16 = 0xC618;
    /// `COLOR_BTNSHADOW`.
    const SHADOW: u16 = 0x8410;
    /// `COLOR_BTNHIGHLIGHT`.
    const LIGHT: u16 = 0xFFFF;
    /// `COLOR_BTNTEXT` / `COLOR_WINDOWTEXT`.
    const TEXT: u16 = 0x0000;
    /// `COLOR_WINDOW` — the edit control's background.
    const WINDOW: u16 = 0xFFFF;

    /// Side of the square glyph box drawn for a check box / radio.
    const CHECK_BOX: i32 = 12;

    /// How far in from the left edge a group box's caption starts.
    const GROUP_LABEL_X: i32 = 7;

    /// Is `(px, py)`, in parent-client coordinates, inside this control?
    pub fn contains(&self, px: i32, py: i32) -> bool {
        let y = py - self.y;
        let inside_y = if self.class == ControlClass::ComboBox {
            (0..self.choice_closed_height()).contains(&y)
                || (self.choice_open
                    && (self.choice_popup_y..self.choice_popup_y + self.choice_popup_h)
                        .contains(&y))
        } else {
            (0..self.h).contains(&y)
        };
        px >= self.x && px < self.x + self.w && inside_y
    }

    /// `BS_*` type of a button, or `None` for the other classes.
    fn button_type(&self) -> Option<u32> {
        (self.class == ControlClass::Button).then_some(self.style & BS_TYPE_MASK)
    }

    /// A push button — the kind that sends `BN_CLICKED` and pops back
    /// up, as opposed to a check box or radio button that latches, or a
    /// group box that is not interactive at all.
    pub fn is_push_button(&self) -> bool {
        matches!(self.button_type(), Some(t) if t != BS_CHECKBOX
            && t != BS_AUTOCHECKBOX
            && t != BS_3STATE
            && t != BS_AUTO3STATE
            && t != BS_RADIOBUTTON
            && t != BS_AUTORADIOBUTTON
            && t != BS_GROUPBOX)
    }

    /// `BS_GROUPBOX` — a frame around a set of related controls.
    ///
    /// Rendered as an etched rectangle rather than a raised face: a
    /// group box is the same size as everything it encloses, so drawing
    /// it as a button would bury its own contents.
    pub fn is_group_box(&self) -> bool {
        self.button_type() == Some(BS_GROUPBOX)
    }

    /// A button that latches its check state when clicked. Only the
    /// `AUTO` variants toggle themselves; the plain ones leave it to
    /// the application's `WM_COMMAND` handler.
    pub fn is_auto_check(&self) -> bool {
        matches!(
            self.button_type(),
            Some(BS_AUTOCHECKBOX) | Some(BS_AUTORADIOBUTTON) | Some(BS_AUTO3STATE)
        )
    }

    /// Any latching button, auto or not — these draw a box/dot rather
    /// than a raised face.
    fn is_check_like(&self) -> bool {
        matches!(
            self.button_type(),
            Some(BS_CHECKBOX)
                | Some(BS_AUTOCHECKBOX)
                | Some(BS_3STATE)
                | Some(BS_AUTO3STATE)
                | Some(BS_RADIOBUTTON)
                | Some(BS_AUTORADIOBUTTON)
        )
    }

    /// `BS_DEFPUSHBUTTON` — drawn with the extra black outline that
    /// marks the button `VK_RETURN` would activate.
    fn is_default(&self) -> bool {
        self.button_type() == Some(BS_DEFPUSHBUTTON)
    }

    /// Window geometry excludes a dropdown's reserved list, including the
    /// implicit (zero) type accepted by CE controls. Explicit CBS_SIMPLE keeps
    /// its permanently visible list.
    pub fn choice_window_height(&self) -> i32 {
        if self.style & 3 == 1 {
            self.h
        } else {
            self.choice_closed_height()
        }
    }

    pub fn choice_closed_height(&self) -> i32 {
        self.h.min(self.choice_row_height.max(20)).max(0)
    }

    pub fn choice_height(&self) -> i32 {
        if self.class == ControlClass::ComboBox {
            if self.choice_open {
                self.choice_closed_height() + self.choice_popup_h
            } else {
                self.choice_closed_height()
            }
        } else {
            self.h
        }
    }
    /// Position a dropdown inside the display without moving its header.
    pub fn layout_choice_popup(&mut self, screen_y: i32, screen_h: i32) {
        let wanted = 2 + self.list_items.len().min(6) as i32 * self.choice_row_height;
        let below = screen_h
            .saturating_sub(screen_y.saturating_add(self.choice_closed_height()))
            .max(0);
        let above = screen_y.max(0);
        let upwards = below < wanted && above > below;
        let available = if upwards { above } else { below };
        let rows = self
            .list_items
            .len()
            .min(6)
            .min(available.saturating_sub(2) as usize / self.choice_row_height as usize);
        self.choice_popup_h = (2 + rows as i32 * self.choice_row_height).min(available);
        self.choice_popup_y = if upwards {
            -self.choice_popup_h
        } else {
            self.choice_closed_height()
        };
        if let Some(selected) = self.list_selected {
            let first = self.list_scroll_y.max(0) as usize;
            if selected < first {
                self.list_scroll_y = selected as i32;
            } else if rows > 0 && selected >= first + rows {
                self.list_scroll_y = (selected + 1 - rows) as i32;
            }
        }
    }
    fn toolbar_item_at(&self, x: i32, y: i32) -> Option<usize> {
        self.toolbar.button_rects().find_map(|(i, rect)| {
            let state = self.toolbar.buttons[i][2];
            (state & 0x104 == 4 && crate::windowing::contains(rect, x, y)).then_some(i)
        })
    }
    fn render_toolbar(&self, surf: &mut Surface<'_>, gdi: Option<&crate::gdi::GdiState>) {
        if self.toolbar.native_paint {
            return;
        }
        surf.fill_rect(self.x, self.y, self.w, self.h, Self::FACE);
        for (index, [left, top, right, bottom]) in self.toolbar.button_rects() {
            let b = &self.toolbar.buttons[index];
            if b[2] & 0x100 != 0 {
                continue;
            }
            let (x, y) = (self.x + left, self.y + top);
            let (w, h) = (right - left, bottom - top);
            let pressed = b[2] & 3 != 0;
            let (tl, br) = if pressed {
                (Self::SHADOW, Self::LIGHT)
            } else {
                (Self::LIGHT, Self::SHADOW)
            };
            draw_edge(surf, x, y, w, h, tl, br);
            if b[1] == 0xf060 {
                crate::windowing::draw_frame_control(
                    surf,
                    [x, y, x + w, y + h],
                    1,
                    if pressed { 0x200 } else { 0 },
                );
            }
            let label = self.toolbar.labels.get(&index);
            let mut text_x = x + 3;
            if let Some(gdi) = gdi {
                let (iw, ih) = self.toolbar.bitmap_size;
                let image_x = label.map_or(x + (w - iw) / 2, |_| text_x);
                let drawn = self.toolbar.draw_image(
                    surf,
                    gdi,
                    b[0],
                    image_x + i32::from(pressed),
                    y + (h - ih) / 2 + i32::from(pressed),
                );
                if drawn {
                    text_x = image_x + iw + 3;
                }
            }
            if let Some(label) = label {
                draw_clipped(
                    surf,
                    text_x + i32::from(pressed),
                    y + (h - font::GLYPH_H) / 2 + i32::from(pressed),
                    &String::from_utf16_lossy(label),
                    if b[2] & 4 == 0 {
                        Self::SHADOW
                    } else {
                        Self::TEXT
                    },
                    x + w - 2,
                );
            }
        }
    }
    fn render_scrollbar(&self, surf: &mut Surface<'_>) {
        let vertical = self.style & 1 != 0;
        let (length, breadth) = if vertical {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        };
        let arrow = breadth.max(0).min(length.max(0) / 2);
        let track = (length - 2 * arrow).max(0);
        let span = (i64::from(self.track_range.1) - i64::from(self.track_range.0) + 1).max(1);
        let page = i64::from(self.track_page.max(0)).min(span);
        let thumb = if page > 0 {
            (i64::from(track) * page / span) as i32
        } else {
            breadth
        };
        let thumb = thumb.max(8).min(track);
        let max =
            (i64::from(self.track_range.1) - (page - 1).max(0)).max(i64::from(self.track_range.0));
        let pos = i64::from(self.track_pos).clamp(i64::from(self.track_range.0), max);
        let start = arrow
            + if max > i64::from(self.track_range.0) {
                ((pos - i64::from(self.track_range.0)) * i64::from(track - thumb)
                    / (max - i64::from(self.track_range.0))) as i32
            } else {
                0
            };
        surf.fill_rect(self.x, self.y, self.w, self.h, Self::SHADOW);
        for (at, size) in [(0, arrow), (length - arrow, arrow), (start, thumb)] {
            let (x, y, w, h) = if vertical {
                (self.x, self.y + at, self.w, size)
            } else {
                (self.x + at, self.y, size, self.h)
            };
            surf.fill_rect(x, y, w, h, Self::FACE);
            draw_edge(surf, x, y, w, h, Self::LIGHT, Self::SHADOW);
        }
        for (at, sign) in [(arrow / 2, -1), (length - arrow / 2 - 1, 1)] {
            for row in 0..3 {
                for col in -row..=row {
                    let (x, y) = if vertical {
                        (self.x + self.w / 2 + col, self.y + at + sign * row)
                    } else {
                        (self.x + at + sign * row, self.y + self.h / 2 + col)
                    };
                    surf.put_pixel(x, y, Self::TEXT);
                }
            }
        }
    }
    fn render_progress(&self, surf: &mut Surface<'_>) {
        let color = |v, fallback| {
            crate::framebuffer::colorref_to_rgb565(if v == 0xff000000 { fallback } else { v })
        };
        let (bar, background) = (
            color(self.progress_colors.0, 0x00800000),
            color(self.progress_colors.1, 0x00c0c0c0),
        );
        surf.fill_rect(self.x, self.y, self.w, self.h, 0x8410);
        surf.fill_rect(self.x + 1, self.y + 1, self.w - 2, self.h - 2, background);
        let vertical = self.style & 4 != 0;
        let extent = (if vertical { self.h } else { self.w })
            .saturating_sub(4)
            .max(0);
        let span = i64::from(self.track_range.1) - i64::from(self.track_range.0);
        let fill = if span > 0 {
            ((i64::from(self.track_pos) - i64::from(self.track_range.0)).clamp(0, span)
                * i64::from(extent)
                / span) as i32
        } else {
            0
        };
        if self.style & 1 != 0 {
            if vertical {
                surf.fill_rect(
                    self.x + 2,
                    self.y + self.h - 2 - fill,
                    self.w - 4,
                    fill,
                    bar,
                );
            } else {
                surf.fill_rect(self.x + 2, self.y + 2, fill, self.h - 4, bar);
            }
        } else {
            // Segment work is bounded by the actual target surface, even for bad geometry.
            let (sw, sh) = surf.dimensions();
            let limit = fill.min(if vertical { sh } else { sw } as i32);
            for start in (0..limit).step_by(8) {
                let length = (fill - start).min(6);
                if vertical {
                    surf.fill_rect(
                        self.x + 2,
                        self.y + self.h - 2 - start - length,
                        self.w - 4,
                        length,
                        bar,
                    );
                } else {
                    surf.fill_rect(self.x + 2 + start, self.y + 2, length, self.h - 4, bar);
                }
            }
        }
    }

    fn render_track(&self, surf: &mut Surface<'_>, focused: bool) {
        let vertical = self.style & 2 != 0;
        let length = if vertical { self.h } else { self.w };
        let span = i64::from(self.track_range.1) - i64::from(self.track_range.0);
        let offset = if span > 0 {
            ((i64::from(self.track_pos) - i64::from(self.track_range.0))
                * i64::from((length - 10).max(0))
                / span) as i32
        } else {
            0
        };
        if self.style & 0x10 == 0 && length >= 10 {
            let travel = i64::from(length - 10);
            let mut positions = std::collections::BTreeSet::new();
            positions.insert(5);
            positions.insert(length - 5);
            let mut add_tick = |value: i32| {
                if span > 0 && value > self.track_range.0 && value < self.track_range.1 {
                    positions.insert(
                        5 + ((i64::from(value) - i64::from(self.track_range.0)) * travel / span)
                            as i32,
                    );
                }
            };
            for &value in &self.track_ticks {
                add_tick(value);
            }
            if self.style & 1 != 0 && self.track_tick_freq != 0 && span > 0 {
                let freq = i64::from(self.track_tick_freq);
                let count = (span - 1) / freq;
                // Bound raster work even for an application supplying a huge range.
                let stride = ((count + 4095) / 4096).max(1);
                let mut index = 1;
                while index <= count {
                    add_tick((i64::from(self.track_range.0) + index * freq) as i32);
                    index += stride;
                }
            }
            let before = self.style & (4 | 8) != 0;
            let after = self.style & 4 == 0 || self.style & 8 != 0;
            for pos in positions {
                if vertical {
                    if before {
                        surf.fill_rect(self.x, self.y + pos, 3, 1, Self::TEXT);
                    }
                    if after {
                        surf.fill_rect(self.x + self.w - 3, self.y + pos, 3, 1, Self::TEXT);
                    }
                } else {
                    if before {
                        surf.fill_rect(self.x + pos, self.y, 1, 3, Self::TEXT);
                    }
                    if after {
                        surf.fill_rect(self.x + pos, self.y + self.h - 3, 1, 3, Self::TEXT);
                    }
                }
            }
        }
        // The native slider uses the system button face, including while
        // focused. Focus is a separate dotted frame, not a blue thumb. This
        // shared path paints LeoFS's vertical and Kevtris's horizontal sliders.
        let channel = if vertical {
            (self.x + self.w / 2, self.y + 5, 2, (self.h - 10).max(0))
        } else {
            (self.x + 5, self.y + self.h / 2, (self.w - 10).max(0), 2)
        };
        let (x, y, w, h) = channel;
        surf.fill_rect(x, y, w, h, Self::FACE);
        draw_edge(surf, x, y, w, h, Self::SHADOW, Self::LIGHT);
        if self.style & 0x80 == 0 {
            // TBS_NOTHUMB
            let (x, y, w, h) = if vertical {
                (self.x + 2, self.y + offset, (self.w - 4).max(0), 10)
            } else {
                (self.x + offset, self.y + 2, 10, (self.h - 4).max(0))
            };
            surf.fill_rect(x, y, w, h, Self::FACE);
            draw_edge(surf, x, y, w, h, Self::LIGHT, Self::SHADOW);
        }
        if focused {
            dotted_rect(surf, self.x, self.y, self.w, self.h, Self::TEXT);
        }
    }

    fn render_choice(
        &self,
        surf: &mut Surface<'_>,
        focused: bool,
        face: Option<&crate::gdi::Font>,
    ) {
        let combo = self.class == ControlClass::ComboBox;
        let height = if combo {
            self.choice_closed_height()
        } else {
            self.h
        };
        surf.fill_rect(self.x, self.y, self.w, height, Self::WINDOW);
        stroke(surf, self.x, self.y, self.w, height, Self::SHADOW);
        if combo {
            let value = if self.has_combo_edit() {
                self.text.as_str()
            } else {
                self.list_selected
                    .and_then(|i| self.list_items.get(i))
                    .map(|i| i.0.as_str())
                    .unwrap_or(&self.text)
            };
            let line = crate::text::layout(face, &value.encode_utf16().collect::<Vec<_>>());
            line.draw(
                surf,
                self.x + 3,
                self.y + (height - line.height).max(0) / 2,
                Self::TEXT,
                [
                    self.x + 2,
                    self.y + 1,
                    self.x + self.w - 18,
                    self.y + height - 1,
                ],
            );
            let arrow_x = self.x + self.w - 17;
            surf.fill_rect(arrow_x, self.y + 1, 16, height - 2, Self::FACE);
            draw_edge(
                surf,
                arrow_x,
                self.y + 1,
                16,
                height - 2,
                Self::LIGHT,
                Self::SHADOW,
            );
            for row in 0..4 {
                surf.fill_rect(
                    arrow_x + 4 + row,
                    self.y + height / 2 - 2 + row,
                    7 - row * 2,
                    1,
                    Self::TEXT,
                );
            }
        }
        if !combo || self.choice_open {
            self.render_choice_items(surf, face);
        }
        if focused {
            stroke(
                surf,
                self.x + 1,
                self.y + 1,
                self.w - 2,
                height - 2,
                Self::TEXT,
            );
        }
    }

    /// One renderer for list-box rows and dropdown overlays. Popup rows are
    /// drawn separately from the closed header so native header painting stays
    /// intact when the list escapes its parent's client clipping.
    fn render_choice_items(&self, surf: &mut Surface<'_>, face: Option<&crate::gdi::Font>) {
        let combo = self.class == ControlClass::ComboBox;
        let (top, bottom) = if combo {
            let y = self.y + self.choice_popup_y;
            surf.fill_rect(self.x, y, self.w, self.choice_popup_h, Self::WINDOW);
            stroke(surf, self.x, y, self.w, self.choice_popup_h, Self::SHADOW);
            (y + 1, y + self.choice_popup_h - 1)
        } else {
            (self.y + 1, self.y + self.h - 1)
        };
        for (i, (text, _)) in self
            .list_items
            .iter()
            .enumerate()
            .skip(self.list_scroll_y.max(0) as usize)
        {
            let y = top + (i as i32 - self.list_scroll_y.max(0)) * self.choice_row_height;
            if y + self.choice_row_height > bottom {
                break;
            }
            let selected = self.list_selected == Some(i);
            if selected {
                surf.fill_rect(self.x + 1, y, self.w - 2, self.choice_row_height, 0x001f);
            }
            let line = crate::text::layout(face, &text.encode_utf16().collect::<Vec<_>>());
            line.draw(
                surf,
                self.x + 3,
                y + (self.choice_row_height - line.height).max(0) / 2,
                if selected { Self::WINDOW } else { Self::TEXT },
                [
                    self.x + 2,
                    y,
                    self.x + self.w - 2,
                    (y + self.choice_row_height).min(bottom),
                ],
            );
        }
    }

    /// Can this control take the input focus? Statics never do, which
    /// is what keeps a tap on a label from stealing the caret from an
    /// edit field, and neither does a disabled control nor a group box.
    pub fn is_focusable(&self) -> bool {
        self.class != ControlClass::Static && self.enabled && !self.is_group_box()
    }

    /// Draw a caption, etched when the control is disabled.
    ///
    /// Win32 has no grey text colour for this: it embosses instead,
    /// stamping the string in `COLOR_BTNHIGHLIGHT` one pixel down and
    /// right and then in `COLOR_BTNSHADOW` on top. The result reads as
    /// engraved into the face rather than merely faint, which is what
    /// makes Solitaire's disabled Undo button obviously dead.
    fn draw_caption(
        &self,
        surf: &mut Surface<'_>,
        x: i32,
        y: i32,
        right: i32,
        face: Option<&crate::gdi::Font>,
    ) {
        if face.is_none() {
            if self.enabled {
                draw_clipped(
                    surf,
                    x,
                    y,
                    &self.text,
                    crate::framebuffer::colorref_to_rgb565(self.text_color),
                    right,
                );
            } else {
                draw_clipped(surf, x + 1, y + 1, &self.text, Self::LIGHT, right + 1);
                draw_clipped(surf, x, y, &self.text, Self::SHADOW, right);
            }
            return;
        }
        let line = crate::text::layout(face, &self.text.encode_utf16().collect::<Vec<_>>());
        let clip = [self.x, self.y, right, self.y.saturating_add(self.h)];
        if self.enabled {
            line.draw(
                surf,
                x,
                y,
                crate::framebuffer::colorref_to_rgb565(self.text_color),
                clip,
            );
        } else {
            line.draw(surf, x + 1, y + 1, Self::LIGHT, clip);
            line.draw(surf, x, y, Self::SHADOW, clip);
        }
    }

    /// Paint the control. `focused` drives the focus rectangle and the
    /// edit caret; the caller knows which control holds the focus.
    pub fn render(&self, surf: &mut Surface<'_>, focused: bool) {
        self.render_with_images(surf, focused, None);
        if self.visible {
            self.render_list_scrollbar(surf, (0, 0));
        }
    }
    pub(crate) fn render_with_images(
        &self,
        surf: &mut Surface<'_>,
        focused: bool,
        gdi: Option<&crate::gdi::GdiState>,
    ) {
        if !self.visible
            || self.w <= 0
            || self.h <= 0
            || (self.class == ControlClass::Toolbar && self.toolbar.native_paint)
        {
            return;
        }
        if let Some(color) = self
            .background_color
            .filter(|_| self.class != ControlClass::Tab)
        {
            // A combo's template height reserves space for its dropdown.
            // Its parent brush must not erase the siblings beneath the closed field.
            let height = if self.class == ControlClass::ComboBox {
                self.choice_closed_height()
            } else {
                self.h
            };
            surf.fill_rect(
                self.x,
                self.y,
                self.w,
                height,
                crate::framebuffer::colorref_to_rgb565(color),
            );
        }
        let face = gdi.and_then(|g| crate::text::selected(g, self.font));
        match self.class {
            ControlClass::Tab => self.render_tabs(surf, focused, face.as_ref()),
            ControlClass::Toolbar => self.render_toolbar(surf, gdi),
            ControlClass::ScrollBar => self.render_scrollbar(surf),
            ControlClass::UpDown => self.render_updown(surf),
            ControlClass::TreeView => self.render_tree(surf, gdi),
            ControlClass::Header => self.render_header(surf, gdi),
            ControlClass::StatusBar => self.render_native_status(surf),
            ControlClass::Rebar => self.render_rebar(surf, gdi),
            ControlClass::TrackBar => self.render_track(surf, focused),
            ControlClass::Progress => self.render_progress(surf),
            ControlClass::Button => self.render_button(surf, focused, face.as_ref()),
            ControlClass::Edit => self.render_edit(surf, focused, face.as_ref()),
            ControlClass::Static => self.render_static(surf, face.as_ref()),
            ControlClass::ListView => self.render_list(surf, gdi),
            ControlClass::ListBox | ControlClass::ComboBox => {
                self.render_choice(surf, focused, face.as_ref())
            }
        }
        if self.image != 0 {
            if let Some(gdi) = gdi {
                let bitmap_image = gdi
                    .bitmap(self.image)
                    .and_then(crate::imaging::Image::from_bitmap);
                if let Some(image) = gdi.icons.get(&self.image).or(bitmap_image.as_ref()) {
                    let centered = self.class == ControlClass::Button || self.style & 0x200 != 0;
                    let x = self.x
                        + if centered {
                            (self.w - image.width as i32) / 2
                        } else {
                            0
                        };
                    let y = self.y
                        + if centered {
                            (self.h - image.height as i32) / 2
                        } else {
                            0
                        };
                    let stretch = self.class == ControlClass::Static
                        && self.style & 0x1f == 0x0e
                        && self.style & 0x40 != 0
                        && !centered;
                    image.draw(
                        surf,
                        x,
                        y,
                        if stretch { self.w as u32 } else { image.width },
                        if stretch { self.h as u32 } else { image.height },
                        [self.x, self.y, self.x + self.w, self.y + self.h],
                    );
                }
            }
        }
    }

    fn render_button(
        &self,
        surf: &mut Surface<'_>,
        focused: bool,
        face: Option<&crate::gdi::Font>,
    ) {
        if self.is_group_box() {
            return self.render_group_box(surf, face);
        }
        if self.is_check_like() {
            return self.render_check(surf, focused, face);
        }
        let (mut x, mut y, mut w, mut h) = (self.x, self.y, self.w, self.h);
        if self.is_default() {
            // The default button's outline sits *outside* the raised
            // face, so the face shrinks by a pixel on every side.
            stroke(surf, x, y, w, h, Self::TEXT);
            x += 1;
            y += 1;
            w -= 2;
            h -= 2;
            if w <= 0 || h <= 0 {
                return;
            }
        }
        surf.fill_rect(x, y, w, h, Self::FACE);
        // Held down: the light and shadow edges swap so the face reads
        // as sunken, and the caption shifts a pixel down-right with it.
        let (tl, br) = if self.pressed {
            (Self::SHADOW, Self::LIGHT)
        } else {
            (Self::LIGHT, Self::SHADOW)
        };
        draw_edge(surf, x, y, w, h, tl, br);

        let nudge = i32::from(self.pressed);
        let text_w = crate::text::layout(face, &self.text.encode_utf16().collect::<Vec<_>>()).width;
        let tx = x + ((w - text_w) / 2).max(1) + nudge;
        let ty = y + ((h - crate::text::layout(face, &[]).height) / 2).max(0) + nudge;
        if self.image != 0 {
            return;
        }
        if self.style & BS_MULTILINE != 0 {
            self.draw_text_block(surf, face, [x + 2 + nudge, y + 2 + nudge, w - 4, h - 4]);
        } else {
            self.draw_caption(surf, tx, ty, x + w - 2, face);
        }

        if focused {
            dotted_rect(surf, x + 3, y + 3, w - 6, h - 6, Self::TEXT);
        }
    }

    /// Paint a `BS_GROUPBOX`: an etched frame with its caption let into
    /// the top edge.
    ///
    /// Win32 etches the frame the same way it etches disabled text —
    /// shadow up and left, highlight down and right — and breaks the top
    /// border for the caption rather than drawing the text over it. The
    /// frame's top runs along the middle of the caption's line, so the
    /// enclosed controls start below it.
    fn render_group_box(&self, surf: &mut Surface<'_>, face: Option<&crate::gdi::Font>) {
        let top = self.y + crate::text::layout(face, &[]).height / 2;
        let h = self.h - crate::text::layout(face, &[]).height / 2;
        if h <= 0 || self.w <= 0 {
            return;
        }
        // Etched: the shadow rectangle with a highlight one pixel
        // down-right of it, which is what gives the groove its depth.
        stroke(surf, self.x + 1, top + 1, self.w, h, Self::LIGHT);
        stroke(surf, self.x, top, self.w, h, Self::SHADOW);

        if self.text.is_empty() {
            return;
        }
        // Break the border under the caption, then stamp the text into
        // the gap. `Self::GROUP_LABEL_X` is Win32's indent.
        let text_w = crate::text::layout(face, &self.text.encode_utf16().collect::<Vec<_>>())
            .width
            .min(self.w - Self::GROUP_LABEL_X - 2);
        if text_w <= 0 {
            return;
        }
        surf.fill_rect(
            self.x + Self::GROUP_LABEL_X - 1,
            top,
            text_w + 3,
            2,
            Self::FACE,
        );
        self.draw_caption(
            surf,
            self.x + Self::GROUP_LABEL_X,
            self.y,
            self.x + self.w - 1,
            face,
        );
    }

    fn render_check(&self, surf: &mut Surface<'_>, focused: bool, face: Option<&crate::gdi::Font>) {
        let box_y = self.y + ((self.h - Self::CHECK_BOX) / 2).max(0);
        let side = Self::CHECK_BOX.min(self.h);
        // Use the shared DrawFrameControl glyphs: radio styles are round,
        // check styles remain square, with the same state and input owners.
        let code = if matches!(
            self.button_type(),
            Some(BS_RADIOBUTTON | BS_AUTORADIOBUTTON)
        ) {
            4
        } else if self.indeterminate {
            8
        } else {
            0
        };
        let state =
            code | if self.checked || self.indeterminate {
                0x400
            } else {
                0
            } | if self.pressed { 0x200 } else { 0 }
                | if self.enabled { 0 } else { 0x100 };
        crate::gdi_frame::draw_frame_control(
            surf,
            [self.x, box_y, self.x + side, box_y + side],
            4,
            state,
        );
        let tx = self.x + side + 4;
        let ty = self.y + ((self.h - crate::text::layout(face, &[]).height) / 2).max(0);
        if self.style & BS_MULTILINE != 0 {
            self.draw_text_block(surf, face, [tx, self.y, self.w - side - 4, self.h]);
        } else {
            self.draw_caption(surf, tx, ty, self.x + self.w, face);
        }
        if focused {
            dotted_rect(surf, tx - 2, self.y, self.w - side - 2, self.h, Self::TEXT);
        }
    }

    fn render_edit(&self, surf: &mut Surface<'_>, focused: bool, face: Option<&crate::gdi::Font>) {
        // A disabled edit takes the button face rather than the window
        // colour, which is how Win32 says "read-only" without changing
        // the text.
        let bg = if self.enabled {
            Self::WINDOW
        } else {
            Self::FACE
        };
        surf.fill_rect(self.x, self.y, self.w, self.h, bg);
        // Sunken: shadow along the top/left, highlight along the
        // bottom/right — the inverse of a raised button.
        draw_edge(
            surf,
            self.x,
            self.y,
            self.w,
            self.h,
            Self::SHADOW,
            Self::LIGHT,
        );
        let inner_w = self.w - 6;
        if inner_w <= 0 {
            return;
        }
        self.render_edit_text(surf, focused, face);
    }

    fn render_static(&self, surf: &mut Surface<'_>, face: Option<&crate::gdi::Font>) {
        if self.image != 0 || self.w <= 0 || self.h <= 0 {
            return;
        }
        let kind = self.style & 0x1f;
        if !matches!(kind, 0 | 1 | 2 | 11 | 12) {
            return;
        }
        self.draw_text_block(surf, face, [self.x, self.y, self.w, self.h]);
    }

    fn draw_text_block(
        &self,
        surf: &mut Surface<'_>,
        face: Option<&crate::gdi::Font>,
        [left, top, width, height]: [i32; 4],
    ) {
        if width <= 0 || height <= 0 {
            return;
        }
        let button = self.class == ControlClass::Button;
        let kind = self.style & 0x1f;
        let wrap = button || matches!(kind, 0 | 1 | 2);
        let simple = !button && kind == 11;
        let measure =
            |text: &str| crate::text::layout(face, &text.encode_utf16().collect::<Vec<_>>()).width;
        let mut lines = Vec::new();
        let text = self.text.replace("\r\n", "\n").replace('\r', "\n");
        let text = if simple {
            text.replace('\n', " ")
        } else {
            text
        };
        for paragraph in text.split('\n') {
            if !wrap {
                lines.push(paragraph.to_string());
                continue;
            }
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                let candidate = if line.is_empty() {
                    word.to_string()
                } else {
                    format!("{line} {word}")
                };
                if !line.is_empty() && measure(&candidate) > width {
                    lines.push(std::mem::take(&mut line));
                    line.push_str(word);
                } else {
                    line = candidate;
                }
            }
            lines.push(line);
        }
        let line_height = crate::text::layout(face, &[]).height.max(1);
        let block_height = line_height.saturating_mul(lines.len() as i32);
        let mut y = top
            + if button || (self.style & 0x200 != 0 && lines.len() == 1) {
                (height - block_height).max(0) / 2
            } else {
                0
            };
        let align = if button {
            match self.style & 0x300 {
                0x100 => 0,
                0x200 => 2,
                0x300 => 1,
                _ => u32::from(!self.is_check_like()),
            }
        } else {
            kind
        };
        let clip = [left, top, left + width, top + height];
        for text in lines {
            if y >= clip[3] {
                break;
            }
            let line = crate::text::layout(face, &text.encode_utf16().collect::<Vec<_>>());
            let x = left
                + match align {
                    1 => (width - line.width) / 2,
                    2 => width - line.width,
                    _ => 0,
                };
            if self.enabled || simple {
                line.draw(
                    surf,
                    x,
                    y,
                    crate::framebuffer::colorref_to_rgb565(self.text_color),
                    clip,
                );
            } else {
                line.draw(surf, x + 1, y + 1, Self::LIGHT, clip);
                line.draw(surf, x, y, Self::SHADOW, clip);
            }
            y = y.saturating_add(line_height);
        }
    }
}

fn list_aligned_x(
    face: Option<&crate::gdi::Font>,
    text: &str,
    left: i32,
    right: i32,
    format: u32,
) -> i32 {
    if format & 3 == 0 {
        return left;
    }
    let text = text.encode_utf16().collect::<Vec<_>>();
    let spare = right
        .saturating_sub(left)
        .saturating_sub(crate::text::layout(face, &text).width)
        .max(0);
    left.saturating_add(if format & 3 == 2 { spare / 2 } else { spare })
}

/// Draw `text` but stop before `right`, so a caption never bleeds out
/// of its control.
fn draw_clipped_font(
    surf: &mut Surface<'_>,
    x: i32,
    y: i32,
    text: &str,
    color: u16,
    right: i32,
    face: Option<&crate::gdi::Font>,
) {
    if face.is_none() {
        return draw_clipped(surf, x, y, text, color, right);
    }
    let line = crate::text::layout(face, &text.encode_utf16().collect::<Vec<_>>());
    let (_, h) = surf.dimensions();
    line.draw(
        surf,
        x,
        y,
        color,
        [x, y, right, y.saturating_add(line.height).min(h as i32)],
    );
}

fn draw_clipped(surf: &mut Surface<'_>, x: i32, y: i32, text: &str, color: u16, right: i32) {
    let room = (right - x).max(0);
    let max_chars = (room / font::GLYPH_W) as usize;
    if max_chars == 0 {
        return;
    }
    let shown: String = text.chars().take(max_chars).collect();
    font::draw_str(surf, x, y, &shown, color);
}

/// The classic Win32 3D edge: `tl` down the top and left, `br` up the
/// bottom and right.
pub(crate) fn draw_edge(surf: &mut Surface<'_>, x: i32, y: i32, w: i32, h: i32, tl: u16, br: u16) {
    if w <= 0 || h <= 0 {
        return;
    }
    surf.fill_rect(x, y, w, 1, tl);
    surf.fill_rect(x, y, 1, h, tl);
    surf.fill_rect(x, y + h - 1, w, 1, br);
    surf.fill_rect(x + w - 1, y, 1, h, br);
}

/// Solid one-pixel outline.
pub(crate) fn stroke(surf: &mut Surface<'_>, x: i32, y: i32, w: i32, h: i32, color: u16) {
    draw_edge(surf, x, y, w, h, color, color);
}

/// The alternating-pixel focus rectangle Windows draws inside a button
/// that holds the keyboard focus.
fn dotted_rect(surf: &mut Surface<'_>, x: i32, y: i32, w: i32, h: i32, color: u16) {
    if w <= 0 || h <= 0 {
        return;
    }
    for i in 0..w {
        if (x + i + y) % 2 == 0 {
            surf.put_pixel(x + i, y, color);
        }
        if (x + i + y + h - 1) % 2 == 0 {
            surf.put_pixel(x + i, y + h - 1, color);
        }
    }
    for j in 0..h {
        if (x + y + j) % 2 == 0 {
            surf.put_pixel(x, y + j, color);
        }
        if (x + w - 1 + y + j) % 2 == 0 {
            surf.put_pixel(x + w - 1, y + j, color);
        }
    }
}

/// What a stylus or key event did to the control set, so the caller can
/// synthesise the window message a real control would have sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    /// A push button was released inside its own rectangle, or a check
    /// box latched: the parent must receive
    /// `WM_COMMAND(MAKEWPARAM(id, BN_CLICKED), hwndChild)`.
    Clicked { parent: u32, id: u32, hwnd: u32 },
    Notify {
        parent: u32,
        id: u32,
        hwnd: u32,
        code: u32,
        index: i32,
    },
    /// The event was consumed by a control (focus change, a character
    /// typed into an edit) but produces no notification.
    Consumed,
}

/// Shell-owned common file dialog; caller buffers change only after acceptance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileDialog {
    pub thread: usize,
    pub thunk: u32,
    pub frame: crate::GuestCallFrame,
    pub ofn: u32,
    pub hwnd: u32,
    pub previous_active: u32,
    pub previous_focus: u32,
    pub directory: String,
    pub entries: Vec<(String, bool)>,
    #[serde(skip)]
    pub filter_choices: Vec<(String, Vec<String>)>,
    #[serde(skip)]
    pub filter_combo: u32,
    #[serde(skip)]
    pub image_list: u32,
    pub filters: Vec<String>,
    pub extension: String,
    pub flags: u32,
    pub save: bool,
    pub list: u32,
    pub edit: u32,
    pub path_label: u32,
    pub status_label: u32,
    pub overwrite: Option<String>,
}

/// Independent list-view selection, keyboard focus and range anchor. Kept in
/// an optional snapshot record so historical control payloads remain readable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ListSelection {
    pub selected: std::collections::BTreeSet<usize>,
    pub focused: Option<usize>,
    pub anchor: Option<usize>,
}

#[derive(Debug, Clone)]
struct ListMarquee {
    hwnd: u32,
    start: (i32, i32),
    end: (i32, i32),
    baseline: std::collections::BTreeSet<usize>,
    additive: bool,
    toggle: bool,
    started: bool,
}

const DOUBLE_CLICK_RADIUS: u32 = 4;
pub const DOUBLE_CLICK_EXTENT: u32 = 2 * DOUBLE_CLICK_RADIUS;

fn within_double_click_bounds(x: i32, y: i32, px: i32, py: i32) -> bool {
    x.abs_diff(px) <= DOUBLE_CLICK_RADIUS && y.abs_diff(py) <= DOUBLE_CLICK_RADIUS
}

#[derive(Debug, Clone, Copy)]
struct NativeClick {
    hwnd: u32,
    x: i32,
    y: i32,
    pressed_at: std::time::Instant,
    released: bool,
}

/// Every built-in control the guest has created, plus the focus.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Controls {
    /// Registry-derived device setting, recomputed at API boundaries.
    #[serde(skip, default = "default_double_click_time")]
    pub double_click_time_ms: u64,
    /// Host gesture history is intentionally not restored with a snapshot.
    #[serde(skip)]
    last_list_click: Option<(u32, usize, i32, i32, std::time::Instant)>,
    #[serde(skip)]
    native_click: Option<NativeClick>,
    #[serde(skip)]
    list_marquee: Option<ListMarquee>,
    #[serde(skip)]
    list_scroll_drag: Option<list_scroll::ScrollDrag>,
    #[serde(skip)]
    list_modifiers: (bool, bool),
    #[serde(skip)]
    pub doc_lists: std::collections::HashMap<u32, doc_list::DocList>,
    /// Latest consumed stylus position in screen coordinates.
    pub cursor_position: (i32, i32),
    /// Guest cursor selected by SetCursor. Zero means no selected cursor.
    pub cursor_handle: u32,
    /// Default IMM contexts with their IME open.
    pub ime_open_contexts: std::collections::HashSet<u32>,
    #[serde(skip)]
    pub ime_compositions: std::collections::BTreeMap<u32, ImeComposition>,
    /// ShowCursor display counters keyed by stable guest thread ID. Guest devices
    /// expose a stylus, not a mouse, so an untouched counter starts at -1.
    pub cursor_display_counts: std::collections::HashMap<u32, i32>,
    /// Screen point of the last message retrieved by each guest thread.
    pub message_positions: std::collections::HashMap<usize, (i32, i32)>,
    /// Explicit guest SetCapture ownership, separate from host button presses.
    pub pointer_capture: std::collections::HashMap<usize, u32>,
    /// Recognized holds remain valid until this stroke is released.
    pub recognized_holds: std::collections::HashSet<(usize, u32, i32, i32)>,
    pub capture_frames: Vec<(usize, u32, crate::GuestCallFrame, u32)>,
    pub tab_notify_frames: Vec<TabNotifyFrame>,
    #[serde(skip)]
    pub updown_frames: Vec<updown::UpDownFrame>,
    #[serde(skip)]
    pub common_frames: Vec<common::NotifyFrame>,
    children: Vec<ChildWindow>,
    inherited_hidden: std::collections::HashSet<u32>,
    native_origins: std::collections::HashMap<u32, (i32, i32)>,
    /// Dialog panels created from a `DLGTEMPLATE`. A child whose parent
    /// is one of these is positioned relative to it.
    panels: Vec<DialogPanel>,
    /// Handle of the control holding the input focus, or `0`.
    pub focus: u32,
    pub file_dialog: Option<FileDialog>,
    pub common_dialog_error: u32,
    /// Window currently owning Pocket PC GAPI pixels. Its panel face/backing
    /// is replaced by those pixels; ordinary child controls remain composited.
    pub direct_surface_hwnd: u32,
    next_hwnd: u32,
    /// Push button the stylus went down on. Win32 captures the mouse
    /// here: releasing outside the button cancels the click instead of
    /// notifying the parent.
    capture: u32,
}

fn default_double_click_time() -> u64 {
    500
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ImeComposition {
    pub text: Vec<u8>,
    pub reading: Vec<u8>,
}

impl ImeComposition {
    pub const MAX_BYTES: u32 = 4096;
    pub const MAX_CONTEXTS: usize = 256;

    pub fn valid(&self) -> bool {
        [&self.text, &self.reading]
            .into_iter()
            .all(|text| text.len() <= Self::MAX_BYTES as usize && text.len().is_multiple_of(2))
    }
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            double_click_time_ms: default_double_click_time(),
            last_list_click: None,
            native_click: None,
            list_marquee: None,
            list_scroll_drag: None,
            list_modifiers: (false, false),
            doc_lists: Default::default(),
            cursor_position: (0, 0),
            cursor_handle: 0,
            ime_open_contexts: Default::default(),
            ime_compositions: Default::default(),
            cursor_display_counts: Default::default(),
            message_positions: Default::default(),
            pointer_capture: Default::default(),
            recognized_holds: Default::default(),
            capture_frames: Vec::new(),
            tab_notify_frames: Vec::new(),
            updown_frames: Vec::new(),
            common_frames: Vec::new(),
            children: Vec::new(),
            inherited_hidden: Default::default(),
            native_origins: Default::default(),
            panels: Vec::new(),
            focus: 0,
            file_dialog: None,
            common_dialog_error: 0,
            direct_surface_hwnd: 0,
            next_hwnd: Self::HWND_BASE,
            capture: 0,
        }
    }
}

impl Controls {
    pub(crate) fn snapshot_copy(&self) -> Self {
        let mut saved = self.clone();
        saved.last_list_click = None;
        saved.native_click = None;
        saved.list_scroll_drag = None;
        if saved.list_marquee.is_some() {
            saved.capture = 0;
        }
        saved.list_marquee = None;
        for c in &mut saved.children {
            c.list_state_changes.clear();
        }
        saved
    }

    pub(crate) fn visual_stamp(&self, h: &mut impl std::hash::Hasher) -> Result<(), String> {
        pocket_snapshot::write_value(crate::window_compositor::HashWriter(h), self)
            .map_err(|e| e.to_string())?;
        if let Some(m) = &self.list_marquee {
            std::hash::Hash::hash(&(m.hwnd, m.start, m.end, m.started), h);
        }
        for c in &self.children {
            pocket_snapshot::write_value(
                crate::window_compositor::HashWriter(h),
                &(
                    &c.updown,
                    &c.tree,
                    &c.header,
                    &c.status_bar,
                    &c.rebar,
                    &c.list_selection,
                    &c.toolbar.labels,
                ),
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
impl Controls {
    /// First handle handed out to a control. Kept in the same
    /// `0xDEAD_xxxx` space as the other synthetic window handles, in a
    /// range wide enough that [`Self::is_child_hwnd`] can recognise one
    /// without consulting the state.
    pub const HWND_BASE: u32 = 0xDEAD_0E00;
    /// One past the last control handle.
    pub const HWND_END: u32 = 0xDEAD_0F00;

    /// Does `hwnd` fall in the control handle range? Stateless so the
    /// `IsWindow` family can answer without borrowing the kernel.
    pub fn is_child_hwnd(hwnd: u32) -> bool {
        (Self::HWND_BASE..Self::HWND_END).contains(&hwnd)
    }

    /// Register a new control and return its handle, or `0` if the
    /// handle range is exhausted.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &mut self,
        parent: u32,
        class: ControlClass,
        id: u32,
        text: String,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> u32 {
        if self.next_hwnd >= Self::HWND_END {
            return 0;
        }
        let hwnd = self.next_hwnd;
        self.next_hwnd += 1;
        self.children.push(ChildWindow {
            hwnd,
            parent,
            class,
            id,
            style,
            text,
            text_color: 0,
            background_color: None,
            x,
            y,
            w,
            h,
            visible: style & WS_VISIBLE != 0,
            enabled: style & WS_DISABLED == 0,
            pressed: false,
            checked: false,
            indeterminate: false,
            list_items: Vec::new(),
            list_text_callbacks: Vec::new(),
            list_cached_text: Vec::new(),
            list_image_callbacks: Vec::new(),
            list_images: Vec::new(),
            list_states: Vec::new(),
            list_image_lists: [0; 3],
            list_image_sizes: [(0, 0); 3],
            list_font_height: 0,
            list_scroll_y: 0,
            list_positions: Vec::new(),
            list_spacing: (75, 75),
            list_background: 0x00ffffff,
            list_text_color: 0,
            image: 0,
            list_selected: None,
            list_selection: None,
            list_state_changes: Vec::new(),
            list_report_columns: Vec::new(),
            list_subitems: Vec::new(),
            font: crate::gdi::STOCK_SYSTEM_FONT,
            choice_open: false,
            choice_row_height: 16,
            choice_popup_y: 20,
            choice_popup_h: 98,
            progress_colors: (0xff000000, 0xff000000),
            track_range: (0, 100),
            track_pos: 0,
            track_line: if class == ControlClass::Progress {
                10
            } else {
                1
            },
            track_page: 20,
            track_tick_freq: 1,
            track_ticks: Vec::new(),
            toolbar: ToolbarState::default(),
            updown: Default::default(),
            tree: Default::default(),
            header: Default::default(),
            status_bar: Default::default(),
            rebar: Default::default(),
            tab: TabState::default(),
            edit: EditState::default(),
        });
        hwnd
    }

    /// Register a dialog panel, replacing any previous one with the same
    /// handle — a guest that recreates a dialog gets a fresh panel
    /// rather than two stacked on each other.
    pub fn add_panel(&mut self, panel: DialogPanel) {
        self.panels.retain(|p| p.hwnd != panel.hwnd);
        self.panels.push(panel);
    }

    /// Panels are composited bottom to top. Activation can bring an older
    /// modeless dialog above a newer one without destroying either window.
    pub fn raise_panel(&mut self, hwnd: u32) {
        if let Some(index) = self.panels.iter().position(|p| p.hwnd == hwnd) {
            let panel = self.panels.remove(index);
            self.panels.push(panel);
        }
    }

    /// Reorder a child among siblings, stored bottom to top for painting and
    /// reverse hit testing. HWND_TOP/TOPMOST/NOTOPMOST raise; HWND_BOTTOM lowers.
    pub fn set_child_z_order(&mut self, hwnd: u32, insert_after: u32) -> bool {
        let Some(index) = self.children.iter().position(|c| c.hwnd == hwnd) else {
            return false;
        };
        let parent = self.children[index].parent;
        if insert_after == hwnd {
            return false;
        }
        if !matches!(insert_after, 0 | 1 | 0xffff_ffff | 0xffff_fffe)
            && !self
                .children
                .iter()
                .any(|c| c.hwnd == insert_after && c.parent == parent)
        {
            return false;
        }
        let child = self.children.remove(index);
        let target = match insert_after {
            1 => self
                .children
                .iter()
                .position(|c| c.parent == parent)
                .unwrap_or(self.children.len()),
            0 | 0xffff_ffff | 0xffff_fffe => self
                .children
                .iter()
                .rposition(|c| c.parent == parent)
                .map_or(self.children.len(), |i| i + 1),
            _ => self
                .children
                .iter()
                .position(|c| c.hwnd == insert_after)
                .unwrap(),
        };
        self.children.insert(target, child);
        true
    }

    pub fn update_choice_fonts(&mut self, gdi: &crate::gdi::GdiState) {
        for child in &mut self.children {
            if child.class == ControlClass::ListView {
                let face = crate::text::selected(gdi, child.font);
                child.list_font_height = crate::text::layout(face.as_ref(), &[]).height;
            }
            if matches!(child.class, ControlClass::ComboBox | ControlClass::ListBox) {
                let face = crate::text::selected(gdi, child.font);
                child.choice_row_height =
                    (crate::text::layout(face.as_ref(), &[]).height + 4).max(16);
            }
        }
    }

    pub fn layout_choice_popups(&mut self, screen_h: i32) {
        let positions: Vec<_> = self
            .children
            .iter()
            .filter(|c| c.class == ControlClass::ComboBox && c.choice_open)
            .filter_map(|c| self.screen_rect(c.hwnd).map(|r| (c.hwnd, r.1)))
            .collect();
        for (hwnd, y) in positions {
            if let Some(c) = self.get_mut(hwnd) {
                c.layout_choice_popup(y, screen_h);
            }
        }
    }

    /// Dropdown lists are popup surfaces, not part of their header's HWND rect.
    pub fn choice_popup_rects(&self) -> impl Iterator<Item = (u32, (i32, i32, i32, i32))> + '_ {
        self.children.iter().filter_map(|child| {
            if child.class != ControlClass::ComboBox
                || !child.choice_open
                || child.w <= 0
                || child.choice_popup_h <= 0
                || !self.is_showing(child)
            {
                return None;
            }
            let (ox, oy) = self.parent_origin(child.parent);
            Some((
                child.hwnd,
                (
                    child.x.saturating_add(ox),
                    child
                        .y
                        .saturating_add(oy)
                        .saturating_add(child.choice_popup_y),
                    child.w,
                    child.choice_popup_h,
                ),
            ))
        })
    }

    pub(crate) fn render_choice_popups(&self, surf: &mut Surface<'_>, gdi: &crate::gdi::GdiState) {
        for (hwnd, _) in self.choice_popup_rects() {
            let child = self.get(hwnd).unwrap();
            let (ox, oy) = self.parent_origin(child.parent);
            let mut moved = child.clone();
            moved.x = moved.x.saturating_add(ox);
            moved.y = moved.y.saturating_add(oy);
            let face = crate::text::selected(gdi, child.font);
            moved.render_choice_items(surf, face.as_ref());
        }
    }

    /// Clicking another control or the client dismisses the old dropdown.
    /// Keep a click inside its header/list for normal toggle/selection handling.
    pub fn dismiss_choice_popups_at(&mut self, x: i32, y: i32) -> bool {
        let hit = self.hit_test(x, y);
        let mut changed = false;
        for child in &mut self.children {
            if child.class == ControlClass::ComboBox && child.choice_open && hit != Some(child.hwnd)
            {
                child.choice_open = false;
                changed = true;
            }
        }
        changed
    }

    /// Panel handles in compositing order, bottom to top.
    pub fn panel_handles(&self) -> impl DoubleEndedIterator<Item = u32> + '_ {
        self.panels.iter().map(|panel| panel.hwnd)
    }

    pub fn panel(&self, hwnd: u32) -> Option<&DialogPanel> {
        self.panels.iter().find(|p| p.hwnd == hwnd)
    }

    pub fn panel_mut(&mut self, hwnd: u32) -> Option<&mut DialogPanel> {
        self.panels.iter_mut().find(|p| p.hwnd == hwnd)
    }

    /// Screen-space origin a child's coordinates are relative to: its
    /// panel's client origin, or `(0, 0)` for a control parented
    /// straight to a full-screen frame window.
    pub fn set_native_origins(&mut self, origins: std::collections::HashMap<u32, (i32, i32)>) {
        self.native_origins = origins;
    }
    fn parent_origin(&self, mut parent: u32) -> (i32, i32) {
        let (mut x, mut y) = (0i32, 0i32);
        for _ in 0..64 {
            if let Some(p) = self.panel(parent) {
                let (a, b) = self
                    .native_origins
                    .get(&parent)
                    .copied()
                    .unwrap_or_else(|| p.client_origin());
                return (x.saturating_add(a), y.saturating_add(b));
            }
            if let Some(c) = self.get(parent) {
                x = x.saturating_add(c.x);
                y = y.saturating_add(c.y);
                parent = c.parent;
                continue;
            }
            if let Some(&(a, b)) = self.native_origins.get(&parent) {
                return (x.saturating_add(a), y.saturating_add(b));
            }
            break;
        }
        (x, y)
    }

    /// A child's rectangle in screen coordinates.
    pub fn screen_rect(&self, hwnd: u32) -> Option<(i32, i32, i32, i32)> {
        let child = self.get(hwnd)?;
        let (ox, oy) = self.parent_origin(child.parent);
        // A dropdown's requested height reserves room for its popup. The
        // closed control has only the header's height, even while the separate
        // list is open. Native rebars use this rectangle to measure their band.
        let height = if child.class == ControlClass::ComboBox {
            child.choice_window_height()
        } else {
            child.h
        };
        Some((
            child.x.saturating_add(ox),
            child.y.saturating_add(oy),
            child.w,
            height,
        ))
    }

    pub fn get(&self, hwnd: u32) -> Option<&ChildWindow> {
        self.children.iter().find(|c| c.hwnd == hwnd)
    }

    pub fn get_mut(&mut self, hwnd: u32) -> Option<&mut ChildWindow> {
        self.children.iter_mut().find(|c| c.hwnd == hwnd)
    }

    pub fn has_list_marquee(&self) -> bool {
        self.list_marquee.as_ref().is_some_and(|m| m.started)
    }
    pub(crate) fn list_marquee_stamp(&self) -> Option<(u32, (i32, i32), (i32, i32), bool)> {
        self.list_marquee
            .as_ref()
            .map(|m| (m.hwnd, m.start, m.end, m.started))
    }
    pub(crate) fn render_list_marquee(
        &self,
        surf: &mut Surface<'_>,
        hwnd: u32,
        origin: (i32, i32),
    ) {
        let Some(child) = self.get(hwnd).filter(|c| self.is_showing(c)) else {
            return;
        };
        if let Some(m) = self
            .list_marquee
            .as_ref()
            .filter(|m| m.hwnd == hwnd && m.started)
        {
            let r = [
                m.start.0.min(m.end.0),
                m.start.1.min(m.end.1) - child.list_scroll_y,
                m.start.0.max(m.end.0),
                m.start.1.max(m.end.1) - child.list_scroll_y,
            ];
            let (sw, sh) = surf.dimensions();
            let clip = [
                origin.0.saturating_neg().max(0),
                origin.1.saturating_neg().max(child.list_header_height()),
                (sw as i32).saturating_sub(origin.0).min(child.w),
                (sh as i32).saturating_sub(origin.1).min(child.h),
            ];
            let mut dot = |xx: i32, yy: i32| {
                if xx >= clip[0]
                    && xx < clip[2]
                    && yy >= clip[1]
                    && yy < clip[3]
                    && (xx ^ yy) & 1 == 0
                {
                    let (sx, sy) = (origin.0 + xx, origin.1 + yy);
                    let (sw, sh) = surf.dimensions();
                    if sx >= 0 && sy >= 0 && sx < sw as i32 && sy < sh as i32 {
                        let offset = (sy as usize * sw as usize + sx as usize) * 2;
                        let pixel = u16::from_le_bytes(
                            surf.pixels()[offset..offset + 2].try_into().unwrap(),
                        );
                        surf.put_pixel(sx, sy, pixel ^ 0xffff);
                    }
                }
            };
            for xx in r[0].max(clip[0])..r[2].min(clip[2]) {
                dot(xx, r[1]);
                if r[3] - 1 != r[1] {
                    dot(xx, r[3] - 1);
                }
            }
            for yy in r[1].saturating_add(1).max(clip[1])..r[3].saturating_sub(1).min(clip[3]) {
                dot(r[0], yy);
                if r[2] - 1 != r[0] {
                    dot(r[2] - 1, yy);
                }
            }
        }
    }
    pub(crate) fn render_list_marquee_on_screen(&self, surf: &mut Surface<'_>) {
        if let Some(m) = &self.list_marquee {
            if let Some((x, y, _, _)) = self.screen_rect(m.hwnd) {
                self.render_list_marquee(surf, m.hwnd, (x, y));
            }
        }
    }
    pub fn set_list_modifiers(&mut self, shift: bool, control: bool) {
        self.list_modifiers = (shift, control);
    }
    pub fn take_list_state_changes(&mut self) -> Vec<(u32, usize, u32, u32)> {
        self.children
            .iter_mut()
            .flat_map(|c| {
                let hwnd = c.hwnd;
                std::mem::take(&mut c.list_state_changes)
                    .into_iter()
                    .map(move |(i, old, new)| (hwnd, i, old, new))
            })
            .collect()
    }
    pub(crate) fn snapshot_list_selections(&self) -> std::collections::HashMap<u32, ListSelection> {
        self.children
            .iter()
            .filter_map(|c| c.list_selection.clone().map(|s| (c.hwnd, s)))
            .collect()
    }
    pub(crate) fn validate_list_selections(
        &self,
        rows: &std::collections::HashMap<u32, ListSelection>,
    ) -> Result<(), String> {
        if rows.len() > 4096
            || rows.values().map(|s| s.selected.len()).sum::<usize>() > 0x100000
            || rows.iter().any(|(hwnd, s)| {
                self.get(*hwnd).is_none_or(|c| {
                    c.class != ControlClass::ListView
                        || s.selected.iter().any(|&i| i >= c.list_items.len())
                        || [s.focused, s.anchor]
                            .into_iter()
                            .flatten()
                            .any(|i| i >= c.list_items.len())
                        || c.style & 4 != 0 && s.selected.len() > 1
                })
            })
        {
            return Err("Invalid saved list-view selection".into());
        }
        Ok(())
    }
    pub(crate) fn snapshot_list_states(&self) -> std::collections::HashMap<u32, Vec<u32>> {
        self.children
            .iter()
            .filter(|control| !control.list_states.is_empty())
            .map(|control| (control.hwnd, control.list_states.clone()))
            .collect()
    }
    pub(crate) fn validate_list_states(
        &self,
        rows: &std::collections::HashMap<u32, Vec<u32>>,
    ) -> Result<(), String> {
        if rows.len() > 4096
            || rows.values().map(Vec::len).sum::<usize>() > 0x100000
            || rows.iter().any(|(hwnd, states)| {
                self.get(*hwnd).is_none_or(|control| {
                    control.class != ControlClass::ListView
                        || states.len() != control.list_items.len()
                })
            })
        {
            return Err("Invalid saved list-view row state".into());
        }
        Ok(())
    }
    pub fn snapshot_edits(&self) -> std::collections::HashMap<u32, EditState> {
        self.children
            .iter()
            .filter(|c| c.class == ControlClass::Edit && c.edit != EditState::default())
            .map(|c| (c.hwnd, c.edit.clone()))
            .collect()
    }
    pub fn validate_edits(
        &self,
        edits: &std::collections::HashMap<u32, EditState>,
    ) -> Result<(), String> {
        if edits.keys().any(|hwnd| {
            self.get(*hwnd)
                .is_none_or(|c| c.class != ControlClass::Edit)
        }) {
            return Err("checkpoint EDIT state has no matching edit control".into());
        }
        for (hwnd, edit) in edits {
            let control = self.get(*hwnd).unwrap();
            let valid_selection = |selection: Option<(u32, u32)>, text: &str| {
                selection.is_none_or(|(start, end)| {
                    start.max(end) as usize <= text.encode_utf16().count()
                })
            };
            if edit.list_item.is_some()
                && self
                    .get(control.parent)
                    .is_none_or(|parent| parent.class != ControlClass::ListView)
            {
                return Err("checkpoint label editor has no list view".into());
            }
            if edit.first_line > 0x100000
                || edit.scroll_x < 0
                || edit.scroll_x > 0x10000000
                || edit.limit > 0x7ffffffe
                || edit.tab_stops.len() > 1024
                || edit.tab_stops.iter().any(|stop| *stop <= 0)
                || edit.tab_stops.windows(2).any(|pair| pair[0] >= pair[1])
                || !valid_selection(edit.selection, &control.text)
                || edit.undo.as_ref().is_some_and(|(text, selection)| {
                    text.encode_utf16().count() > 0x100000 || !valid_selection(*selection, text)
                })
            {
                return Err("checkpoint EDIT state exceeds its supported extent".into());
            }
        }
        Ok(())
    }
    pub fn restore_edits(&mut self, edits: std::collections::HashMap<u32, EditState>) {
        for (hwnd, edit) in edits {
            if let Some(child) = self.get_mut(hwnd).filter(|c| c.class == ControlClass::Edit) {
                child.edit = edit;
            }
        }
    }
    /// Native modal pumps retain the original recipient through pointer-up.
    pub fn captured_list_view(&self) -> Option<u32> {
        self.get(self.capture)
            .filter(|c| c.class == ControlClass::ListView && c.enabled && self.is_showing(c))
            .map(|c| c.hwnd)
    }

    pub fn captured_control_parent(&self) -> Option<u32> {
        self.get(self.capture).map(|c| c.parent)
    }

    pub fn children_of(&self, parent: u32) -> Vec<u32> {
        self.children
            .iter()
            .filter(|c| c.parent == parent)
            .map(|c| c.hwnd)
            .collect()
    }

    pub fn by_id(&self, parent: u32, id: u32) -> Option<&ChildWindow> {
        self.children
            .iter()
            .find(|c| c.parent == parent && c.id == id)
    }

    /// `CheckRadioButton`: check the control with id `check` and clear
    /// every other control in `first..=last`, returning how many were
    /// touched.
    ///
    /// The range is matched on id rather than on style, because that is
    /// what the API contract says — an app is free to pass a range that
    /// happens to include a static, and the real one clears it too.
    /// `parent` is honoured so a dialog cannot reach into another one's
    /// controls that happen to share ids.
    pub fn check_radio_range(&mut self, parent: u32, first: u32, last: u32, check: u32) -> usize {
        let mut hit = 0;
        for child in &mut self.children {
            if child.parent != parent || child.id < first || child.id > last {
                continue;
            }
            child.set_check_state(u32::from(child.id == check));
            hit += 1;
        }
        hit
    }

    /// Nothing to paint and nothing to hit.
    pub fn is_empty(&self) -> bool {
        self.children.is_empty() && self.panels.is_empty()
    }

    /// Conservative paint preflight: hidden controls and a direct GAPI panel
    /// have no pixels to replay, but visible children/popups still do.
    pub fn has_visible_content(&self) -> bool {
        self.children.iter().any(|c| self.is_showing(c))
            || self.panels.iter().any(|p| {
                p.visible
                    && p.w > 0
                    && p.h > 0
                    && !self.inherited_hidden.contains(&p.hwnd)
                    && (self.direct_surface_hwnd == 0 || self.direct_surface_hwnd != p.hwnd)
            })
    }

    /// Drop a control and anything that referred to it.
    pub fn destroy(&mut self, hwnd: u32) {
        if self.native_click.is_some_and(|click| click.hwnd == hwnd) {
            self.native_click = None;
        }
        if self.list_scroll_drag.is_some_and(|drag| drag.hwnd == hwnd) {
            self.list_scroll_drag = None;
        }
        if self
            .last_list_click
            .is_some_and(|(owner, _, _, _, _)| owner == hwnd)
        {
            self.last_list_click = None;
        }

        for c in &mut self.children {
            if c.class == ControlClass::UpDown && c.updown.buddy == hwnd {
                c.updown.buddy = 0;
                c.updown.aligned_buddy = 0;
            }
        }

        if self.list_marquee.as_ref().is_some_and(|m| m.hwnd == hwnd) {
            self.list_marquee = None;
        }
        self.doc_lists.remove(&hwnd);
        self.recognized_holds
            .retain(|(_, owner, _, _)| *owner != hwnd);
        self.pointer_capture.retain(|_, owner| *owner != hwnd);
        self.children.retain(|c| c.hwnd != hwnd);
        if self.focus == hwnd {
            self.focus = 0;
        }
        if self.capture == hwnd {
            self.capture = 0;
        }
    }

    /// Drop every control owned by `parent` — a top-level window going
    /// away takes its children with it, and a dialog takes its panel.
    pub fn destroy_children_of(&mut self, parent: u32) {
        self.pointer_capture.retain(|_, owner| *owner != parent);
        let doomed: Vec<u32> = self
            .children
            .iter()
            .filter(|c| c.parent == parent)
            .map(|c| c.hwnd)
            .collect();
        for hwnd in doomed {
            self.destroy(hwnd);
        }
        self.panels.retain(|p| p.hwnd != parent);
        if self.direct_surface_hwnd == parent {
            self.direct_surface_hwnd = 0;
        }
    }

    /// Recomputed from the kernel window tree before presentation/input.
    /// Keep inherited state separate from each window's own WS_VISIBLE bit.
    pub fn set_inherited_hidden(&mut self, hidden: std::collections::HashSet<u32>) {
        self.inherited_hidden = hidden;
        if self.inherited_hidden.contains(&self.capture) {
            self.list_marquee = None;
            self.list_scroll_drag = None;
            if let Some(child) = self.get_mut(self.capture) {
                child.pressed = false;
                child.header.pressed = None;
                child.toolbar.cancel_press();
            }
            self.capture = 0;
        }
    }
    /// Cancel transient control input without changing its persistent value.
    pub fn cancel_capture(&mut self) {
        self.native_click = None;
        self.cancel_input(self.capture);
        // A foreground/snapshot input reset also dismisses popup windows,
        // including combos which did not leave a button press captured.
        for child in &mut self.children {
            if child.class == ControlClass::ComboBox {
                child.choice_open = false;
            }
        }
    }
    /// Track raw client clicks after routing to a double-click-aware window.
    /// A consumed event has no native target, even if an HLE control handles it.
    pub fn native_left_click(
        &mut self,
        event: crate::InputEvent,
        target: Option<u32>,
        now: std::time::Instant,
    ) -> bool {
        match event {
            crate::InputEvent::PointerDown { x, y } => {
                let previous = self.native_click.take();
                let Some(hwnd) = target else {
                    return false;
                };
                let (x, y) = (i32::from(x), i32::from(y));
                if previous.is_some_and(|click| {
                    click.released
                        && click.hwnd == hwnd
                        && within_double_click_bounds(x, y, click.x, click.y)
                        && now.saturating_duration_since(click.pressed_at)
                            <= std::time::Duration::from_millis(self.double_click_time_ms)
                }) {
                    return true;
                }
                self.native_click = Some(NativeClick {
                    hwnd,
                    x,
                    y,
                    pressed_at: now,
                    released: false,
                });
            }
            crate::InputEvent::PointerUp { x, y } => {
                self.native_click = self.native_click.take().and_then(|mut click| {
                    if click.released
                        || Some(click.hwnd) != target
                        || !within_double_click_bounds(i32::from(x), i32::from(y), click.x, click.y)
                    {
                        return None;
                    }
                    click.released = true;
                    Some(click)
                });
            }
            crate::InputEvent::PointerMove { x, y } => {
                if self.native_click.is_some_and(|click| {
                    !click.released
                        && !within_double_click_bounds(i32::from(x), i32::from(y), click.x, click.y)
                }) {
                    self.native_click = None;
                }
            }
            _ => {}
        }
        false
    }

    pub fn cancel_input(&mut self, hwnd: u32) {
        if self.list_scroll_drag.is_some_and(|drag| drag.hwnd == hwnd) {
            self.list_scroll_drag = None;
        }
        if self.list_marquee.as_ref().is_some_and(|m| m.hwnd == hwnd) {
            self.list_marquee = None;
        }
        if self.capture == hwnd {
            self.capture = 0;
        }
        if let Some(c) = self.get_mut(hwnd) {
            c.pressed = false;
            c.header.pressed = None;
            c.toolbar.cancel_press();
            c.choice_open = false;
        }
    }
    pub fn window_handles(&self) -> impl Iterator<Item = u32> + '_ {
        self.children
            .iter()
            .map(|c| c.hwnd)
            .chain(self.panels.iter().map(|p| p.hwnd))
    }
    pub fn own_visibility(&self, hwnd: u32) -> Option<bool> {
        self.get(hwnd)
            .map(|c| c.visible)
            .or_else(|| self.panel(hwnd).map(|p| p.visible))
    }
    /// Is this control on screen — itself visible, and inside a panel
    /// that is?
    fn is_showing(&self, child: &ChildWindow) -> bool {
        child.visible
            && !self.inherited_hidden.contains(&child.hwnd)
            && self.panel(child.parent).map(|p| p.visible).unwrap_or(true)
    }

    /// `IsWindowVisible` for anything we own: a control, or a dialog
    /// panel. `None` means the handle is not one of ours, and the caller
    /// should answer for it however it answers for top-level windows.
    ///
    /// Answering this honestly matters more than it looks. Solitaire
    /// builds its status readouts hidden, then asks whether they are
    /// visible before showing them; a handle that always claims to be
    /// visible makes the app skip its own `ShowWindow` and the Time and
    /// Score fields never appear.
    pub fn visible_color_controls(&self) -> impl Iterator<Item = &ChildWindow> {
        self.children.iter().filter(|c| {
            c.class != ControlClass::ListView
                && self.is_showing(c)
                && c.w > 0
                && c.h > 0
                && !(c.class == ControlClass::Button && c.style & 0xf == 0xb)
        })
    }
    pub fn visible_list_views(&self) -> impl Iterator<Item = &ChildWindow> {
        self.children.iter().filter(|c| {
            c.class == ControlClass::ListView && self.is_showing(c) && c.w > 0 && c.h > 0
        })
    }
    pub fn owner_draw_controls(&self) -> impl Iterator<Item = &ChildWindow> {
        self.children.iter().filter(|c| {
            self.is_showing(c)
                && c.w > 0
                && c.h > 0
                && c.class == ControlClass::Button
                && c.style & 0xf == 0xb
        })
    }
    pub fn is_visible(&self, hwnd: u32) -> Option<bool> {
        if let Some(child) = self.get(hwnd) {
            return Some(self.is_showing(child));
        }
        self.panel(hwnd)
            .map(|p| p.visible && !self.inherited_hidden.contains(&hwnd))
    }

    /// Topmost visible control under `(x, y)`, in screen coordinates.
    /// Later-created controls sit on top, matching the z-order a freshly
    /// built dialog has.
    ///
    /// Group boxes are skipped: they enclose the controls they label, so
    /// a frame that answered a hit test would shadow every radio inside
    /// it whenever the z-order put it on top.
    pub fn hit_test(&self, x: i32, y: i32) -> Option<u32> {
        // A modeless dialog can be raised above a newer dialog without
        // recreating its children. Use the same panel order as painting;
        // reverse child creation order alone targets the covered dialog.
        let panel = self.panels.iter().rev().find(|p| {
            let (client_x, client_y) = self.parent_origin(p.hwnd);
            let (local_x, local_y) = p.client_origin();
            let left = client_x.saturating_sub(local_x.saturating_sub(p.x));
            let top = client_y.saturating_sub(local_y.saturating_sub(p.y));
            p.visible
                && !self.inherited_hidden.contains(&p.hwnd)
                && x >= left
                && y >= top
                && x < left.saturating_add(p.w)
                && y < top.saturating_add(p.h)
        });
        let mut decoration = None;
        self.children
            .iter()
            .rev()
            .filter(|c| c.class == ControlClass::ComboBox && c.choice_open)
            .chain(
                self.children
                    .iter()
                    .rev()
                    .filter(|c| !(c.class == ControlClass::ComboBox && c.choice_open)),
            )
            .filter(|c| {
                let (ox, oy) = self.parent_origin(c.parent);
                panel.is_none_or(|p| c.parent == p.hwnd)
                    && !c.is_group_box()
                    && self.is_showing(c)
                    && c.contains(x - ox, y - oy)
            })
            .find(|c| {
                // A passive label yields to a sibling underneath. Keep it as
                // fallback so clicks on decoration still reach the dialog.
                if panel.is_some() && c.class == ControlClass::Static && c.style & 0x100 == 0 {
                    decoration.get_or_insert(c.hwnd);
                    return false;
                }
                true
            })
            .map(|c| c.hwnd)
            .or(decoration)
    }

    /// Stylus down. Takes the focus, and arms a push button.
    pub fn pointer_down(&mut self, x: i32, y: i32) -> Option<ControlAction> {
        self.pointer_down_impl(x, y, None)
    }
    pub fn pointer_down_with_fonts(
        &mut self,
        x: i32,
        y: i32,
        gdi: &crate::gdi::GdiState,
    ) -> Option<ControlAction> {
        self.pointer_down_impl(x, y, Some(gdi))
    }
    /// Select a list-view row with the secondary button without arming a
    /// primary click or changing a primary drag's existing capture.
    pub fn list_view_right_down(&mut self, x: i32, y: i32, _gdi: &crate::gdi::GdiState) {
        if !self.hit_test(x, y).is_some_and(|h| {
            self.get(h)
                .is_some_and(|c| c.class == ControlClass::ListView && c.enabled)
        }) {
            return;
        }
        let hwnd = self.hit_test(x, y).unwrap();
        let (ox, oy) = self.parent_origin(self.get(hwnd).unwrap().parent);
        let child = self.get_mut(hwnd).unwrap();
        if let Some(i) = child.list_item_at_point(x - ox - child.x, y - oy - child.y) {
            if child.list_item_state(i) & 2 == 0 {
                child.select_list_item(i, false, false);
            } else {
                child.change_list_selection(|s| s.focused = Some(i));
            }
        }
        self.focus = hwnd;
        self.last_list_click = None;
    }
    fn pointer_down_impl(
        &mut self,
        x: i32,
        y: i32,
        gdi: Option<&crate::gdi::GdiState>,
    ) -> Option<ControlAction> {
        self.list_marquee = None;
        let (shift, control) = self.list_modifiers;
        self.dismiss_choice_popups_at(x, y);
        let hit = self.hit_test(x, y);
        let same_item = self.last_list_click.is_some_and(|(owner, index, _, _, _)| {
            hit == Some(owner)
                && self.get(owner).is_some_and(|c| {
                    let (ox, oy) = self.parent_origin(c.parent);
                    c.enabled && c.list_item_at_point(x - ox - c.x, y - oy - c.y) == Some(index)
                })
        });
        if !same_item {
            self.last_list_click = None;
        }
        let hwnd = hit?;
        let origin = self
            .get(hwnd)
            .map(|c| self.parent_origin(c.parent))
            .unwrap_or((0, 0));
        let face = gdi.and_then(|g| {
            self.get(hwnd)
                .and_then(|c| crate::text::selected(g, c.font))
        });
        if self.list_scroll_down(hwnd, x, y) {
            return Some(ControlAction::Consumed);
        }
        let child = self.get_mut(hwnd)?;
        if child.class == ControlClass::Edit {
            if child.enabled {
                child.edit_hit(
                    x - origin.0 - child.x,
                    y - origin.1 - child.y,
                    false,
                    face.as_ref(),
                );
                self.focus = hwnd;
                self.capture = hwnd;
            }
            return Some(ControlAction::Consumed);
        }
        if matches!(child.class, ControlClass::TreeView | ControlClass::Header) {
            if !child.enabled {
                return Some(ControlAction::Consumed);
            }
            let result = child.common_pointer(
                x.saturating_sub(origin.0).saturating_sub(child.x),
                y.saturating_sub(origin.1).saturating_sub(child.y),
            );
            if child.class == ControlClass::Header && child.header.pressed.is_some() {
                self.capture = hwnd;
            }
            self.focus = hwnd;
            return result.or(Some(ControlAction::Consumed));
        }
        if child.class == ControlClass::UpDown {
            if !child.enabled {
                return Some(ControlAction::Consumed);
            }
            let (cx, cy) = (x - origin.0 - child.x, y - origin.1 - child.y);
            let forward = if child.style & 0x40 != 0 {
                cx >= child.w / 2
            } else {
                cy < child.h / 2
            };
            let action = child.updown_action(forward);
            self.focus = hwnd;
            return Some(action);
        }
        if child.class == ControlClass::Tab {
            if !child.enabled {
                return Some(ControlAction::Consumed);
            }
            let hit = child.tab_hit(x - origin.0 - child.x, y - origin.1 - child.y);
            self.focus = hwnd;
            if let Some(index) = hit {
                self.capture = hwnd;
                let child = self.get_mut(hwnd).unwrap();
                child.tab.focus = Some(index);
                if child.tab.selected != Some(index) {
                    return Some(ControlAction::Notify {
                        parent: child.parent,
                        id: child.id,
                        hwnd,
                        code: (-552i32) as u32,
                        index: index as i32,
                    });
                }
            }
            return Some(ControlAction::Consumed);
        }
        self.press_standard_control(hwnd, x, y, origin, (shift, control))
    }

    fn press_standard_control(
        &mut self,
        hwnd: u32,
        x: i32,
        y: i32,
        origin: (i32, i32),
        modifiers: (bool, bool),
    ) -> Option<ControlAction> {
        let child = self.get_mut(hwnd)?;
        if matches!(child.class, ControlClass::ListBox | ControlClass::ComboBox) && child.enabled {
            self.focus = hwnd;
            let child = self.get_mut(hwnd).unwrap();
            let combo = child.class == ControlClass::ComboBox;
            let local_y = y - origin.1 - child.y;
            if combo && (0..child.choice_closed_height()).contains(&local_y) {
                child.choice_open = !child.choice_open;
                return Some(ControlAction::Consumed);
            }
            let index = ((local_y - if combo { child.choice_popup_y + 1 } else { 1 }).max(0)
                / child.choice_row_height
                + child.list_scroll_y.max(0)) as usize;
            if index < child.list_items.len() {
                child.select_choice(Some(index));
                child.choice_open = false;
                return Some(ControlAction::Notify {
                    parent: child.parent,
                    id: child.id,
                    hwnd,
                    code: if combo { 9 } else { 1 }, // CBN_SELENDOK / LBN_SELCHANGE
                    index: index as i32,
                });
            }
            return Some(ControlAction::Consumed);
        }
        if child.class == ControlClass::ScrollBar && child.enabled {
            let vertical = child.style & 1 != 0;
            let at = if vertical {
                y - origin.1 - child.y
            } else {
                x - origin.0 - child.x
            };
            let len = if vertical { child.h } else { child.w };
            let arrow = if vertical { child.w } else { child.h };
            let code = if at < arrow {
                0
            } else if at >= len - arrow {
                1
            } else if at < len / 2 {
                2
            } else {
                3
            };
            return Some(ControlAction::Notify {
                parent: child.parent,
                id: child.id,
                hwnd,
                code,
                index: child.track_pos,
            });
        }
        if child.class == ControlClass::Toolbar && child.enabled {
            let i = child.toolbar_item_at(x - origin.0 - child.x, y - origin.1 - child.y);
            child.toolbar.pressed = i;
            if let Some(i) = i {
                child.toolbar.buttons[i][2] |= 2;
                self.capture = hwnd;
            }
            return Some(ControlAction::Consumed);
        }
        if child.class == ControlClass::ListView && child.enabled {
            return self.press_list(hwnd, x, y, origin, modifiers);
        }
        if child.class == ControlClass::Static {
            // STATIC is transparent to stylus input unless SS_NOTIFY is set.
            if child.style & 0x100 == 0 {
                return None;
            }
            if child.enabled {
                self.capture = hwnd;
            }
            return Some(ControlAction::Consumed);
        }
        if !child.is_focusable() {
            return Some(ControlAction::Consumed);
        }
        if child.class == ControlClass::Button {
            child.pressed = true;
            self.capture = hwnd;
        }
        self.focus = hwnd;
        Some(ControlAction::Consumed)
    }

    fn press_list(
        &mut self,
        hwnd: u32,
        x: i32,
        y: i32,
        origin: (i32, i32),
        modifiers: (bool, bool),
    ) -> Option<ControlAction> {
        let (shift, control) = modifiers;
        let child = self.get_mut(hwnd)?;
        if let Some(index) =
            child.list_item_at_point(x - origin.0 - child.x, y - origin.1 - child.y)
        {
            child.select_list_item(index, shift, control);
            self.capture = hwnd;
            self.focus = hwnd;
            return Some(ControlAction::Consumed);
        }
        let start = (
            x - origin.0 - child.x,
            y - origin.1 - child.y + child.list_scroll_y,
        );
        let baseline = child.current_list_selection().selected;
        let multi = child.style & 4 == 0;
        if !control && !shift {
            child.change_list_selection(|s| s.selected.clear());
        }
        self.capture = hwnd;
        self.focus = hwnd;
        if multi {
            self.list_marquee = Some(ListMarquee {
                hwnd,
                start,
                end: start,
                baseline,
                additive: control || shift,
                toggle: control,
                started: false,
            });
        }
        Some(ControlAction::Consumed)
    }

    fn move_list_marquee(&mut self, x: i32, y: i32) -> Option<ControlAction> {
        let hwnd = self.capture;
        if self.list_marquee.as_ref().is_some_and(|m| m.hwnd == hwnd) {
            let mut m = self.list_marquee.take().unwrap();
            let child = self.get(hwnd)?;
            if !child.enabled || !self.is_showing(child) {
                self.capture = 0;
                return Some(ControlAction::Consumed);
            }
            let (ox, oy) = self.parent_origin(child.parent);
            let local = (
                (x - ox - child.x).clamp(0, child.w.max(0)),
                (y - oy - child.y).clamp(
                    child.list_header_height(),
                    child.h.max(child.list_header_height()),
                ) + child.list_scroll_y,
            );
            m.end = local;
            m.started |= local.0.abs_diff(m.start.0) >= 4 || local.1.abs_diff(m.start.1) >= 4;
            if m.started {
                let r = [
                    m.start.0.min(local.0),
                    m.start.1.min(local.1),
                    m.start.0.max(local.0),
                    m.start.1.max(local.1),
                ];
                let hits: std::collections::BTreeSet<_> = (0..child.list_items.len())
                    .filter(|&i| {
                        let (a, b) = child.list_item_position(i);
                        let (w, h) = child.list_item_size();
                        a < r[2]
                            && a.saturating_add(w) > r[0]
                            && b < r[3]
                            && b.saturating_add(h) > r[1]
                    })
                    .collect();
                self.get_mut(hwnd)?.change_list_selection(|s| {
                    s.selected = if m.toggle {
                        m.baseline.symmetric_difference(&hits).copied().collect()
                    } else if m.additive {
                        m.baseline.union(&hits).copied().collect()
                    } else {
                        hits
                    };
                });
            }
            self.list_marquee = Some(m);
            return Some(ControlAction::Consumed);
        }
        None
    }

    pub fn pointer_move_with_fonts(
        &mut self,
        x: i32,
        y: i32,
        gdi: &crate::gdi::GdiState,
    ) -> Option<ControlAction> {
        let hwnd = self.capture;
        if self.list_scroll_drag.is_some() {
            return self.move_list_scroll(y);
        }
        if self.list_marquee.as_ref().is_some_and(|m| m.hwnd == hwnd) {
            return self.move_list_marquee(x, y);
        }
        let child = self
            .get(hwnd)
            .filter(|c| c.class == ControlClass::Edit && c.enabled)?;
        let origin = self.parent_origin(child.parent);
        let face = crate::text::selected(gdi, child.font);
        let child = self.get_mut(hwnd)?;
        child.edit_hit(
            x - origin.0 - child.x,
            y - origin.1 - child.y,
            true,
            face.as_ref(),
        );
        Some(ControlAction::Consumed)
    }

    /// Stylus up. A button only notifies its parent when the release
    /// lands back inside the rectangle the press started in.
    pub fn pointer_up(&mut self, x: i32, y: i32) -> Option<ControlAction> {
        let hwnd = self.capture;
        if self.list_scroll_drag.is_some() {
            self.move_list_scroll(y);
            self.list_scroll_drag = None;
            self.capture = 0;
            return Some(ControlAction::Consumed);
        }
        if self.list_marquee.as_ref().is_some_and(|m| m.hwnd == hwnd) {
            // Account for a release with no preceding host move event.
            self.move_list_marquee(x, y);
            self.list_marquee = None;
            self.capture = 0;
            self.last_list_click = None;
            return Some(ControlAction::Consumed);
        }
        if self
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::Edit)
        {
            self.capture = 0;
            return Some(ControlAction::Consumed);
        }

        if let Some(c) = self.get(hwnd).filter(|c| c.class == ControlClass::ListView) {
            let (ox, oy) = self.parent_origin(c.parent);
            let row = c.list_item_at_point(x - ox - c.x, y - oy - c.y);
            let click = match row {
                Some(index) if c.enabled && c.list_selected == Some(index) => {
                    Some((index, c.parent, c.id))
                }
                _ => None,
            };
            let previous = self.last_list_click.take();
            let action = if let Some((index, parent, id)) = click {
                let now = std::time::Instant::now();
                // Portable Explorer opens folders on NM_DBLCLK, while NM_CLICK
                // only selects. Frontends supply raw down/up edges to both.
                let double = previous.is_some_and(|(owner, row, px, py, at)| {
                    owner == hwnd
                        && row == index
                        && within_double_click_bounds(x, y, px, py)
                        && now.duration_since(at)
                            <= std::time::Duration::from_millis(self.double_click_time_ms)
                });
                if !double {
                    self.last_list_click = Some((hwnd, index, x, y, now));
                }
                ControlAction::Notify {
                    parent,
                    id,
                    hwnd,
                    code: (if double { -3i32 } else { -2i32 }) as u32,
                    index: index as i32,
                }
            } else {
                ControlAction::Consumed
            };
            self.capture = 0;
            return Some(action);
        }
        self.release_captured_control(x, y)
    }

    fn release_captured_control(&mut self, x: i32, y: i32) -> Option<ControlAction> {
        let captured = self.capture;
        if captured == 0 {
            // Not our press — but still swallow a release over a
            // control so the parent does not act on it.
            return self
                .hit_test(x, y)
                .and_then(|h| self.get(h))
                .filter(|c| c.class != ControlClass::Static || c.style & 0x100 != 0)
                .map(|_| ControlAction::Consumed);
        }
        self.capture = 0;
        let (ox, oy) = self
            .get(captured)
            .map(|c| self.parent_origin(c.parent))
            .unwrap_or((0, 0));
        let child = self.get_mut(captured)?;
        child.pressed = false;
        if child.class == ControlClass::Header {
            let pressed = child.header.pressed.take();
            return Some(match pressed {
                Some(i)
                    if child.enabled
                        && child.header.hit(
                            x.saturating_sub(ox).saturating_sub(child.x),
                            y.saturating_sub(oy).saturating_sub(child.y),
                            child.h,
                        ) == Some(i) =>
                {
                    ControlAction::Notify {
                        parent: child.parent,
                        id: child.id,
                        hwnd: captured,
                        code: (-322i32) as u32,
                        index: i as i32,
                    }
                }
                _ => ControlAction::Consumed,
            });
        }
        if child.class == ControlClass::Tab {
            return Some(match child.tab_hit(x - ox - child.x, y - oy - child.y) {
                Some(index) => ControlAction::Notify {
                    parent: child.parent,
                    id: child.id,
                    hwnd: captured,
                    code: (-2i32) as u32,
                    index: index as i32,
                },
                None => ControlAction::Consumed,
            });
        }
        if child.class == ControlClass::Toolbar {
            if let Some(i) = child.toolbar.pressed.take() {
                if let Some(b) = child.toolbar.buttons.get_mut(i) {
                    b[2] &= !2;
                }
                if child.toolbar_item_at(x - ox - child.x, y - oy - child.y) == Some(i) {
                    let state = child.toolbar.buttons[i][2];
                    if state & 0x200 != 0 {
                        child
                            .toolbar
                            .set_checked(i, state & 0x400 != 0 || state & 1 == 0);
                    }
                    let b = &child.toolbar.buttons[i];
                    return Some(ControlAction::Clicked {
                        parent: child.parent,
                        id: b[1],
                        hwnd: child.hwnd,
                    });
                }
            }
            return Some(ControlAction::Consumed);
        }
        if !child.contains(x - ox, y - oy) {
            return Some(ControlAction::Consumed);
        }
        let hwnd = child.hwnd;
        let action = ControlAction::Clicked {
            parent: child.parent,
            id: child.id,
            hwnd,
        };
        self.activate_auto_check(hwnd);
        Some(action)
    }

    /// [`Self::pointer_down`] restricted to the children of `parent`.
    ///
    /// A modal dialog owns the stylus for as long as it is up: a tap
    /// outside it does nothing at all, rather than reaching the window
    /// underneath. Every event is still reported as consumed for that
    /// reason.
    ///
    /// The caption's OK box is tested first: it sits above the client
    /// area, so no control can be under it, and it has to arm even
    /// though it is chrome rather than a child window.
    pub fn pointer_down_in(&mut self, parent: u32, x: i32, y: i32) -> Option<ControlAction> {
        self.pointer_down_in_impl(parent, x, y, None)
    }
    pub fn pointer_down_in_with_fonts(
        &mut self,
        parent: u32,
        x: i32,
        y: i32,
        gdi: &crate::gdi::GdiState,
    ) -> Option<ControlAction> {
        self.pointer_down_in_impl(parent, x, y, Some(gdi))
    }
    fn pointer_down_in_impl(
        &mut self,
        parent: u32,
        x: i32,
        y: i32,
        gdi: Option<&crate::gdi::GdiState>,
    ) -> Option<ControlAction> {
        if let Some(panel) = self.panel_mut(parent) {
            if panel.ok_box_contains(x, y) {
                panel.ok_pressed = true;
                return Some(ControlAction::Consumed);
            }
        }
        match self.hit_test(x, y) {
            Some(hwnd) if self.get(hwnd).map(|c| c.parent) == Some(parent) => {
                self.pointer_down_impl(x, y, gdi)
            }
            _ => Some(ControlAction::Consumed),
        }
    }

    /// [`Self::pointer_up`] restricted to the children of `parent`.
    pub fn pointer_up_in(&mut self, parent: u32, x: i32, y: i32) -> Option<ControlAction> {
        // Dispatch the command selected by the caption style.
        if let Some(panel) = self.panel_mut(parent) {
            if panel.ok_pressed {
                panel.ok_pressed = false;
                let command = panel
                    .caption_command
                    .filter(|_| panel.ok_box_contains(x, y));
                let hwnd = panel.hwnd;
                return Some(if let Some(id) = command {
                    ControlAction::Clicked { parent, id, hwnd }
                } else {
                    ControlAction::Consumed
                });
            }
        }
        // The press that captured has to belong to the dialog too, or a
        // release could fire a click on the window behind it.
        let captured_elsewhere =
            self.capture != 0 && self.get(self.capture).map(|c| c.parent) != Some(parent);
        if captured_elsewhere {
            self.capture = 0;
            return Some(ControlAction::Consumed);
        }
        match self.pointer_up(x, y) {
            Some(ControlAction::Clicked {
                parent: p,
                id,
                hwnd,
            }) if p == parent => Some(ControlAction::Clicked {
                parent: p,
                id,
                hwnd,
            }),
            Some(action @ ControlAction::Notify { parent: p, .. }) if p == parent => Some(action),
            Some(_) | None => Some(ControlAction::Consumed),
        }
    }

    /// [`Self::key_down`] restricted to the children of `parent`.
    pub fn key_down_in(&mut self, parent: u32, vk: u16) -> Option<ControlAction> {
        if matches!(vk, 0x0d | 0x1b)
            && self.get(self.focus).is_some_and(|c| {
                c.parent == parent
                    && c.class == ControlClass::ComboBox
                    && c.choice_open
                    && c.enabled
                    && self.is_showing(c)
            })
        {
            return self.key_down(vk);
        }
        // Dialog-manager keys apply even when WM_INITDIALOG left no child
        // focused. Never borrow a default button from the window underneath.
        if vk == 0x1B {
            return Some(ControlAction::Clicked {
                parent,
                id: IDCANCEL,
                hwnd: parent,
            });
        }
        if vk == 0x09 {
            let candidates: Vec<u32> = self
                .children
                .iter()
                .filter(|c| {
                    c.parent == parent
                        && self.is_showing(c)
                        && c.is_focusable()
                        && c.style & 0x00010000 != 0
                })
                .map(|c| c.hwnd)
                .collect();
            if !candidates.is_empty() {
                let next = candidates
                    .iter()
                    .position(|h| *h == self.focus)
                    .map(|i| (i + 1) % candidates.len())
                    .unwrap_or(0);
                self.focus = candidates[next];
            }
            return Some(ControlAction::Consumed);
        }
        if vk == 0x0D {
            let focused = self.get(self.focus).filter(|c| {
                c.parent == parent
                    && self.is_showing(c)
                    && c.enabled
                    && c.class == ControlClass::Button
            });
            let button = focused.or_else(|| {
                self.children.iter().find(|c| {
                    c.parent == parent && self.is_showing(c) && c.enabled && c.is_default()
                })
            });
            if let Some(button) = button {
                let hwnd = button.hwnd;
                // Preserve checkbox/radio activation behaviour in key_down.
                self.focus = hwnd;
                return self.key_down(vk);
            }
        }
        if self.get(self.focus).map(|c| c.parent) != Some(parent) {
            return Some(ControlAction::Consumed);
        }
        match self.key_down(vk) {
            Some(ControlAction::Clicked {
                parent: p,
                id,
                hwnd,
            }) if p == parent => Some(ControlAction::Clicked {
                parent: p,
                id,
                hwnd,
            }),
            Some(action @ ControlAction::Notify { parent: p, .. }) if p == parent => Some(action),
            Some(_) | None => Some(ControlAction::Consumed),
        }
    }

    /// Feed a virtual-key press to the focused control.
    ///
    /// Returns `None` when nothing has the focus or the key means
    /// nothing here, in which case the caller passes it to the
    /// application as usual.
    pub fn key_down(&mut self, vk: u16) -> Option<ControlAction> {
        self.key_down_impl(vk, false, false, None)
    }
    pub fn key_down_with_modifiers(
        &mut self,
        vk: u16,
        shift: bool,
        control: bool,
        gdi: &crate::gdi::GdiState,
    ) -> Option<ControlAction> {
        self.key_down_impl(vk, shift, control, Some(gdi))
    }
    fn key_down_impl(
        &mut self,
        vk: u16,
        shift: bool,
        control: bool,
        gdi: Option<&crate::gdi::GdiState>,
    ) -> Option<ControlAction> {
        const VK_RETURN: u16 = 0x0D;
        const VK_SPACE: u16 = 0x20;

        self.last_list_click = None;
        if vk == 0x1b {
            if let Some(m) = self.list_marquee.take() {
                if let Some(c) = self.get_mut(m.hwnd) {
                    c.change_list_selection(|s| s.selected = m.baseline);
                }
                self.capture = 0;
                return Some(ControlAction::Consumed);
            }
        }
        let focus = self.focus;
        if matches!(vk, 0x26 | 0x28)
            && self
                .get(focus)
                .is_some_and(|c| c.class == ControlClass::Edit && c.enabled && self.is_showing(c))
        {
            if let Some(c) = self.children.iter().find(|c| {
                c.class == ControlClass::UpDown
                    && c.updown.buddy == focus
                    && c.style & 0x20 != 0
                    && c.enabled
                    && self.is_showing(c)
            }) {
                return Some(c.updown_action(vk == 0x26));
            }
        }
        if !self.get(focus).is_some_and(|c| self.is_showing(c)) {
            return None;
        }
        let face = gdi.and_then(|g| {
            self.get(focus)
                .and_then(|c| crate::text::selected(g, c.font))
        });
        let child = self.get_mut(focus)?;
        if !child.enabled {
            // `SetFocus` on a disabled control is not something Win32
            // does, but a guest can ask for it; the control still must
            // not act on the key.
            return Some(ControlAction::Consumed);
        }
        match child.class {
            ControlClass::TreeView => child.common_key(vk),
            ControlClass::UpDown if matches!(vk, 0x26 | 0x28) && child.style & 0x20 != 0 => {
                Some(child.updown_action(vk == 0x26))
            }
            ControlClass::Tab if matches!(vk, 0x25..=0x28 | 0x24 | 0x23 | 0x20 | 0x0d) => {
                child.handle_tab_key(vk)
            }
            ControlClass::ComboBox
                if vk == 0x0d || (vk == 0x1b && child.choice_open) || vk == 0x73 =>
            {
                child.handle_combo_key(vk)
            }
            ControlClass::TrackBar if matches!(vk, 0x21..=0x28) => child.handle_track_key(vk),
            ControlClass::ListBox | ControlClass::ComboBox if matches!(vk, 0x26 | 0x28) => {
                child.handle_choice_key(vk)
            }
            ControlClass::ListView => child.handle_list_key(vk, shift, control),
            ControlClass::Edit => child.handle_edit_key(vk, shift, control, face.as_ref()),
            ControlClass::Button if vk == VK_SPACE || vk == VK_RETURN => {
                let hwnd = child.hwnd;
                let action = ControlAction::Clicked {
                    parent: child.parent,
                    id: child.id,
                    hwnd,
                };
                self.activate_auto_check(hwnd);
                Some(action)
            }
            _ => None,
        }
    }
}
impl ChildWindow {
    fn handle_tab_key(&mut self, vk: u16) -> Option<ControlAction> {
        let len = self.tab.items.len();
        if len == 0 {
            return Some(ControlAction::Consumed);
        }
        let old = self.tab.focus.or(self.tab.selected).unwrap_or(0);
        let next = match vk {
            0x24 => 0,
            0x23 => len - 1,
            0x25 | 0x26 => old.saturating_sub(1),
            0x27 | 0x28 => (old + 1).min(len - 1),
            _ => old,
        };
        self.tab.focus = Some(next);
        if self.tab.selected == Some(next) {
            return Some(ControlAction::Consumed);
        }
        Some(ControlAction::Notify {
            parent: self.parent,
            id: self.id,
            hwnd: self.hwnd,
            code: (-552i32) as u32,
            index: next as i32,
        })
    }
    fn handle_combo_key(&mut self, vk: u16) -> Option<ControlAction> {
        let accepted = vk == 0x0d && self.choice_open;
        self.choice_open = vk != 0x1b && !self.choice_open;
        if accepted && self.list_selected.is_some() {
            Some(ControlAction::Notify {
                parent: self.parent,
                id: self.id,
                hwnd: self.hwnd,
                code: 9,
                index: self.list_selected.unwrap() as i32,
            })
        } else {
            Some(ControlAction::Consumed)
        }
    }
    fn handle_track_key(&mut self, vk: u16) -> Option<ControlAction> {
        let (value, code) = match vk {
            0x24 => (self.track_range.0, 6),
            0x23 => (self.track_range.1, 7),
            0x21 => (self.track_pos.saturating_sub(self.track_page), 2),
            0x22 => (self.track_pos.saturating_add(self.track_page), 3),
            0x25 | 0x26 => (self.track_pos.saturating_sub(self.track_line), 0),
            _ => (self.track_pos.saturating_add(self.track_line), 1),
        };
        self.track_pos = value.clamp(self.track_range.0, self.track_range.1);
        Some(ControlAction::Notify {
            parent: self.parent,
            id: self.id,
            hwnd: self.hwnd,
            code,
            index: self.track_pos,
        })
    }
    fn handle_choice_key(&mut self, vk: u16) -> Option<ControlAction> {
        if self.list_items.is_empty() {
            return Some(ControlAction::Consumed);
        }
        let next = match self.list_selected {
            Some(i) if vk == 0x26 => i.saturating_sub(1),
            Some(i) => (i + 1).min(self.list_items.len() - 1),
            None => 0,
        };
        self.select_choice(Some(next));
        Some(ControlAction::Notify {
            parent: self.parent,
            id: self.id,
            hwnd: self.hwnd,
            code: 1,
            index: next as i32,
        })
    }
    fn handle_list_key(&mut self, vk: u16, shift: bool, control: bool) -> Option<ControlAction> {
        match vk {
            0x41 if control => {
                self.set_all_list_item_states(2, 2);
                Some(ControlAction::Consumed)
            }
            0x20 => {
                if let Some(i) = self.list_selected {
                    self.select_list_item(i, shift, control);
                }
                Some(ControlAction::Consumed)
            }
            0x0d => Some(self.list_selected.map_or(ControlAction::Consumed, |index| {
                ControlAction::Notify {
                    parent: self.parent,
                    id: self.id,
                    hwnd: self.hwnd,
                    code: (-4i32) as u32,
                    index: index as i32,
                }
            })),
            0x25..=0x28 => {
                if self.list_items.is_empty() {
                    return Some(ControlAction::Consumed);
                }
                if !self.list_icon_view() && (vk == 0x25 || vk == 0x27) {
                    return None;
                }
                let step = if self.list_icon_view() && (vk == 0x26 || vk == 0x28) {
                    self.list_columns()
                } else {
                    1
                };
                let next = match self.list_selected {
                    Some(i) if vk == 0x25 || vk == 0x26 => i.saturating_sub(step),
                    Some(i) => i.saturating_add(step).min(self.list_items.len() - 1),
                    None => 0,
                };
                if control && !shift && self.style & 4 == 0 {
                    self.change_list_selection(|s| s.focused = Some(next));
                } else {
                    self.select_list_item(next, shift, false);
                }
                self.list_ensure_visible(next);
                Some(ControlAction::Notify {
                    parent: self.parent,
                    id: self.id,
                    hwnd: self.hwnd,
                    code: (-101i32) as u32,
                    index: next as i32,
                })
            }
            _ => None,
        }
    }
    fn handle_edit_key(
        &mut self,
        vk: u16,
        shift: bool,
        control: bool,
        face: Option<&crate::gdi::Font>,
    ) -> Option<ControlAction> {
        const VK_BACK: u16 = 0x08;
        const VK_RETURN: u16 = 0x0D;
        if self.edit_navigate(vk, shift, control, face) {
            return Some(ControlAction::Consumed);
        }
        if control {
            return None;
        }
        let changed = if vk == VK_BACK || vk == 0x2e {
            self.edit_delete(vk == VK_BACK, face)
        } else if self.style & 0x800 != 0 {
            false
        } else {
            let insertion = match vk {
                VK_RETURN if self.style & 4 != 0 => "\r\n".into(),
                9 if self.style & 4 != 0 => "\t".into(),
                _ => vk_to_char(vk)?.to_string(),
            };
            let changed = self.edit.replace(&mut self.text, &insertion, false);
            if changed {
                self.edit_scroll_caret(face);
            }
            changed
        };
        Some(if changed {
            self.edit_changed()
        } else {
            ControlAction::Consumed
        })
    }
}
impl Controls {
    /// Paint every visible panel and control over `surf`.
    ///
    /// Called once the application's own `WM_PAINT` has finished: on a
    /// device the controls are sibling windows that paint after the
    /// parent has filled its client area, and an app that blits over
    /// the whole client rect would otherwise erase them.
    ///
    /// Each window is painted as a unit — a panel's face immediately
    /// followed by its own children — rather than every panel first and
    /// every child after. Otherwise a dialog that opens over another
    /// one covers its face but not its buttons, and Solitaire's Exit /
    /// Help strip shows through the Options dialog on top of it.
    ///
    /// Controls parented straight to a frame window go down first, below
    /// every dialog; panels follow their stacking order, initially creation
    /// order. Activating an existing dialog brings it to the top.
    ///
    /// Group boxes go down before their siblings. A template lists a
    /// group box *before* the radios it encloses and gives it a
    /// rectangle large enough to contain them, so painting in template
    /// order is right, but only as long as nothing later re-orders
    /// them — the separate pass makes the "frames are backdrop" rule
    /// explicit rather than incidental.
    pub fn render(&self, surf: &mut Surface<'_>) {
        self.render_composited(surf, |_, _| {});
    }
    pub fn render_composited(
        &self,
        surf: &mut Surface<'_>,
        mut layer: impl FnMut(u32, &mut Surface<'_>),
    ) {
        self.render_layers(surf, None, &mut layer);
    }
    pub fn render_composited_with_images(
        &self,
        surf: &mut Surface<'_>,
        gdi: &crate::gdi::GdiState,
        mut layer: impl FnMut(u32, &mut Surface<'_>),
    ) {
        self.render_layers(surf, Some(gdi), &mut layer);
    }
    pub fn render_with_images(&self, surf: &mut Surface<'_>, gdi: &crate::gdi::GdiState) {
        self.render_composited_with_images(surf, gdi, |_, _| {});
    }
    fn render_layers(
        &self,
        surf: &mut Surface<'_>,
        gdi: Option<&crate::gdi::GdiState>,
        layer: &mut impl FnMut(u32, &mut Surface<'_>),
    ) {
        layer(0, surf);
        self.render_children_of(surf, |parent| self.panel(parent).is_none(), gdi, layer);
        self.render_open_choices(surf, |parent| self.panel(parent).is_none(), gdi);
        for panel in &self.panels {
            if self.inherited_hidden.contains(&panel.hwnd) {
                continue;
            }
            let direct = self.direct_surface_hwnd != 0 && self.direct_surface_hwnd == panel.hwnd;
            if !direct {
                panel.render(surf);
            }
            if panel.visible && !direct {
                if let Some(color) = gdi
                    .and_then(|g| g.dialog_backgrounds.get(&panel.hwnd))
                    .copied()
                {
                    let (x, y) = panel.client_origin();
                    surf.fill_rect(
                        x,
                        y,
                        panel.w - 2 * i32::from(panel.border),
                        panel.h - 2 * i32::from(panel.border) - panel.caption_h(),
                        crate::framebuffer::colorref_to_rgb565(color),
                    );
                }

                layer(panel.hwnd, surf);
            }
            self.render_children_of(surf, |parent| parent == panel.hwnd, gdi, layer);
            self.render_open_choices(surf, |parent| parent == panel.hwnd, gdi);
        }
        self.render_toolbar_help(surf, gdi);
    }

    /// A stylus-held toolbar button exposes its copied help text above the
    /// existing control layers; there is no native host tooltip window.
    fn render_toolbar_help(&self, surf: &mut Surface<'_>, gdi: Option<&crate::gdi::GdiState>) {
        let Some(child) = self
            .get(self.capture)
            .filter(|c| c.class == ControlClass::Toolbar && self.is_showing(c))
        else {
            return;
        };
        let Some(text) = child
            .toolbar
            .pressed
            .and_then(|i| child.toolbar.buttons.get(i))
            .and_then(|b| child.toolbar.tooltips.get(b[0] as usize))
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let face = gdi.and_then(|g| crate::text::selected(g, child.font));
        let layout = crate::text::layout(face.as_ref(), text);
        let (sw, sh) = surf.dimensions();
        let (ox, oy) = self.parent_origin(child.parent);
        let width = (layout.width + 8).min(sw as i32).max(1);
        let height = (layout.height + 6).min(sh as i32).max(1);
        let x = (child.x + ox).clamp(0, (sw as i32 - width).max(0));
        let y = (child.y + oy + child.h + 2).clamp(0, (sh as i32 - height).max(0));
        surf.fill_rect(x, y, width, height, 0xffe1);
        stroke(surf, x, y, width, height, 0);
        layout.draw(surf, x + 4, y + 3, 0, [x, y, x + width, y + height]);
    }

    fn render_open_choices(
        &self,
        surf: &mut Surface<'_>,
        owned: impl Fn(u32) -> bool,
        gdi: Option<&crate::gdi::GdiState>,
    ) {
        for child in &self.children {
            if child.class == ControlClass::ComboBox
                && child.choice_open
                && owned(child.parent)
                && self.is_showing(child)
            {
                let (ox, oy) = self.parent_origin(child.parent);
                let mut moved = child.clone();
                moved.x += ox;
                moved.y += oy;
                let face = gdi.and_then(|g| crate::text::selected(g, child.font));
                moved.render_choice(surf, child.hwnd == self.focus, face.as_ref());
            }
        }
    }

    /// Paint every visible child whose parent satisfies `owned`, group
    /// boxes first.
    fn render_children_of(
        &self,
        surf: &mut Surface<'_>,
        owned: impl Fn(u32) -> bool,
        gdi: Option<&crate::gdi::GdiState>,
        layer: &mut impl FnMut(u32, &mut Surface<'_>),
    ) {
        for pass in 0..3 {
            for child in &self.children {
                let child_pass = if child.class == ControlClass::ComboBox && child.choice_open {
                    2
                } else if child.is_group_box() {
                    0
                } else {
                    1
                };
                if child_pass != pass || !owned(child.parent) || !self.is_showing(child) {
                    continue;
                }
                let (ox, oy) = self.parent_origin(child.parent);
                let focused = child.hwnd == self.focus;
                if (ox, oy) == (0, 0) {
                    child.render_with_images(surf, focused, gdi);
                } else {
                    // Cheap: the translated copy lives only for the call.
                    let mut moved = child.clone();
                    moved.x += ox;
                    moved.y += oy;
                    moved.render_with_images(surf, focused, gdi);
                }
                // A sibling is one compositing unit: its native backing pixels
                // must not be replayed after all later siblings have painted.
                layer(child.hwnd, surf);
                child.render_list_scrollbar(surf, (ox, oy));
                // WS_BORDER is non-client decoration, outside the guest's
                // ListView paint. Replay it after the native client bitmap.
                if child.class == ControlClass::ListView && child.style & 0x0080_0000 != 0 {
                    stroke(surf, child.x + ox, child.y + oy, child.w, child.h, 0);
                }
            }
        }
    }
}

/// Map a virtual-key code to the character an `EDIT` would receive.
///
/// The host frontends deliver key presses as virtual keys, not
/// `WM_CHAR`, so this is where typing into a field becomes text. Only
/// the unshifted layout is modelled — there is no shift state to
/// consult.
fn vk_to_char(vk: u16) -> Option<char> {
    match vk {
        0x30..=0x39 => Some((b'0' + (vk - 0x30) as u8) as char),
        0x41..=0x5A => Some((b'a' + (vk - 0x41) as u8) as char),
        0x20 => Some(' '),
        // VK_NUMPAD0..9
        0x60..=0x69 => Some((b'0' + (vk - 0x60) as u8) as char),
        0xBD => Some('-'),
        0xBE => Some('.'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gdi::Bitmap;

    #[test]
    fn toolbar_check_groups_are_exclusive_and_keep_independent_toggles() {
        let mut controls = Controls::default();
        let hwnd = controls.create(
            0,
            ControlClass::Toolbar,
            1,
            String::new(),
            0x10000000,
            0,
            0,
            240,
            22,
        );
        controls.get_mut(hwnd).unwrap().toolbar.buttons = vec![
            [0, 10, 0x205, 0, 0], // independent checked toggle
            [0, 80, 0x605, 0, 0],
            [0, 12, 0x614, 0, 0], // disabled group member
            [0, 91, 0x604, 0, 0],
            [0, 11, 0x60c, 0, 0], // hidden group member
            [8, 0, 0x100, 0, 0],  // separator
            [0, 13, 0x605, 0, 0],
        ];
        // A disabled member is still part of the same contiguous group.
        controls.get_mut(hwnd).unwrap().toolbar.set_checked(2, true);
        let click = |controls: &mut Controls, x| {
            controls.pointer_down(x, 10);
            controls.pointer_up(x, 10)
        };
        assert!(matches!(
            click(&mut controls, 80),
            Some(ControlAction::Clicked { id: 91, .. })
        ));
        let states = || {
            controls
                .get(hwnd)
                .unwrap()
                .toolbar
                .buttons
                .iter()
                .map(|b| b[2] & 1 != 0)
                .collect::<Vec<_>>()
        };
        assert_eq!(states(), [true, false, false, true, false, false, true]);
        click(&mut controls, 80);
        assert_ne!(controls.get(hwnd).unwrap().toolbar.buttons[3][2] & 1, 0);
        click(&mut controls, 10);
        assert_eq!(controls.get(hwnd).unwrap().toolbar.buttons[0][2] & 1, 0);
        controls
            .get_mut(hwnd)
            .unwrap()
            .toolbar
            .set_checked(3, false);
        assert_eq!(controls.get(hwnd).unwrap().toolbar.buttons[3][2] & 1, 0);
    }

    #[test]
    fn combo_parent_brush_does_not_erase_buttons_created_before_it() {
        let mut controls = Controls::default();
        // Dialog templates may declare the bottom buttons before the combo.
        controls.create(
            PARENT,
            ControlClass::Button,
            1,
            "OK".into(),
            WS_VISIBLE,
            62,
            190,
            80,
            34,
        );
        controls.create(
            PARENT,
            ControlClass::Button,
            2,
            "Cancel".into(),
            WS_VISIBLE,
            182,
            190,
            80,
            34,
        );
        let mut gdi = crate::gdi::GdiState::new();
        let font = gdi.create_font(18);
        controls.create(
            PARENT,
            ControlClass::Button,
            4,
            "Use Default Device Language".into(),
            WS_VISIBLE | 3,
            12,
            8,
            290,
            24,
        );
        controls.create(
            PARENT,
            ControlClass::Static,
            5,
            "Language".into(),
            WS_VISIBLE,
            4,
            40,
            64,
            20,
        );
        for child in &mut controls.children {
            child.font = font;
        }
        let mut bitmap = standard_canvas(320, 240);
        Surface::Bitmap(&mut bitmap).fill_rect(
            0,
            0,
            320,
            240,
            crate::framebuffer::colorref_to_rgb565(0x00efe2d6),
        );
        controls.render_with_images(&mut Surface::Bitmap(&mut bitmap), &gdi);
        let before = bitmap.pixels.clone();
        let combo = controls.create(
            PARENT,
            ControlClass::ComboBox,
            3,
            "UK English".into(),
            WS_VISIBLE | 3,
            72,
            40,
            150,
            180,
        );
        // WM_CTLCOLORSTATIC/WM_CTLCOLORLISTBOX returns the dialog's blue brush.
        controls.get_mut(combo).unwrap().background_color = Some(0x00efe2d6);
        controls.get_mut(combo).unwrap().font = font;
        controls.update_choice_fonts(&gdi);
        controls.render_with_images(&mut Surface::Bitmap(&mut bitmap), &gdi);
        if let Ok(path) = std::env::var("POCKETHLE_LANGUAGE_PREVIEW") {
            let mut fb = crate::Framebuffer::new(320, 240);
            fb.pixels.copy_from_slice(&bitmap.pixels);
            std::fs::write(path, fb.snapshot_ppm()).unwrap();
        }
        for (x, y) in [(75usize, 210usize), (210, 210)] {
            let offset = (y * 320 + x) * 2;
            assert_eq!(
                &bitmap.pixels[offset..offset + 2],
                &before[offset..offset + 2],
                "closed combo must preserve the button beneath ({x},{y})"
            );
        }
        // Every pixel below the closed field remains untouched by the combo.
        let top = 40 + controls.get(combo).unwrap().choice_closed_height() as usize;
        for y in top..240usize {
            let row = (y * 320 + 72) * 2;
            assert_eq!(
                &bitmap.pixels[row..row + 150 * 2],
                &before[row..row + 150 * 2]
            );
        }
    }

    fn standard_test_control(
        class: ControlClass,
        style: u32,
        text: &str,
        w: i32,
        h: i32,
    ) -> ChildWindow {
        let mut controls = Controls::default();
        let hwnd = controls.create(
            PARENT,
            class,
            1,
            text.to_string(),
            WS_VISIBLE | style,
            0,
            0,
            w,
            h,
        );
        controls.get(hwnd).unwrap().clone()
    }

    fn standard_canvas(w: u32, h: u32) -> Bitmap {
        let mut bitmap = Bitmap::new(w, h);
        Surface::Bitmap(&mut bitmap).fill_rect(0, 0, w as i32, h as i32, 0xffff);
        bitmap
    }

    #[test]
    fn multiline_check_wraps_beside_the_glyph_only_when_requested() {
        let mut c = standard_test_control(
            ControlClass::Button,
            BS_AUTOCHECKBOX | BS_MULTILINE,
            "Near Route",
            ChildWindow::CHECK_BOX + 4 + 34,
            16,
        );
        let mut actual = standard_canvas(64, 24);
        c.render_check(&mut Surface::Bitmap(&mut actual), false, None);
        let mut expected = standard_canvas(64, 24);
        c.text.clear();
        let mut surf = Surface::Bitmap(&mut expected);
        c.render_check(&mut surf, false, None);
        font::draw_str(&mut surf, ChildWindow::CHECK_BOX + 4, 0, "Near", 0);
        font::draw_str(&mut surf, ChildWindow::CHECK_BOX + 4, 8, "Route", 0);
        assert_eq!(actual.pixels, expected.pixels);
        c.style &= !BS_MULTILINE;
        c.text = "Near Route".into();
        let mut single = standard_canvas(64, 24);
        c.render_check(&mut Surface::Bitmap(&mut single), false, None);
        assert_ne!(actual.pixels, single.pixels);
    }

    #[test]
    fn standard_static_wraps_centers_and_clips_near_route() {
        let c = standard_test_control(ControlClass::Static, 1, "Near Route", 34, 16);
        let mut actual = standard_canvas(40, 24);
        c.render_static(&mut Surface::Bitmap(&mut actual), None);
        let mut expected = standard_canvas(40, 24);
        let mut surf = Surface::Bitmap(&mut expected);
        font::draw_str(&mut surf, 5, 0, "Near", 0);
        font::draw_str(&mut surf, 2, 8, "Route", 0);
        assert_eq!(actual.pixels, expected.pixels);
        let mut short = c;
        short.h = 8;
        let mut clipped = standard_canvas(40, 24);
        short.render_static(&mut Surface::Bitmap(&mut clipped), None);
        assert!(clipped.pixels[40 * 8 * 2..].iter().all(|&p| p == 255));
    }

    #[test]
    fn standard_static_respects_right_top_nowrap_and_vertical_center() {
        for (style, x, y) in [(2, 18, 0), (1, 9, 0), (0x200, 0, 8), (12, 0, 0)] {
            let c = standard_test_control(ControlClass::Static, style, "Type", 42, 24);
            let mut actual = standard_canvas(42, 24);
            c.render_static(&mut Surface::Bitmap(&mut actual), None);
            let mut expected = standard_canvas(42, 24);
            font::draw_str(&mut Surface::Bitmap(&mut expected), x, y, "Type", 0);
            assert_eq!(actual.pixels, expected.pixels, "style={style:x}");
        }
        let c = standard_test_control(ControlClass::Static, 12, "Near Route", 34, 24);
        let mut bitmap = standard_canvas(40, 24);
        c.render_static(&mut Surface::Bitmap(&mut bitmap), None);
        assert!(bitmap.pixels[40 * 8 * 2..].iter().all(|&p| p == 255));
    }

    #[test]
    fn standard_trackbar_draws_frequency_explicit_ticks_and_style_sides() {
        let mut c = standard_test_control(ControlClass::TrackBar, 1, "", 100, 30);
        c.track_range = (0, 10);
        c.track_tick_freq = 2;
        c.track_ticks.push(1);
        let color = |b: &Bitmap, x: usize, y: usize| {
            u16::from_le_bytes(
                b.pixels[(y * b.width as usize + x) * 2..][..2]
                    .try_into()
                    .unwrap(),
            )
        };
        let mut b = standard_canvas(100, 30);
        c.render_track(&mut Surface::Bitmap(&mut b), false);
        for x in [5, 14, 23, 41, 59, 77, 95] {
            assert_eq!(color(&b, x, 29), 0);
        }
        assert_eq!(color(&b, 32, 29), 0xffff);
        c.style |= 4;
        let mut top = standard_canvas(100, 30);
        c.render_track(&mut Surface::Bitmap(&mut top), false);
        assert_eq!(color(&top, 23, 0), 0);
        assert_eq!(color(&top, 23, 29), 0xffff);
        c.style |= 8;
        let mut both = standard_canvas(100, 30);
        c.render_track(&mut Surface::Bitmap(&mut both), false);
        assert_eq!(color(&both, 23, 0), 0);
        assert_eq!(color(&both, 23, 29), 0);
        c.style |= 0x10;
        let mut none = standard_canvas(100, 30);
        c.render_track(&mut Surface::Bitmap(&mut none), false);
        assert_eq!(color(&none, 23, 0), 0xffff);
        assert_eq!(color(&none, 23, 29), 0xffff);
    }

    #[test]
    fn standard_trackbar_keeps_native_face_parent_brush_and_hidden_thumb_in_both_orientations() {
        for vertical in [false, true] {
            let (w, h) = if vertical { (30, 100) } else { (100, 30) };
            let mut control = standard_test_control(
                ControlClass::TrackBar,
                if vertical { 2 } else { 0 },
                "",
                w,
                h,
            );
            control.track_pos = 50;
            control.background_color = Some(0x00404040);
            let pixel = |bitmap: &Bitmap, along: usize, across: usize| {
                let (x, y) = if vertical {
                    (across, along)
                } else {
                    (along, across)
                };
                let offset = (y * w as usize + x) * 2;
                u16::from_le_bytes(bitmap.pixels[offset..offset + 2].try_into().unwrap())
            };
            for focused in [false, true] {
                let mut bitmap = standard_canvas(w as u32, h as u32);
                control.render(&mut Surface::Bitmap(&mut bitmap), focused);
                assert_eq!(pixel(&bitmap, 50, 10), ChildWindow::FACE);
                assert_eq!(pixel(&bitmap, 45, 10), ChildWindow::LIGHT);
                assert_eq!(pixel(&bitmap, 54, 10), ChildWindow::SHADOW);
                assert_eq!(
                    pixel(&bitmap, 30, 10),
                    crate::framebuffer::colorref_to_rgb565(0x00404040)
                );
            }
            control.style |= 0x80;
            let mut bitmap = standard_canvas(w as u32, h as u32);
            control.render(&mut Surface::Bitmap(&mut bitmap), false);
            assert_eq!(
                pixel(&bitmap, 50, 10),
                crate::framebuffer::colorref_to_rgb565(0x00404040)
            );
        }
    }

    const PUSH: u32 = WS_VISIBLE;
    const PARENT: u32 = 0xDEAD_0001;

    #[test]
    fn report_list_rows_fit_selected_font_and_native_default_text() {
        let mut controls = Controls::default();
        let mut gdi = crate::gdi::GdiState::new();
        let font = gdi.create_font(18);
        let face = crate::text::selected(&gdi, font);
        let height = crate::text::layout(face.as_ref(), &[]).height;
        assert!(height > LIST_VIEW_ROW_HEIGHT);
        let hwnd = controls.create(
            PARENT,
            ControlClass::ListView,
            1,
            String::new(),
            WS_VISIBLE | 1,
            0,
            0,
            200,
            80,
        );
        let c = controls.get_mut(hwnd).unwrap();
        c.font = font;
        c.list_items = vec![("Washington".into(), 123), ("Oregon".into(), 456)];
        controls.update_choice_fonts(&gdi);
        let c = controls.get(hwnd).unwrap();
        assert!(c.list_row_height() >= height + 2);
        let row = c.list_row_height();
        assert_eq!(c.list_item_at(row - 1), Some(0));
        assert_eq!(c.list_item_at(row), Some(1));
        let mut bitmap = Bitmap::new(200, 80);
        Surface::Bitmap(&mut bitmap).fill_rect(0, 0, 200, 80, 0xffff);
        c.render_custom_draw_item(&mut Surface::Bitmap(&mut bitmap), &gdi, 0);
        c.render_custom_draw_item(&mut Surface::Bitmap(&mut bitmap), &gdi, 1);
        for index in 0..2 {
            let first = index * row as usize * 200 * 2;
            let end = (index + 1) * row as usize * 200 * 2;
            assert!(
                bitmap.pixels[first..end]
                    .chunks_exact(2)
                    .any(|p| u16::from_le_bytes([p[0], p[1]]) != 0xffff),
                "row text disappeared"
            );
        }
        let smaller = gdi.create_font(10);
        controls.get_mut(hwnd).unwrap().font = smaller;
        controls.update_choice_fonts(&gdi);
        assert!(controls.get(hwnd).unwrap().list_row_height() < row);
    }

    #[test]
    fn gapi_dialog_keeps_guest_pixels_children_and_later_modal() {
        let mut controls = Controls::default();
        controls.add_panel(DialogPanel {
            hwnd: PARENT,
            x: 0,
            y: 0,
            w: 100,
            h: 80,
            visible: true,
            border: false,
            caption: None,
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: false,
        });
        button(&mut controls, 2, 10, 10);
        let mut bitmap = Bitmap::new(100, 80);
        Surface::Bitmap(&mut bitmap).fill_rect(0, 0, 100, 80, 0xf800);
        controls.render(&mut Surface::Bitmap(&mut bitmap));
        let pixel = |bm: &Bitmap, x: usize, y: usize| {
            let offset = (y * 100 + x) * 2;
            u16::from_le_bytes([bm.pixels[offset], bm.pixels[offset + 1]])
        };
        assert_ne!(pixel(&bitmap, 90, 70), 0xf800);
        controls.direct_surface_hwnd = PARENT;
        Surface::Bitmap(&mut bitmap).fill_rect(0, 0, 100, 80, 0xf800);
        controls.render(&mut Surface::Bitmap(&mut bitmap));
        assert_eq!(pixel(&bitmap, 90, 70), 0xf800);
        assert_ne!(pixel(&bitmap, 15, 15), 0xf800); // child still drawn
        controls.add_panel(DialogPanel {
            hwnd: PARENT + 1,
            x: 80,
            y: 60,
            w: 20,
            h: 20,
            visible: true,
            border: false,
            caption: None,
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: false,
        });
        controls.render(&mut Surface::Bitmap(&mut bitmap));
        assert_ne!(pixel(&bitmap, 90, 70), 0xf800); // another dialog remains above
        controls.destroy_children_of(PARENT);
        assert_eq!(controls.direct_surface_hwnd, 0);
    }

    #[test]
    fn native_backing_is_painted_before_the_next_hle_sibling() {
        let mut controls = Controls::default();
        let background = controls.create(
            PARENT,
            ControlClass::Static,
            1,
            String::new(),
            WS_VISIBLE,
            0,
            0,
            100,
            80,
        );
        let _button = button(&mut controls, 2, 10, 10);
        let mut bitmap = Bitmap::new(140, 90);
        controls.render_composited(&mut Surface::Bitmap(&mut bitmap), |hwnd, surface| {
            if hwnd == background {
                surface.fill_rect(0, 0, 100, 80, 0xf800);
            }
        });
        let offset = (15 * 140 + 15) * 2;
        assert_ne!(
            u16::from_le_bytes([bitmap.pixels[offset], bitmap.pixels[offset + 1]]),
            0xf800
        );
    }

    #[test]
    fn child_z_order_controls_native_layers_and_pointer_targets() {
        let mut controls = Controls::default();
        let first = button(&mut controls, 1, 0, 0);
        let second = button(&mut controls, 2, 0, 0);
        let background = controls.create(
            PARENT,
            ControlClass::Static,
            3,
            String::new(),
            WS_VISIBLE,
            0,
            0,
            120,
            26,
        );
        assert!(controls.set_child_z_order(background, 1));
        let mut layers = Vec::new();
        let mut bitmap = Bitmap::new(120, 26);
        controls.render_composited(&mut Surface::Bitmap(&mut bitmap), |hwnd, _| {
            layers.push(hwnd)
        });
        assert_eq!(layers, [0, background, first, second]);
        assert!(controls.set_child_z_order(first, 0));
        assert_eq!(controls.hit_test(10, 10), Some(first));
        assert!(controls.set_child_z_order(first, second));
        assert_eq!(controls.hit_test(10, 10), Some(second));
        assert!(!controls.set_child_z_order(first, 0x1234));
        assert!(!controls.set_child_z_order(first, first));
    }

    fn button(ctrls: &mut Controls, id: u32, x: i32, y: i32) -> u32 {
        ctrls.create(
            PARENT,
            ControlClass::Button,
            id,
            "MsgBox".into(),
            PUSH,
            x,
            y,
            120,
            26,
        )
    }

    #[test]
    fn open_dropdown_covers_native_sibling_layers() {
        let mut controls = Controls::default();
        let combo = controls.create(
            PARENT,
            ControlClass::ComboBox,
            1,
            String::new(),
            WS_VISIBLE,
            10,
            70,
            100,
            25,
        );
        let c = controls.get_mut(combo).unwrap();
        c.list_items = vec![("First".into(), 0), ("Second".into(), 0)];
        c.choice_open = true;
        c.layout_choice_popup(70, 100);
        let sibling = controls.create(
            PARENT,
            ControlClass::Static,
            2,
            String::new(),
            WS_VISIBLE,
            10,
            40,
            100,
            20,
        );
        let mut bm = Bitmap::new(120, 100);
        controls.render_composited(&mut Surface::Bitmap(&mut bm), |h, surf| {
            if h == sibling {
                surf.fill_rect(10, 40, 100, 20, 0xf800);
            }
        });
        let index = (50 * 120 + 100) * 2;
        assert_eq!(
            u16::from_le_bytes([bm.pixels[index], bm.pixels[index + 1]]),
            0xffff
        );
    }

    #[test]
    fn dropdown_at_bottom_opens_above_and_hit_tests_above_siblings() {
        let mut controls = Controls::default();
        let combo = controls.create(
            PARENT,
            ControlClass::ComboBox,
            1444,
            String::new(),
            WS_VISIBLE,
            35,
            145,
            265,
            25,
        );
        let c = controls.get_mut(combo).unwrap();
        c.list_items = (0..12).map(|i| (format!("Choice {i}"), i)).collect();
        c.list_selected = Some(11);
        c.choice_open = true;
        c.layout_choice_popup(145, 240);
        assert!(c.choice_popup_y < 0);
        assert_eq!(c.list_scroll_y, 6);
        let y = c.y + c.choice_popup_y + 1 + 5 * 16 + 8;
        assert!((0..240).contains(&y));
        // A later sibling must not steal the dropdown's click.
        controls.create(
            PARENT,
            ControlClass::Button,
            10,
            "Behind".into(),
            WS_VISIBLE,
            35,
            y - 8,
            265,
            25,
        );
        assert_eq!(controls.hit_test(40, y), Some(combo));
        assert!(matches!(
            controls.pointer_down(40, y),
            Some(ControlAction::Notify { index: 11, .. })
        ));
        assert!(!controls.get(combo).unwrap().choice_open);
    }

    #[test]
    fn dropdown_rows_fit_small_viewport_and_scroll_to_selection() {
        let mut controls = Controls::default();
        let combo = controls.create(
            PARENT,
            ControlClass::ComboBox,
            1,
            String::new(),
            WS_VISIBLE,
            0,
            10,
            100,
            25,
        );
        let c = controls.get_mut(combo).unwrap();
        c.list_items = (0..12).map(|i| (i.to_string(), i)).collect();
        c.list_selected = Some(10);
        c.choice_open = true;
        c.layout_choice_popup(10, 80);
        assert_eq!(c.choice_popup_y, 20);
        assert!(10 + c.choice_popup_y + c.choice_popup_h <= 80);
        assert_eq!(c.list_scroll_y, 8);
        assert!(c.contains(5, 31));
        assert!(!c.contains(5, 80));
    }

    #[test]
    fn modal_keyboard_uses_own_cancel_default_and_tab_stops() {
        let mut ctrls = Controls::default();
        let other = button(&mut ctrls, 90, 0, 0);
        let modal = 0xDEAD0003;
        let accept = ctrls.create(
            modal,
            ControlClass::Button,
            IDOK,
            "Accept".into(),
            WS_VISIBLE | 0x10000 | 1,
            0,
            0,
            70,
            30,
        );
        let cancel = ctrls.create(
            modal,
            ControlClass::Button,
            IDCANCEL,
            "Cancel".into(),
            WS_VISIBLE | 0x10000,
            80,
            0,
            70,
            30,
        );
        let hidden = ctrls.create(
            modal,
            ControlClass::Button,
            99,
            "Hidden".into(),
            0x10000,
            0,
            0,
            70,
            30,
        );
        ctrls.focus = other;
        assert_eq!(
            ctrls.key_down_in(modal, 0x1B),
            Some(ControlAction::Clicked {
                parent: modal,
                id: IDCANCEL,
                hwnd: modal
            })
        );
        assert_eq!(
            ctrls.key_down_in(modal, 0x0D),
            Some(ControlAction::Clicked {
                parent: modal,
                id: IDOK,
                hwnd: accept
            })
        );
        assert_eq!(
            ctrls.key_down_in(modal, 0x09),
            Some(ControlAction::Consumed)
        );
        assert_eq!(ctrls.focus, cancel);
        assert_eq!(
            ctrls.key_down_in(modal, 0x0D),
            Some(ControlAction::Clicked {
                parent: modal,
                id: IDCANCEL,
                hwnd: cancel
            })
        );
        ctrls.key_down_in(modal, 0x09);
        assert_eq!(ctrls.focus, accept);
        assert_ne!(ctrls.focus, hidden);
    }

    #[test]
    fn controls_get_distinct_handles_from_the_parent() {
        let mut ctrls = Controls::default();
        let a = button(&mut ctrls, 201, 60, 72);
        let b = button(&mut ctrls, 202, 60, 108);
        assert_ne!(a, b);
        assert_ne!(a, PARENT);
        assert!(Controls::is_child_hwnd(a));
        assert!(Controls::is_child_hwnd(b));
        assert!(!Controls::is_child_hwnd(PARENT));
    }

    #[test]
    fn get_dlg_item_finds_a_control_by_id() {
        let mut ctrls = Controls::default();
        let a = button(&mut ctrls, 201, 60, 72);
        let b = button(&mut ctrls, 202, 60, 108);
        assert_eq!(ctrls.by_id(PARENT, 201).map(|c| c.hwnd), Some(a));
        assert_eq!(ctrls.by_id(PARENT, 202).map(|c| c.hwnd), Some(b));
        assert!(ctrls.by_id(PARENT, 999).is_none());
        // A different parent must not match.
        assert!(ctrls.by_id(0xDEAD_0002, 201).is_none());
    }

    #[test]
    fn a_press_and_release_inside_a_button_notifies_the_parent() {
        let mut ctrls = Controls::default();
        let hwnd = button(&mut ctrls, 201, 60, 72);
        assert_eq!(ctrls.pointer_down(70, 80), Some(ControlAction::Consumed));
        assert!(ctrls.get(hwnd).unwrap().pressed);
        assert_eq!(ctrls.focus, hwnd);
        assert_eq!(
            ctrls.pointer_up(70, 80),
            Some(ControlAction::Clicked {
                parent: PARENT,
                id: 201,
                hwnd
            })
        );
        assert!(!ctrls.get(hwnd).unwrap().pressed);
    }

    #[test]
    fn releasing_outside_the_button_cancels_the_click() {
        let mut ctrls = Controls::default();
        let hwnd = button(&mut ctrls, 201, 60, 72);
        ctrls.pointer_down(70, 80);
        // Slide off the button before lifting: Win32 captures the
        // mouse and drops the notification.
        assert_eq!(ctrls.pointer_up(70, 300), Some(ControlAction::Consumed));
        assert!(!ctrls.get(hwnd).unwrap().pressed);
    }

    #[test]
    fn a_tap_outside_every_control_is_left_to_the_application() {
        let mut ctrls = Controls::default();
        button(&mut ctrls, 201, 60, 72);
        assert_eq!(ctrls.pointer_down(10, 10), None);
        assert_eq!(ctrls.pointer_up(10, 10), None);
    }

    #[test]
    fn typing_into_a_focused_edit_accumulates_text() {
        let mut ctrls = Controls::default();
        let edit = ctrls.create(
            PARENT,
            ControlClass::Edit,
            203,
            String::new(),
            WS_VISIBLE,
            60,
            144,
            120,
            22,
        );
        ctrls.pointer_down(70, 150);
        assert_eq!(ctrls.focus, edit);
        for vk in [0x41u16, 0x42, 0x20, 0x39] {
            assert_eq!(
                ctrls.key_down(vk),
                Some(ctrls.get(edit).unwrap().edit_changed())
            );
        }
        assert_eq!(ctrls.get(edit).unwrap().text, "ab 9");
        // VK_BACK rubs out the last character.
        assert_eq!(
            ctrls.key_down(0x08),
            Some(ctrls.get(edit).unwrap().edit_changed())
        );
        assert_eq!(ctrls.get(edit).unwrap().text, "ab ");
    }

    #[test]
    fn keys_are_left_alone_when_no_control_has_the_focus() {
        let mut ctrls = Controls::default();
        ctrls.create(
            PARENT,
            ControlClass::Edit,
            203,
            String::new(),
            WS_VISIBLE,
            60,
            144,
            120,
            22,
        );
        // Never tapped, so nothing is focused: the game still gets its
        // D-pad presses.
        assert_eq!(ctrls.key_down(0x41), None);
    }

    #[test]
    fn radio_glyphs_are_round_without_changing_checkbox_shape_or_selection() {
        let mut controls = Controls::default();
        for (index, style) in [
            BS_RADIOBUTTON,
            BS_AUTORADIOBUTTON,
            BS_CHECKBOX,
            BS_AUTOCHECKBOX,
        ]
        .into_iter()
        .enumerate()
        {
            let hwnd = controls.create(
                PARENT,
                ControlClass::Button,
                index as u32,
                String::new(),
                WS_VISIBLE | style,
                2,
                2,
                30,
                12,
            );
            for checked in [false, true] {
                let control = controls.get_mut(hwnd).unwrap();
                control.checked = checked;
                let mut frame = crate::Framebuffer::new(40, 20);
                frame.fill(0x1234);
                control.render(&mut Surface::Screen(&mut frame), false);
                let pixel = |x: usize, y: usize| {
                    u16::from_le_bytes(
                        frame.pixels[(y * 40 + x) * 2..(y * 40 + x) * 2 + 2]
                            .try_into()
                            .unwrap(),
                    )
                };
                if matches!(style, BS_RADIOBUTTON | BS_AUTORADIOBUTTON) {
                    assert_eq!(pixel(2, 2), 0x1234, "radio corner stays outside the circle");
                    assert_eq!(pixel(8, 8), if checked { 0 } else { 0xffff });
                } else {
                    assert_ne!(pixel(2, 2), 0x1234, "checkbox retains its square edge");
                }
                assert_eq!(control.checked, checked);
            }
        }
    }

    #[test]
    fn an_auto_checkbox_latches_on_click() {
        let mut ctrls = Controls::default();
        let cb = ctrls.create(
            PARENT,
            ControlClass::Button,
            300,
            "Sound".into(),
            WS_VISIBLE | BS_AUTOCHECKBOX,
            10,
            10,
            100,
            16,
        );
        assert!(!ctrls.get(cb).unwrap().checked);
        ctrls.pointer_down(20, 15);
        ctrls.pointer_up(20, 15);
        assert!(ctrls.get(cb).unwrap().checked);
        ctrls.pointer_down(20, 15);
        ctrls.pointer_up(20, 15);
        assert!(!ctrls.get(cb).unwrap().checked);
    }

    #[test]
    fn a_static_label_never_takes_the_focus() {
        let mut ctrls = Controls::default();
        let label = ctrls.create(
            PARENT,
            ControlClass::Static,
            100,
            "Hello, world".into(),
            WS_VISIBLE,
            10,
            10,
            120,
            16,
        );
        assert_eq!(ctrls.pointer_down(20, 15), None);
        assert_eq!(ctrls.pointer_up(20, 15), None);
        assert_ne!(ctrls.focus, label);
        assert_eq!(ctrls.focus, 0);
    }

    #[test]
    fn destroying_a_parent_takes_its_controls_with_it() {
        let mut ctrls = Controls::default();
        let a = button(&mut ctrls, 201, 60, 72);
        ctrls.focus = a;
        ctrls.destroy_children_of(PARENT);
        assert!(ctrls.is_empty());
        assert_eq!(ctrls.focus, 0);
    }

    #[test]
    fn report_header_and_blank_area_do_not_activate_selected_row() {
        let mut controls = Controls::default();
        let hwnd = controls.create(
            PARENT,
            ControlClass::ListView,
            100,
            String::new(),
            WS_VISIBLE | 1,
            0,
            0,
            100,
            60,
        );
        let c = controls.get_mut(hwnd).unwrap();
        c.list_items.push(("disc.iso".into(), 0));
        c.list_report_columns.push(ListColumn {
            title: "Name".into(),
            width: 100,
            format: 0,
            subitem: 0,
        });
        let header = c.list_header_height();
        controls.pointer_down(12, header + 1);
        assert!(matches!(
            controls.pointer_up(12, header + 1),
            Some(ControlAction::Notify { index: 0, .. })
        ));
        controls.pointer_down(12, 1);
        assert_eq!(controls.pointer_up(12, 1), Some(ControlAction::Consumed));
        controls.pointer_down(12, header + 1);
        assert_eq!(controls.pointer_up(12, 59), Some(ControlAction::Consumed));
    }

    #[test]
    fn list_view_tap_selects_the_row_actually_drawn_at_that_position() {
        let mut controls = Controls::default();
        let hwnd = controls.create(
            PARENT,
            ControlClass::ListView,
            1536,
            String::new(),
            0x10000000,
            10,
            10,
            100,
            60,
        );
        controls.get_mut(hwnd).unwrap().list_items = vec![
            ("New Trip".into(), 1),
            ("Enter Destination".into(), 2),
            ("Start Driving".into(), 3),
        ];
        controls.pointer_down(80, 44);
        assert_eq!(controls.get(hwnd).unwrap().list_selected, Some(2));
        assert!(matches!(
            controls.pointer_up(80, 44),
            Some(ControlAction::Notify { index: 2, .. })
        ));
        let mut bitmap = Bitmap::new(120, 80);
        let mut surface = Surface::Bitmap(&mut bitmap);
        controls.render(&mut surface);
        let offset = (44 * 120 + 108) * 2;
        assert_eq!(
            u16::from_le_bytes(surface.pixels()[offset..offset + 2].try_into().unwrap()),
            0x001f
        );
    }

    #[test]
    fn auto_arranged_icons_use_the_same_cell_for_labels_hit_testing_and_scrolling() {
        let mut controls = Controls::default();
        let hwnd = controls.create(
            PARENT,
            ControlClass::ListView,
            0,
            String::new(),
            0x1000_0000,
            0,
            0,
            204,
            160,
        );
        let control = controls.get_mut(hwnd).unwrap();
        control.list_spacing = (72, 36);
        control.list_font_height = 12;
        control.list_image_lists[0] = 1;
        control.list_image_sizes[0] = (32, 32);
        control.list_items = (0..7).map(|_| ("Two line label".into(), 0)).collect();
        assert_eq!(control.list_icon_cell(), (72, 63));
        assert_eq!(control.list_item_position(2), (0, 63));
        assert_eq!(control.list_item_at_point(30, 60), Some(0));
        assert_eq!(control.list_item_at_point(30, 64), Some(2));
        assert!(control.list_scrollbar_width() > 0);
        control.list_ensure_visible(6);
        assert_eq!(control.list_scroll_y, 92);
        assert!(control.list_item_in_view(6));
        assert_eq!(control.list_spacing, (72, 36));
        control.list_positions.resize(7, None);
        control.list_positions[6] = Some((10, 70));
        assert_eq!(control.list_item_position(6), (10, 70));
    }

    #[test]
    fn controls_paint_inside_their_own_rectangles() {
        let mut bm = Bitmap::new(240, 320);
        let mut surf = Surface::Bitmap(&mut bm);
        surf.fill_rect(0, 0, 240, 320, 0x07E0); // green backdrop
        let mut ctrls = Controls::default();
        button(&mut ctrls, 201, 60, 72);
        ctrls.render(&mut surf);

        let pixel = |x: i32, y: i32| -> u16 {
            let i = (y as usize * 240 + x as usize) * 2;
            let px = surf.pixels();
            u16::from_le_bytes([px[i], px[i + 1]])
        };
        // Inside the button: repainted.
        assert_ne!(pixel(100, 80), 0x07E0);
        // One pixel outside every edge: untouched.
        assert_eq!(pixel(59, 80), 0x07E0);
        assert_eq!(pixel(180, 80), 0x07E0);
        assert_eq!(pixel(100, 71), 0x07E0);
        assert_eq!(pixel(100, 98), 0x07E0);
    }

    #[test]
    fn a_zero_sized_control_paints_nothing() {
        let mut bm = Bitmap::new(64, 64);
        let mut surf = Surface::Bitmap(&mut bm);
        surf.fill_rect(0, 0, 64, 64, 0x07E0);
        let mut ctrls = Controls::default();
        // Created 0x0, as BlankApp does before its WM_SIZE runs.
        ctrls.create(
            PARENT,
            ControlClass::Button,
            201,
            "MsgBox".into(),
            WS_VISIBLE,
            0,
            0,
            0,
            0,
        );
        ctrls.render(&mut surf);
        assert!(surf
            .pixels()
            .chunks_exact(2)
            .all(|p| u16::from_le_bytes([p[0], p[1]]) == 0x07E0));
    }

    #[test]
    fn a_disabled_button_neither_focuses_nor_notifies() {
        let mut ctrls = Controls::default();
        // Solitaire's Undo button: WS_DISABLED until there is a move.
        let undo = ctrls.create(
            PARENT,
            ControlClass::Button,
            1002,
            "&Undo".into(),
            WS_VISIBLE | WS_DISABLED,
            10,
            10,
            77,
            22,
        );
        assert!(!ctrls.get(undo).unwrap().enabled);
        // The tap is swallowed — it must not reach the card table
        // underneath — but it takes neither the focus nor the press.
        assert_eq!(ctrls.pointer_down(20, 15), Some(ControlAction::Consumed));
        assert_eq!(ctrls.focus, 0);
        assert!(!ctrls.get(undo).unwrap().pressed);
        assert_eq!(ctrls.pointer_up(20, 15), Some(ControlAction::Consumed));

        // Nor does it answer a key, even if something forced the focus.
        ctrls.focus = undo;
        assert_eq!(ctrls.key_down(0x0D), Some(ControlAction::Consumed));
    }

    #[test]
    fn a_disabled_caption_is_etched_rather_than_plain_black() {
        let render = |style: u32| -> Vec<u16> {
            let mut bm = Bitmap::new(120, 40);
            let mut surf = Surface::Bitmap(&mut bm);
            // A static draws no background of its own, and a fresh
            // bitmap is all zeroes — which is `TEXT`. Lay down the
            // dialog face it would really sit on so "is there black
            // here" means something.
            surf.fill_rect(0, 0, 120, 40, ChildWindow::FACE);
            let mut ctrls = Controls::default();
            ctrls.create(
                PARENT,
                ControlClass::Static,
                1004,
                "Time:".into(),
                style,
                4,
                4,
                80,
                12,
            );
            ctrls.render(&mut surf);
            surf.pixels()
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect()
        };
        let on = render(WS_VISIBLE);
        let off = render(WS_VISIBLE | WS_DISABLED);
        assert_ne!(on, off);
        // Enabled: pure black glyphs, no highlight. Disabled: the
        // shadow/highlight pair and no black at all.
        assert!(on.contains(&ChildWindow::TEXT));
        assert!(!on.contains(&ChildWindow::SHADOW));
        assert!(off.contains(&ChildWindow::SHADOW));
        assert!(off.contains(&ChildWindow::LIGHT));
        assert!(!off.contains(&ChildWindow::TEXT));
    }

    /// A dialog panel with the Windows CE caption, sized and placed the
    /// way Solitaire's Options dialog is.
    fn captioned_panel(hwnd: u32) -> DialogPanel {
        DialogPanel {
            hwnd,
            x: 20,
            y: 24,
            w: 200,
            h: 100,
            visible: true,
            border: true,
            caption: Some("Options".into()),
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: true,
        }
    }

    #[test]
    fn raised_dialog_receives_clicks_above_newer_children() {
        let mut controls = Controls::default();
        let older = 0xdead_0100;
        let newer = 0xdead_0101;
        controls.add_panel(captioned_panel(older));
        let first = controls.create(
            older,
            ControlClass::Button,
            1,
            "Drive".into(),
            WS_VISIBLE,
            10,
            10,
            60,
            24,
        );
        controls.add_panel(captioned_panel(newer));
        let second = controls.create(
            newer,
            ControlClass::Button,
            2,
            "Other".into(),
            WS_VISIBLE,
            10,
            10,
            60,
            24,
        );
        let (x, y, _, _) = controls.screen_rect(first).unwrap();
        assert_eq!(controls.hit_test(x + 5, y + 5), Some(second));
        controls.raise_panel(older);
        assert_eq!(controls.hit_test(x + 5, y + 5), Some(first));
        controls.pointer_down(x + 5, y + 5);
        assert!(
            matches!(controls.pointer_up(x + 5, y + 5), Some(ControlAction::Clicked { parent, id: 1, hwnd }) if parent == older && hwnd == first)
        );
        // Empty foreground client space must not expose a covered control.
        controls.get_mut(first).unwrap().visible = false;
        assert_eq!(controls.hit_test(x + 5, y + 5), None);
        controls.panel_mut(older).unwrap().visible = false;
        assert_eq!(controls.hit_test(x + 5, y + 5), Some(second));
    }

    #[test]
    fn a_caption_pushes_the_client_origin_below_it() {
        let bare = DialogPanel {
            caption: None,
            ..captioned_panel(0xDEAD_0002)
        };
        assert_eq!(bare.caption_h(), 0);
        assert_eq!(bare.client_origin(), (21, 25));

        let titled = captioned_panel(0xDEAD_0002);
        assert_eq!(titled.caption_h(), DialogPanel::CAPTION_H);
        assert_eq!(titled.client_origin(), (21, 25 + DialogPanel::CAPTION_H));
        // The OK box sits inside the caption, hard against the right
        // edge — never over the client area.
        let (bx, by, bw, bh) = titled.ok_box().expect("captioned");
        assert!(bx + bw < titled.x + titled.w);
        assert!(by > titled.y);
        assert!(by + bh <= titled.y + 1 + DialogPanel::CAPTION_H);
        assert!(titled.ok_box_contains(bx + bw / 2, by + bh / 2));
        assert!(!titled.ok_box_contains(bx - 4, by + bh / 2));
        assert!(bare.ok_box().is_none());
        assert!(!bare.ok_box_contains(bx + bw / 2, by + bh / 2));
    }

    #[test]
    fn caption_styles_choose_close_done_and_context_help() {
        let hwnd = 0xDEAD_0002;
        let mut panel = captioned_panel(hwnd);
        panel.set_caption_styles(0, 0);
        assert!(panel.ok_box().is_none());
        assert!(panel.help_box().is_none());

        panel.set_caption_styles(0x0008_0000, 0);
        assert!(panel.help_box().is_none());
        let (x, y, _, _) = panel.ok_box().unwrap();
        let mut controls = Controls::default();
        controls.add_panel(panel);
        controls.pointer_down_in(hwnd, x, y);
        assert!(matches!(
            controls.pointer_up_in(hwnd, x, y),
            Some(ControlAction::Clicked { id: IDCANCEL, .. })
        ));

        let panel = controls.panel_mut(hwnd).unwrap();
        panel.set_caption_styles(0, DialogPanel::WS_EX_CAPTIONOKBTN | 0x400);
        assert_eq!(panel.caption_command, Some(IDOK));
        assert!(panel.help_box().is_some());
    }

    #[test]
    fn tapping_the_caption_ok_box_reports_idok_from_the_panel() {
        const MODAL: u32 = 0xDEAD_0002;
        let mut ctrls = Controls::default();
        ctrls.add_panel(captioned_panel(MODAL));
        let (bx, by, bw, bh) = ctrls.panel(MODAL).unwrap().ok_box().unwrap();
        let (cx, cy) = (bx + bw / 2, by + bh / 2);

        assert_eq!(
            ctrls.pointer_down_in(MODAL, cx, cy),
            Some(ControlAction::Consumed)
        );
        assert!(ctrls.panel(MODAL).unwrap().ok_pressed);
        assert_eq!(
            ctrls.pointer_up_in(MODAL, cx, cy),
            Some(ControlAction::Clicked {
                parent: MODAL,
                id: IDOK,
                hwnd: MODAL,
            })
        );
        assert!(!ctrls.panel(MODAL).unwrap().ok_pressed);

        // Released off the box: armed, then cancelled, like any button.
        ctrls.pointer_down_in(MODAL, cx, cy);
        assert_eq!(
            ctrls.pointer_up_in(MODAL, cx - 40, cy),
            Some(ControlAction::Consumed)
        );
        assert!(!ctrls.panel(MODAL).unwrap().ok_pressed);
    }

    #[test]
    fn the_help_box_sits_left_of_the_ok_box_and_is_not_part_of_it() {
        const MODAL: u32 = 0xDEAD_0002;
        let panel = captioned_panel(MODAL);
        let (ox, oy, ow, oh) = panel.ok_box().unwrap();
        let (hx, hy, hw, hh) = panel.help_box().unwrap();

        // Same row, to the left, not overlapping.
        assert_eq!((hy, hh), (oy, oh));
        assert!(hx + hw < ox);
        // The OK box is wide enough for the word, which is the whole
        // reason it is not square like the `?` beside it.
        assert!(ow >= font::str_width("OK"));
        assert_eq!(hw, hh);
        // Tapping the `?` is not tapping OK.
        assert!(!panel.ok_box_contains(hx + hw / 2, hy + hh / 2));
    }

    #[test]
    fn the_caption_ok_box_is_labelled_rather_than_left_blank() {
        const MODAL: u32 = 0xDEAD_0002;
        let mut bm = Bitmap::new(120, 40);
        let mut surf = Surface::Bitmap(&mut bm);
        let mut panel = captioned_panel(MODAL);
        (panel.x, panel.y, panel.w, panel.h) = (0, 0, 120, 40);
        panel.render(&mut surf);

        let (bx, by, bw, bh) = panel.ok_box().unwrap();
        let px = |x: i32, y: i32| -> u16 {
            let o = (y * 120 + x) as usize * 2;
            let p = surf.pixels();
            u16::from_le_bytes([p[o], p[o + 1]])
        };
        // Some pixel inside the box carries the label colour, and it is
        // neither the face nor the caption background behind it.
        let labelled = (by..by + bh).any(|y| (bx..bx + bw).any(|x| px(x, y) == DialogPanel::OK_FG));
        assert!(labelled, "the OK box drew no label");
        assert_ne!(DialogPanel::OK_FG, ChildWindow::FACE);
    }

    #[test]
    fn check_radio_button_selects_one_and_clears_the_rest_of_the_range() {
        const DLG: u32 = 0xDEAD_0002;
        const OTHER: u32 = 0xDEAD_0003;
        let mut ctrls = Controls::default();
        // Three radios in one group, plus a same-id control belonging to
        // a different dialog that must not be disturbed.
        let radio = |ctrls: &mut Controls, parent: u32, id: u32| {
            ctrls.create(
                parent,
                ControlClass::Button,
                id,
                String::new(),
                WS_VISIBLE | BS_AUTORADIOBUTTON,
                0,
                0,
                10,
                10,
            )
        };
        for id in 100..103 {
            let h = radio(&mut ctrls, DLG, id);
            ctrls.get_mut(h).unwrap().checked = id == 100;
        }
        let stranger = radio(&mut ctrls, OTHER, 101);
        ctrls.get_mut(stranger).unwrap().checked = true;

        assert_eq!(ctrls.check_radio_range(DLG, 100, 102, 101), 3);
        assert!(!ctrls.by_id(DLG, 100).unwrap().checked);
        assert!(ctrls.by_id(DLG, 101).unwrap().checked);
        assert!(!ctrls.by_id(DLG, 102).unwrap().checked);
        // The other dialog's control kept its state.
        assert!(ctrls.get(stranger).unwrap().checked);
        // A range that matches nothing reports so rather than panicking.
        assert_eq!(ctrls.check_radio_range(DLG, 900, 999, 950), 0);
    }

    #[test]
    fn a_dialog_on_top_hides_the_buttons_of_the_one_below() {
        const STRIP: u32 = 0xDEAD_0002;
        const MODAL: u32 = 0xDEAD_0003;
        let mut bm = Bitmap::new(120, 60);
        let mut surf = Surface::Bitmap(&mut bm);
        let mut ctrls = Controls::default();

        // A button strip along the right, then a modal over the top of
        // it — the Solitaire layout that exposed this.
        ctrls.add_panel(DialogPanel {
            hwnd: STRIP,
            x: 80,
            y: 0,
            w: 40,
            h: 60,
            visible: true,
            border: false,
            caption: None,
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: false,
        });
        ctrls.create(
            STRIP,
            ControlClass::Button,
            1000,
            "Exit".into(),
            WS_VISIBLE,
            0,
            0,
            38,
            20,
        );
        ctrls.add_panel(DialogPanel {
            hwnd: MODAL,
            x: 10,
            y: 5,
            w: 100,
            h: 50,
            visible: true,
            border: true,
            caption: Some("Options".into()),
            ok_pressed: false,
            caption_height: None,
            caption_command: Some(1),
            caption_help: false,
        });
        ctrls.render(&mut surf);

        let px = |x: usize, y: usize| -> u16 {
            let o = (y * 120 + x) * 2;
            let p = surf.pixels();
            u16::from_le_bytes([p[o], p[o + 1]])
        };
        // Inside the modal's caption, over where Exit sits: the caption
        // colour, not the button's face or its text.
        assert_eq!(px(90, 8), DialogPanel::CAPTION_BG);
        // The strip's button is still painted where the modal does not
        // reach it.
        assert_ne!(px(112, 2), DialogPanel::CAPTION_BG);
    }

    #[test]
    fn a_group_box_frames_its_radios_without_covering_them() {
        const MODAL: u32 = 0xDEAD_0002;
        const BS_AUTORADIO: u32 = 0x0009;
        let mut ctrls = Controls::default();
        // Solitaire's "Draw" group and the two radios inside it, at the
        // sizes the template really gives them.
        let group = ctrls.create(
            MODAL,
            ControlClass::Button,
            1009,
            "Draw".into(),
            WS_VISIBLE | BS_GROUPBOX,
            5,
            0,
            113,
            84,
        );
        let one = ctrls.create(
            MODAL,
            ControlClass::Button,
            1010,
            "One".into(),
            WS_VISIBLE | BS_AUTORADIO,
            15,
            24,
            75,
            21,
        );

        // The frame is not a button: it never takes the focus, and a tap
        // inside it reaches the radio rather than the frame.
        assert!(ctrls.get(group).unwrap().is_group_box());
        assert!(!ctrls.get(group).unwrap().is_push_button());
        assert!(!ctrls.get(group).unwrap().is_focusable());
        assert_eq!(ctrls.hit_test(20, 30), Some(one));
        // A point inside the frame but on no radio hits nothing at all.
        assert_eq!(ctrls.hit_test(20, 75), None);
    }

    #[test]
    fn a_group_box_is_an_etched_frame_not_a_raised_face() {
        let render = |style: u32| -> Vec<u16> {
            let mut bm = Bitmap::new(120, 60);
            let mut surf = Surface::Bitmap(&mut bm);
            surf.fill_rect(0, 0, 120, 60, ChildWindow::FACE);
            let mut ctrls = Controls::default();
            ctrls.create(
                PARENT,
                ControlClass::Button,
                1009,
                "Draw".into(),
                style,
                4,
                4,
                100,
                50,
            );
            ctrls.render(&mut surf);
            surf.pixels()
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect()
        };
        let group = render(WS_VISIBLE | BS_GROUPBOX);
        let push = render(WS_VISIBLE);
        assert_ne!(group, push);
        // Etched: both groove colours are present, and the caption is
        // still drawn in black.
        assert!(group.contains(&ChildWindow::SHADOW));
        assert!(group.contains(&ChildWindow::LIGHT));
        assert!(group.contains(&ChildWindow::TEXT));
        // The middle of a group box is untouched face — a push button
        // would have stamped its caption across the centre.
        let centre = 30 * 120 + 54;
        assert_eq!(group[centre], ChildWindow::FACE);
        assert_ne!(push[centre], ChildWindow::FACE);
    }

    #[test]
    fn class_names_are_matched_case_insensitively() {
        assert_eq!(
            ControlClass::from_class_name("BUTTON"),
            Some(ControlClass::Button)
        );
        assert_eq!(
            ControlClass::from_class_name("Edit"),
            Some(ControlClass::Edit)
        );
        assert_eq!(
            ControlClass::from_class_name("static"),
            Some(ControlClass::Static)
        );
        assert_eq!(ControlClass::from_class_name("CerfBlankApp"), None);
    }
    #[test]
    fn native_double_click_requires_two_presses_and_a_matching_release() {
        use crate::InputEvent::{PointerDown, PointerMove, PointerUp};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let soon = now + Duration::from_millis(100);
        let late = now + Duration::from_millis(501);
        let window = Some(PARENT);
        let other = Some(PARENT + 1);
        let down = PointerDown { x: 10, y: 10 };
        let up = PointerUp { x: 10, y: 10 };
        let mut controls = Controls::default();
        assert!(!controls.native_left_click(down, window, now));
        assert!(!controls.native_left_click(down, window, now));
        assert!(!controls.native_left_click(up, window, now));
        assert!(!controls
            .snapshot_copy()
            .native_left_click(down, window, soon));
        assert!(controls.native_left_click(down, window, soon));
        assert!(!controls.native_left_click(up, window, soon));
        assert!(!controls.native_left_click(down, window, soon));

        for (next, target, time) in [
            (down, other, soon),
            (PointerDown { x: 15, y: 10 }, window, soon),
            (down, window, late),
        ] {
            controls.cancel_capture();
            controls.native_left_click(down, window, now);
            controls.native_left_click(up, window, now);
            assert!(!controls.native_left_click(next, target, time));
        }

        controls.cancel_capture();
        controls.native_left_click(down, window, now);
        controls.native_left_click(PointerMove { x: 30, y: 10 }, None, now);
        controls.native_left_click(up, window, now);
        assert!(!controls.native_left_click(down, window, soon));
    }

    #[test]
    fn tabs_preserve_application_page_pixels_with_parent_brush() {
        let mut controls = Controls::default();
        let hwnd = controls.create(
            PARENT,
            ControlClass::Tab,
            7,
            String::new(),
            0x50000200,
            0,
            0,
            160,
            100,
        );
        let c = controls.get_mut(hwnd).unwrap();
        c.background_color = Some(0x0000ff);
        c.tab.items.push(TabItem {
            text: "Income".into(),
            ..Default::default()
        });
        c.tab.selected = Some(0);
        for bottom in [false, true] {
            c.style = (c.style & !2) | if bottom { 2 } else { 0 };
            let mut bitmap = Bitmap::new(160, 100);
            bitmap.pixels.fill(0x7b);
            c.render(&mut Surface::Bitmap(&mut bitmap), false);
            let pixel = |x: usize, y: usize| {
                let at = 2 * (y * 160 + x);
                u16::from_le_bytes(bitmap.pixels[at..at + 2].try_into().unwrap())
            };
            let seam = if bottom { 78 } else { 21 };
            assert_eq!(pixel(70, 60), 0x7b7b);
            assert_eq!(
                pixel(10, seam),
                crate::framebuffer::colorref_to_rgb565(0x0000ff)
            );
            assert_eq!(
                pixel(80, seam),
                if bottom {
                    ChildWindow::SHADOW
                } else {
                    ChildWindow::LIGHT
                }
            );
        }
    }
    #[test]
    fn list_activation_requires_two_matching_clicks_or_enter() {
        let mut controls = Controls::default();
        let list = controls.create(
            PARENT,
            ControlClass::ListView,
            7,
            String::new(),
            WS_VISIBLE | 1,
            0,
            0,
            120,
            100,
        );
        controls.get_mut(list).unwrap().list_items =
            vec![("Folder".into(), 11), ("File".into(), 22)];
        button(&mut controls, 8, 160, 0);
        let tap = |controls: &mut Controls, x, y| {
            controls.pointer_down(x, y);
            controls.pointer_up(x, y)
        };
        let notification = |index, code| {
            Some(ControlAction::Notify {
                parent: PARENT,
                id: 7,
                hwnd: list,
                index,
                code: code as u32,
            })
        };
        assert_eq!(tap(&mut controls, 10, 8), notification(0, -2i32));
        assert!(controls.snapshot_copy().last_list_click.is_none());
        assert!(controls.last_list_click.is_some());
        assert_eq!(tap(&mut controls, 10, 8), notification(0, -3i32));
        assert_eq!(tap(&mut controls, 10, 8), notification(0, -2i32));
        tap(&mut controls, 170, 8);
        assert_eq!(tap(&mut controls, 10, 8), notification(0, -2i32));
        let second_y = controls.get(list).unwrap().list_row_height() + 8;
        assert_eq!(tap(&mut controls, 10, second_y), notification(1, -2i32));
        assert_eq!(tap(&mut controls, 10, second_y), notification(1, -3i32));
        assert_eq!(tap(&mut controls, 10, second_y), notification(1, -2i32));
        tap(&mut controls, 350, 140);
        assert_eq!(tap(&mut controls, 10, second_y), notification(1, -2i32));
        controls.last_list_click.as_mut().unwrap().4 =
            std::time::Instant::now() - std::time::Duration::from_millis(600);
        assert_eq!(tap(&mut controls, 10, second_y), notification(1, -2i32));
        assert_eq!(tap(&mut controls, 16, second_y), notification(1, -2i32));
        assert_eq!(controls.key_down(13), notification(1, -4i32));
        assert_eq!(controls.key_down_in(PARENT, 13), notification(1, -4i32));
        assert_eq!(tap(&mut controls, 16, second_y), notification(1, -2i32));
        controls.pointer_down(10, 8);
        assert_eq!(controls.pointer_up(10, 90), Some(ControlAction::Consumed));
        assert_eq!(tap(&mut controls, 10, 8), notification(0, -2i32));
        controls.destroy(list);
        assert!(controls.last_list_click.is_none());
    }
}

#[cfg(test)]
mod dropdown_rectangle_tests {
    use super::*;

    #[test]
    fn dropdown_window_rect_excludes_popup_while_simple_combo_keeps_its_list() {
        let mut controls = Controls::default();
        for (style, expected_height) in [(0, 20), (1, 150), (2, 20), (3, 20)] {
            let hwnd = controls.create(
                0,
                ControlClass::ComboBox,
                1,
                String::new(),
                style,
                13,
                27,
                180,
                150,
            );
            for open in [false, true] {
                controls.get_mut(hwnd).unwrap().choice_open = open;
                assert_eq!(
                    controls.screen_rect(hwnd),
                    Some((13, 27, 180, expected_height))
                );
                assert_eq!(controls.get(hwnd).unwrap().h, 150);
            }
        }
    }
}

#[cfg(test)]
mod list_selection_tests {
    use super::*;
    const PARENT: u32 = 0xDEAD_0001;

    #[test]
    fn list_marquee_tracks_selection_in_both_directions_and_cancels_without_activation() {
        let mut controls = Controls::default();
        let h = controls.create(
            PARENT,
            ControlClass::ListView,
            9,
            String::new(),
            WS_VISIBLE,
            0,
            0,
            220,
            180,
        );
        let c = controls.get_mut(h).unwrap();
        c.list_items = (0..4).map(|i| (format!("Item {i}"), i)).collect();
        c.list_image_lists[0] = 123;
        c.list_image_sizes[0] = (16, 16);
        c.list_spacing = (60, 60);
        let gdi = crate::gdi::GdiState::new();
        controls.pointer_down_with_fonts(200, 150, &gdi);
        controls.pointer_move_with_fonts(0, 0, &gdi);
        assert_eq!(
            (0..4)
                .filter(|&i| controls.get(h).unwrap().list_item_state(i) & 2 != 0)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        controls.pointer_move_with_fonts(65, 1, &gdi);
        assert_eq!(
            (0..4)
                .filter(|&i| controls.get(h).unwrap().list_item_state(i) & 2 != 0)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(controls.pointer_up(65, 1), Some(ControlAction::Consumed));
        assert!(controls.list_marquee.is_none());
        assert_eq!(controls.capture, 0);
        controls.list_view_right_down(65, 1, &gdi);
        assert_eq!(
            (0..4)
                .filter(|&i| controls.get(h).unwrap().list_item_state(i) & 2 != 0)
                .count(),
            2
        );
        controls.pointer_down(200, 150);
        assert!((0..4).all(|i| controls.get(h).unwrap().list_item_state(i) & 2 == 0));
        controls.pointer_move_with_fonts(0, 0, &gdi);
        let saved = controls.snapshot_copy();
        assert!(saved.list_marquee.is_none());
        assert_eq!(saved.capture, 0);
        controls.cancel_capture();
        assert!(controls.list_marquee.is_none());
        assert_eq!(controls.pointer_up(0, 0), Some(ControlAction::Consumed));
        assert!(controls.last_list_click.is_none());
    }

    #[test]
    fn list_selection_keeps_focus_independent_and_honors_single_and_modifier_styles() {
        for single in [false, true] {
            let mut controls = Controls::default();
            let h = controls.create(
                PARENT,
                ControlClass::ListView,
                9,
                String::new(),
                WS_VISIBLE | 1 | if single { 4 } else { 0 },
                0,
                0,
                180,
                180,
            );
            let c = controls.get_mut(h).unwrap();
            c.list_items = (0..5).map(|i| (i.to_string(), i)).collect();
            c.select_list_item(1, false, false);
            c.select_list_item(3, false, true);
            assert_eq!(c.list_item_state(1) & 2, if single { 0 } else { 2 });
            assert_eq!(c.list_item_state(3) & 3, 3);
            c.select_list_item(4, true, false);
            assert_eq!(c.list_item_state(3) & 2, if single { 0 } else { 2 });
            c.set_list_item_state(4, 0, 2);
            assert_eq!(
                c.list_item_state(4) & 3,
                1,
                "deselecting must not clear keyboard focus"
            );
            c.set_all_list_item_states(2, 2);
            assert_eq!(
                (0..5).filter(|&i| c.list_item_state(i) & 2 != 0).count(),
                if single { 1 } else { 5 }
            );
            assert_eq!(c.list_item_state(4) & 1, 1);
            controls.focus = h;
            controls.key_down_with_modifiers(0x25, false, true, &crate::gdi::GdiState::new());
            controls.set_list_modifiers(false, false);
            controls.pointer_down(170, 170);
            controls.pointer_move_with_fonts(0, 0, &crate::gdi::GdiState::new());
            if single {
                assert!(controls.list_marquee.is_none());
            }
        }
    }
}
