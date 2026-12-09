//! Shared rectangular edge and common frame-control rasterization.
use crate::{framebuffer::colorref_to_rgb565 as rgb, gdi::Surface};

pub fn system_color(idx: i32) -> u32 {
    match idx & !0x4000_0000 {
        // COLOR_SCROLLBAR / COLOR_BACKGROUND / COLOR_INACTIVECAPTION /
        // COLOR_MENU. Menus share BTNFACE; active titles retain the shell blue.
        0 | 1 | 3 | 4 => 0x00C8C8C8,
        2 => 0x00800000, // COLOR_ACTIVECAPTION, same blue as CE Run dialogs
        // COLOR_WINDOW
        5 => 0x00FFFFFF,
        // COLOR_WINDOWFRAME / COLOR_MENUTEXT / COLOR_WINDOWTEXT / COLOR_BTNTEXT
        6 | 7 | 8 | 18 => 0x00000000,
        9 => 0x00FFFFFF, // COLOR_CAPTIONTEXT
        // COLOR_ACTIVEBORDER / COLOR_INACTIVEBORDER
        10 | 11 => 0x00808080,
        // COLOR_APPWORKSPACE / COLOR_HIGHLIGHT
        12 => 0x00C0C0C0,
        13 => 0x00FF0000,
        // COLOR_HIGHLIGHTTEXT / COLOR_BTNFACE
        14 => 0x00FFFFFF,
        15 => 0x00C8C8C8,
        // COLOR_BTNSHADOW / COLOR_GRAYTEXT
        16 => 0x00808080,
        17 => 0x00808080,
        19 => 0x00000000, // COLOR_INACTIVECAPTIONTEXT
        20 => 0x00FFFFFF, // COLOR_3DHILIGHT
        21 => 0x00404040, // COLOR_3DDKSHADOW
        22 => 0x00DFDFDF, // COLOR_3DLIGHT
        23 => 0x00000000, // COLOR_INFOTEXT
        24 => 0x00E1FFFF, // COLOR_INFOBK
        26 => 0x00000000, // COLOR_STATICTEXT (Windows CE)
        // Anything else — silver.
        _ => 0x00C8C8C8,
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
pub(crate) fn border(s: &mut Surface<'_>, r: [i32; 4], top: u16, bottom: u16, flags: u32) {
    if r[0] >= r[2] || r[1] >= r[3] {
        return;
    }
    if flags & 1 != 0 {
        s.fill_rect(r[0], r[1], 1, r[3].saturating_sub(r[1]), top);
    }
    if flags & 2 != 0 {
        s.fill_rect(r[0], r[1], r[2].saturating_sub(r[0]), 1, top);
    }
    if flags & 4 != 0 {
        s.fill_rect(r[2] - 1, r[1], 1, r[3].saturating_sub(r[1]), bottom);
    }
    if flags & 8 != 0 {
        s.fill_rect(r[0], r[3] - 1, r[2].saturating_sub(r[0]), 1, bottom);
    }
}
pub fn edge_inset(mut r: [i32; 4], edge: u32, flags: u32) -> [i32; 4] {
    let n = i32::from(edge & 3 != 0) + i32::from(edge & 12 != 0);
    if flags & 1 != 0 {
        r[0] = r[0].saturating_add(n);
    }
    if flags & 2 != 0 {
        r[1] = r[1].saturating_add(n);
    }
    if flags & 4 != 0 {
        r[2] = r[2].saturating_sub(n);
    }
    if flags & 8 != 0 {
        r[3] = r[3].saturating_sub(n);
    }
    r
}
pub fn draw_edge(s: &mut Surface<'_>, mut r: [i32; 4], edge: u32, flags: u32) -> [i32; 4] {
    for (raised, sunken, outer) in [(1, 2, true), (4, 8, false)] {
        if edge & (raised | sunken) == 0 {
            continue;
        }
        let down = edge & sunken != 0;
        let (a, b) = if flags & 0xc000 != 0 {
            (rgb(system_color(16)), rgb(system_color(16)))
        } else if down {
            (
                rgb(system_color(if outer { 16 } else { 21 })),
                rgb(system_color(if outer { 20 } else { 22 })),
            )
        } else {
            (
                rgb(system_color(if outer { 22 } else { 20 })),
                rgb(system_color(if outer { 21 } else { 16 })),
            )
        };
        border(s, r, a, b, flags);
        if flags & 1 != 0 {
            r[0] = r[0].saturating_add(1);
        }
        if flags & 2 != 0 {
            r[1] = r[1].saturating_add(1);
        }
        if flags & 4 != 0 {
            r[2] = r[2].saturating_sub(1);
        }
        if flags & 8 != 0 {
            r[3] = r[3].saturating_sub(1);
        }
    }
    if flags & 0x800 != 0 {
        fill(s, r, rgb(system_color(15)));
    }
    r
}
pub fn frame_control_supported(kind: u32, state: u32) -> bool {
    match kind {
        1 => state & 0xff <= 4,
        2 => matches!(state & 0xff, 0 | 1 | 2 | 4),
        3 => matches!(state & 0xff, 0 | 1 | 2 | 3 | 5 | 8 | 16),
        4 => matches!(state & 0xff, 0 | 1 | 2 | 4 | 8 | 16),
        _ => false,
    }
}
fn arrow(s: &mut Surface<'_>, x: i32, y: i32, direction: u32, radius: i32, c: u16) {
    for i in 0..=radius {
        for j in -i..=i {
            let (dx, dy) = match direction {
                0 => (j, i),
                1 => (j, -i),
                2 => (i, j),
                _ => (-i, j),
            };
            s.put_pixel(x + dx, y + dy, c);
        }
    }
}
fn check(s: &mut Surface<'_>, x: i32, y: i32, c: u16) {
    s.line((x - 3, y), (x, y + 3), c, 2);
    s.line((x, y + 3), (x + 5, y - 3), c, 2);
}
pub fn draw_frame_control(s: &mut Surface<'_>, rect: [i32; 4], kind: u32, state: u32) {
    let (sw, sh) = s.dimensions();
    if rect[0] >= rect[2]
        || rect[1] >= rect[3]
        || rect[0] >= sw as i32
        || rect[1] >= sh as i32
        || rect[2] <= 0
        || rect[3] <= 0
    {
        return;
    }
    let Some(width) = rect[2].checked_sub(rect[0]) else {
        return;
    };
    let Some(height) = rect[3].checked_sub(rect[1]) else {
        return;
    };
    let code = state & 0xff;
    let pushed = state & 0x200 != 0;
    let inactive = state & 0x100 != 0;
    let flat = state & 0xc000 != 0;
    let face = rgb(system_color(15));
    let ink = rgb(system_color(if inactive { 17 } else { 18 }));
    let delta = i32::from(pushed);
    let x = rect[0].saturating_add(width / 2).saturating_add(delta);
    let y = rect[1].saturating_add(height / 2).saturating_add(delta);
    let radius = (width.min(height) / 4).clamp(0, 6);
    if kind == 2 {
        match code {
            0 | 4 => arrow(s, x + 2, y, 3, radius, ink),
            1 => check(s, x, y, ink),
            2 => s.ellipse([x - 2, y - 2, x + 3, y + 3], Some(ink), None),
            _ => (),
        }
        return;
    }
    if kind == 4 && code != 16 {
        let size = width.min(height).min(13);
        let r = [
            x - size / 2,
            y - size / 2,
            x - size / 2 + size,
            y - size / 2 + size,
        ];
        let background = rgb(system_color(if pushed { 15 } else { 5 }));
        if matches!(code, 1 | 2 | 4) {
            s.ellipse(
                r,
                Some(if code == 2 { 0xffff } else { background }),
                Some((ink, 1)),
            );
            if state & 0x400 != 0 {
                s.ellipse(inset(r, 4), Some(ink), None);
            }
        } else {
            fill(s, r, background);
            draw_edge(s, r, 10, 15 | if flat { 0x4000 } else { 0 });
            if state & 0x400 != 0 {
                check(
                    s,
                    x,
                    y,
                    if code == 8 {
                        rgb(system_color(17))
                    } else {
                        ink
                    },
                );
            }
        }
        return;
    }
    if state & 0x800 == 0 {
        fill(s, rect, face);
    }
    if kind == 3 && matches!(code, 8 | 16) {
        for i in [3, 7, 11] {
            s.line(
                (rect[2] - i, rect[3] - 2),
                (rect[2] - 2, rect[3] - i),
                rgb(system_color(16)),
                1,
            );
            s.line(
                (rect[2] - i + 1, rect[3] - 2),
                (rect[2] - 2, rect[3] - i + 1),
                0xffff,
                1,
            );
        }
        return;
    }
    draw_edge(
        s,
        rect,
        if pushed { 10 } else { 5 },
        15 | if flat { 0x4000 } else { 0 },
    );
    if kind == 4 {
        return;
    }
    if kind == 3 {
        let direction = if code == 5 { 1 } else { code };
        let offset = radius / 2;
        let (ax, ay) = match direction {
            0 => (x, y - offset),
            1 => (x, y + offset),
            2 => (x - offset, y),
            _ => (x + offset, y),
        };
        arrow(s, ax, ay, direction, radius, ink);
        return;
    }
    match code {
        0 => {
            s.line((x - 3, y - 3), (x + 4, y + 4), ink, 2);
            s.line((x - 3, y + 3), (x + 4, y - 4), ink, 2);
        }
        1 => s.fill_rect(x - 4, y + 3, 7, 2, ink),
        2 | 3 => {
            let r = [x - 4, y - 4, x + 4, y + 3];
            if code == 3 {
                s.stroke_rect(x - 1, y - 4, 6, 6, ink);
            }
            s.stroke_rect(r[0], r[1] + i32::from(code == 3) * 2, 8, 7, ink);
            s.fill_rect(r[0], r[1] + i32::from(code == 3) * 2, 8, 2, ink);
        }
        4 => {
            crate::font::draw_str(s, x - 3, y - 4, "?", ink);
        }
        _ => (),
    }
}
