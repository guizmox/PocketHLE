//! Classic CE non-client geometry and the shared GDI button/edge rasterizer.
//! CerfDemo measures its caption/frame before animating the client bitmap;
//! BlankApp uses AdjustWindowRectEx to reserve that same space for controls.
use crate::{framebuffer::colorref_to_rgb565 as rgb, gdi::Surface};
use std::collections::HashMap;

pub const WS_CAPTION: u32 = 0x00c0_0000;
pub const WS_SYSMENU: u32 = 0x0008_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
pub const CAPTION_HEIGHT: i32 = 20;
pub const MENU_HEIGHT: i32 = 20;
pub const SCROLLBAR: i32 = 16;

pub fn is_desktop_layer(style: u32, rect: (i32, i32, i32, i32), screen: (u32, u32)) -> bool {
    style & (0x4000_0000 | WS_CAPTION) == 0
        && rect.0 <= 0
        && rect.1 <= 0
        && rect.2 >= screen.0 as i32
        && ((style & 0x8000_0000 != 0 && rect.3 >= screen.1 as i32)
            || (style & 0x0600_0000 == 0x0600_0000
                && rect.3 >= (screen.1 as i32 - crate::shell_menu::HEIGHT).max(0)))
}

/// The classic profile gives PocketPC application windows their requested
/// frame buttons. Portable Explorer omits WS_CAPTION on its browse window;
/// popup desktops and ordinary controls keep their own geometry. Border-only
/// windows such as CE6 Control Panel lay out against SPI_GETWORKAREA and use
/// a command-bar Close button instead of an extra caption inset.
pub fn classic_style(style: u32) -> u32 {
    if style & 0xc000_0000 == 0
        && style & (0x0040_0000 | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX) != 0
        && style & WS_CAPTION != WS_CAPTION
    {
        let resize = if style & (WS_MINIMIZEBOX | WS_MAXIMIZEBOX) != 0 {
            WS_THICKFRAME
        } else {
            0
        };
        style | WS_CAPTION | WS_SYSMENU | resize
    } else {
        style
    }
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClassicWindows {
    pub enabled: bool,
    pub z_order: Vec<u32>,
    pub menu_bars: std::collections::BTreeMap<u32, u32>,
    pub restored: HashMap<u32, (i32, i32, i32, i32)>,
    pub window_dcs: HashMap<u32, u32>,
    pub pressed: Option<(u32, u32)>,
    pub drag: Option<Drag>,
    pub system_menu: Option<u32>,
    #[serde(skip)]
    pub last_stamp: Option<u64>,
    #[serde(skip)]
    pub checked_at: Option<std::time::Instant>,
}
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Drag {
    pub hwnd: u32,
    pub hit: u32,
    pub start: (i32, i32),
    pub bounds: (i32, i32, i32, i32),
}
impl ClassicWindows {
    pub fn raise(&mut self, hwnd: u32, topmost: bool, styles: &HashMap<u32, (u32, u32)>) {
        self.z_order.retain(|&h| h != hwnd);
        let index = if topmost {
            self.z_order.len()
        } else {
            self.z_order
                .iter()
                .position(|h| styles.get(h).is_some_and(|s| s.1 & 8 != 0))
                .unwrap_or(self.z_order.len())
        };
        self.z_order.insert(index, hwnd);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Metrics {
    pub border: i32,
    pub caption: i32,
    pub menu: i32,
    pub client_edge: i32,
    pub vertical_scroll: i32,
    pub horizontal_scroll: i32,
}
impl Metrics {
    pub fn new(style: u32, extended: u32, menu: bool) -> Self {
        let caption = style & WS_CAPTION == WS_CAPTION;
        Self {
            border: if style & WS_THICKFRAME != 0 {
                4
            } else if caption || style & 0x0040_0000 != 0 || extended & 1 != 0 {
                3
            } else if style & 0x0080_0000 != 0 {
                1
            } else {
                0
            },
            caption: if caption {
                if extended & 0x80 != 0 {
                    16
                } else {
                    CAPTION_HEIGHT
                }
            } else {
                0
            },
            menu: if menu { MENU_HEIGHT } else { 0 },
            client_edge: if extended & 0x200 != 0 { 2 } else { 0 },
            vertical_scroll: if style & 0x0020_0000 != 0 {
                SCROLLBAR
            } else {
                0
            },
            horizontal_scroll: if style & 0x0010_0000 != 0 {
                SCROLLBAR
            } else {
                0
            },
        }
    }
    pub fn insets(self) -> [i32; 4] {
        let edge = self.border + self.client_edge;
        [
            edge,
            edge + self.caption + self.menu,
            edge + self.vertical_scroll,
            edge + self.horizontal_scroll,
        ]
    }
    pub fn client_size(self, width: i32, height: i32) -> (i32, i32) {
        let r = self.insets();
        (
            (width.saturating_sub(r[0] + r[2])).max(0),
            (height.saturating_sub(r[1] + r[3])).max(0),
        )
    }
    pub fn adjust(self, r: [i32; 4]) -> [i32; 4] {
        let i = self.insets();
        [
            r[0].saturating_sub(i[0]),
            r[1].saturating_sub(i[1]),
            r[2].saturating_add(i[2]),
            r[3].saturating_add(i[3]),
        ]
    }
}

use crate::gdi_frame::border;
pub use crate::gdi_frame::{draw_edge, draw_frame_control, system_color};
#[derive(Debug, Clone, Copy)]
pub struct CaptionButton {
    pub hit: u32,
    pub command: u32,
    pub glyph: u32,
    pub rect: [i32; 4],
}
pub fn caption_buttons(rect: (i32, i32, i32, i32), style: u32, m: Metrics) -> Vec<CaptionButton> {
    if m.caption == 0 || style & WS_SYSMENU == 0 {
        return Vec::new();
    }
    let rect = bounded_rect(rect);
    let (x, y, w, _) = rect;
    let size = (m.caption - 4).max(1);
    let mut right = x.saturating_add(w).saturating_sub(m.border + 2);
    let top = y.saturating_add(m.border + 2);
    let mut buttons = Vec::new();
    for (allowed, hit, command, glyph) in [
        (true, 20, 0xf060, 0),
        (
            style & WS_MAXIMIZEBOX != 0,
            9,
            if style & 0x0100_0000 != 0 {
                0xf120
            } else {
                0xf030
            },
            if style & 0x0100_0000 != 0 { 3 } else { 2 },
        ),
        (style & WS_MINIMIZEBOX != 0, 8, 0xf020, 1),
    ] {
        if allowed {
            buttons.push(CaptionButton {
                hit,
                command,
                glyph,
                rect: [right - size, top, right, top + size],
            });
            right -= size + if hit == 20 { 3 } else { 1 };
        }
    }
    buttons
}
fn bounded_rect(r: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    (
        r.0.clamp(-1048576, 1048576),
        r.1.clamp(-1048576, 1048576),
        r.2.clamp(0, 65536),
        r.3.clamp(0, 65536),
    )
}
pub fn contains(r: [i32; 4], x: i32, y: i32) -> bool {
    x >= r[0] && y >= r[1] && x < r[2] && y < r[3]
}

pub fn hit_test(rect: (i32, i32, i32, i32), style: u32, metrics: Metrics, x: i32, y: i32) -> u32 {
    let rect = bounded_rect(rect);
    let (left, top, width, height) = rect;
    let (right, bottom) = (left.saturating_add(width), top.saturating_add(height));
    if !contains([left, top, right, bottom], x, y) {
        return 0;
    }
    if style & WS_THICKFRAME != 0 && style & 0x2100_0000 == 0 {
        let b = metrics.border;
        let corner = (metrics.caption + b).max(12);
        if y < top + b {
            return if x < left + corner {
                13
            } else if x >= right - corner {
                14
            } else {
                12
            };
        }
        if y >= bottom - b {
            return if x < left + corner {
                16
            } else if x >= right - corner {
                17
            } else {
                15
            };
        }
        if x < left + b {
            return if y < top + corner {
                13
            } else if y >= bottom - corner {
                16
            } else {
                10
            };
        }
        if x >= right - b {
            return if y < top + corner {
                14
            } else if y >= bottom - corner {
                17
            } else {
                11
            };
        }
    }
    if metrics.caption != 0
        && y >= top + metrics.border
        && y < top + metrics.border + metrics.caption
    {
        if let Some(button) = caption_buttons(rect, style, metrics)
            .into_iter()
            .find(|b| contains(b.rect, x, y))
        {
            return button.hit;
        }
        if style & WS_SYSMENU != 0 && x < left + metrics.border + 22 {
            return 3;
        }
        return 2;
    }
    let [l, t, r, b] = metrics.insets();
    let client = [left + l, top + t, right - r, bottom - b];
    if contains(client, x, y) {
        return 1;
    }
    if metrics.menu != 0
        && y >= top + metrics.border + metrics.caption
        && y < top + t - metrics.client_edge
    {
        return 5;
    }
    if metrics.vertical_scroll != 0 && x >= client[2] && y >= client[1] && y < client[3] {
        return 7;
    }
    if metrics.horizontal_scroll != 0 && y >= client[3] && x >= client[0] && x < client[2] {
        return 6;
    }
    18
}

pub fn system_menu_items(style: u32) -> Vec<(u32, &'static str, bool)> {
    vec![
        (0xf120, "Restore", style & 0x2100_0000 != 0),
        (0xf010, "Move", style & 0x0100_0000 == 0),
        (
            0xf000,
            "Size",
            style & WS_THICKFRAME != 0 && style & 0x2100_0000 == 0,
        ),
        (
            0xf020,
            "Minimize",
            style & WS_MINIMIZEBOX != 0 && style & 0x2000_0000 == 0,
        ),
        (
            0xf030,
            "Maximize",
            style & WS_MAXIMIZEBOX != 0 && style & 0x0100_0000 == 0,
        ),
        (0xf060, "Close", true),
    ]
}

pub fn system_menu_rect(rect: (i32, i32, i32, i32), metrics: Metrics) -> [i32; 4] {
    let rect = bounded_rect(rect);
    let (x, y) = (
        rect.0 + metrics.border,
        rect.1 + metrics.border + metrics.caption,
    );
    [x, y, x + 144, y + 6 * MENU_HEIGHT + 4]
}

pub fn draw_system_menu(
    s: &mut Surface<'_>,
    rect: (i32, i32, i32, i32),
    style: u32,
    metrics: Metrics,
    font: &crate::gdi::Font,
) {
    let r = system_menu_rect(rect, metrics);
    fill(s, r, rgb(system_color(4)));
    draw_edge(s, r, 5, 15);
    for (index, (_, title, enabled)) in system_menu_items(style).into_iter().enumerate() {
        let text = crate::text::layout(Some(font), &title.encode_utf16().collect::<Vec<_>>());
        let y = r[1] + 2 + index as i32 * MENU_HEIGHT;
        text.draw(
            s,
            r[0] + 20,
            y + (MENU_HEIGHT - text.height) / 2,
            rgb(system_color(if enabled { 7 } else { 17 })),
            [r[0] + 2, y, r[2] - 2, y + MENU_HEIGHT],
        );
    }
}

/// Shared rasterizer inputs; borrowed resources remain owned by GDI/the window.
pub struct FrameContent<'a> {
    pub title: &'a str,
    pub active: bool,
    pub pressed: Option<u32>,
    pub face: Option<&'a crate::gdi::Font>,
    pub icon: Option<&'a crate::imaging::Image>,
}
pub fn draw_window_frame(
    s: &mut Surface<'_>,
    rect: (i32, i32, i32, i32),
    style: u32,
    m: Metrics,
    content: FrameContent<'_>,
) {
    let FrameContent {
        title,
        active,
        pressed,
        face,
        icon,
    } = content;
    let rect = bounded_rect(rect);
    let (x, y, w, h) = rect;
    let r = [x, y, x.saturating_add(w), y.saturating_add(h)];
    if m.border >= 2 {
        draw_edge(s, r, 5, 15);
        for i in 2..m.border {
            border(
                s,
                inset(r, i),
                rgb(system_color(15)),
                rgb(system_color(15)),
                15,
            );
        }
    } else if m.border != 0 {
        border(s, r, 0, 0, 15);
    }
    if m.caption != 0 {
        let top = y + m.border;
        let cap = [x + m.border, top, x + w - m.border, top + m.caption];
        fill(s, cap, rgb(system_color(if active { 3 } else { 2 })));
        let buttons = caption_buttons(rect, style, m);
        let text_right = buttons
            .iter()
            .map(|b| b.rect[0] - 3)
            .min()
            .unwrap_or(cap[2] - 3);
        let mut left = cap[0] + 4;
        if style & WS_SYSMENU != 0 {
            draw_caption_icon(s, rect, style, m, active, icon);
            left += 18;
        }
        let layout = crate::text::layout(face, &title.encode_utf16().collect::<Vec<_>>());
        layout.draw(
            s,
            left,
            top + (m.caption - layout.height) / 2,
            rgb(system_color(if active { 9 } else { 19 })),
            [left, top, text_right, top + m.caption],
        );
        for b in buttons {
            draw_frame_control(
                s,
                b.rect,
                1,
                b.glyph | if pressed == Some(b.hit) { 0x200 } else { 0 },
            );
        }
    }
    if m.client_edge != 0 {
        draw_edge(
            s,
            [
                x + m.border,
                y + m.border + m.caption + m.menu,
                x + w - m.border - m.vertical_scroll,
                y + h - m.border - m.horizontal_scroll,
            ],
            10,
            15,
        );
    }
}

pub fn draw_caption_icon(
    s: &mut Surface<'_>,
    rect: (i32, i32, i32, i32),
    style: u32,
    m: Metrics,
    active: bool,
    icon: Option<&crate::imaging::Image>,
) {
    if m.caption == 0 || style & WS_SYSMENU == 0 {
        return;
    }
    let rect = bounded_rect(rect);
    let left = rect.0 + m.border + 4;
    let top = rect.1 + m.border + (m.caption - 16) / 2;
    let bounds = [left, top, left + 16, top + 16];
    fill(s, bounds, rgb(system_color(if active { 3 } else { 2 })));
    if let Some(icon) = icon {
        icon.draw(s, left, top, 16, 16, bounds);
    }
}

fn fill(s: &mut Surface<'_>, r: [i32; 4], c: u16) {
    s.fill_rect(
        r[0],
        r[1],
        r[2].saturating_sub(r[0]),
        r[3].saturating_sub(r[1]),
        c,
    );
}

fn inset(r: [i32; 4], n: i32) -> [i32; 4] {
    [
        r[0].saturating_add(n),
        r[1].saturating_add(n),
        r[2].saturating_sub(n),
        r[3].saturating_sub(n),
    ]
}

impl ClassicWindows {
    pub fn discard(&mut self, hwnd: u32, gdi: &mut crate::gdi::GdiState) {
        self.z_order.retain(|h| *h != hwnd);
        self.restored.remove(&hwnd);
        if let Some(bar) = self.menu_bars.remove(&hwnd) {
            gdi.shell_menus.remove_bar(bar);
        }
        if self.pressed.is_some_and(|p| p.0 == hwnd) {
            self.pressed = None;
        }
        if self.drag.is_some_and(|d| d.hwnd == hwnd) {
            self.drag = None;
        }
        if self.system_menu == Some(hwnd) {
            self.system_menu = None;
        }
        if let Some(dc) = self.window_dcs.remove(&hwnd) {
            let bitmap = gdi.dc(dc).and_then(|d| d.selected_bitmap);
            gdi.delete(dc);
            if let Some(b) = bitmap {
                gdi.delete(b);
            }
        }
        self.last_stamp = None;
    }
}

/// Guest shell windows remain owned by their ordinary window metadata.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct ShellRegistration {
    pub desktop: Option<u32>,
    pub taskbar: Option<(u32, bool)>,
    pub started: std::collections::BTreeSet<u32>,
}
impl ShellRegistration {
    pub fn remove(&mut self, hwnd: u32) {
        if self.desktop == Some(hwnd) {
            self.desktop = None;
        }
        if self.taskbar.is_some_and(|(h, _)| h == hwnd) {
            self.taskbar = None;
        }
    }
    pub fn validate(&self, windows: &HashMap<u32, String>) -> Result<(), String> {
        if self.started.len() > 1024
            || self
                .desktop
                .into_iter()
                .chain(self.taskbar.map(|t| t.0))
                .any(|h| !windows.contains_key(&h))
        {
            return Err("Invalid saved shell window owner".into());
        }
        Ok(())
    }
}
