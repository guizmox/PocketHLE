//! Built-in list scrollbars share the control's item offset and capture.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct ScrollDrag {
    pub hwnd: u32,
    grip: i32,
}
#[derive(Clone, Copy)]
struct Geometry {
    x: i32,
    y: i32,
    height: i32,
    arrow: i32,
    thumb: i32,
    start: i32,
    max: i32,
    page: i32,
    line: i32,
}
impl ChildWindow {
    fn list_scroll_geometry(&self) -> Option<Geometry> {
        if self.w < 32 || self.h < 32 {
            return None;
        }
        let (content, page, line, y, height) = match self.class {
            ControlClass::ListView if self.style & 0x2000 == 0 => {
                let header = self.list_header_height();
                let content = if self.list_icon_view() {
                    (0..self.list_items.len())
                        .map(|i| {
                            self.list_item_position(i)
                                .1
                                .saturating_add(self.list_spacing.1)
                        })
                        .max()
                        .unwrap_or(header)
                        .saturating_sub(header)
                } else {
                    (self.list_items.len() as i64 * i64::from(self.list_row_height()))
                        .min(i64::from(i32::MAX)) as i32
                };
                (
                    content,
                    self.h - header,
                    self.list_row_height(),
                    self.y + header,
                    self.h - header,
                )
            }
            ControlClass::ListBox if self.style & 0x0020_0000 != 0 => {
                let page = ((self.h - 2) / self.choice_row_height.max(1)).max(1);
                (
                    self.list_items.len().min(i32::MAX as usize) as i32,
                    page,
                    1,
                    self.y + 1,
                    self.h - 2,
                )
            }
            _ => return None,
        };
        if content <= page || height < 32 || page <= 0 {
            return None;
        }
        let arrow = 16;
        let track = height - 2 * arrow;
        let thumb = ((i64::from(track) * i64::from(page) / i64::from(content)) as i32)
            .max(8)
            .min(track);
        let max = content - page;
        let start = arrow
            + (i64::from(self.list_scroll_y.clamp(0, max)) * i64::from(track - thumb)
                / i64::from(max)) as i32;
        Some(Geometry {
            x: self.x + self.w - 16,
            y,
            height,
            arrow,
            thumb,
            start,
            max,
            page,
            line,
        })
    }
    pub(super) fn list_scrollbar_width(&self) -> i32 {
        if self.list_scroll_geometry().is_some() {
            16
        } else {
            0
        }
    }
    pub(crate) fn render_list_scrollbar(&self, surf: &mut Surface<'_>, offset: (i32, i32)) {
        let Some(mut g) = self.list_scroll_geometry() else {
            return;
        };
        g.x = g.x.saturating_add(offset.0);
        g.y = g.y.saturating_add(offset.1);
        surf.fill_rect(g.x, g.y, 16, g.height, Self::SHADOW);
        for (offset, height) in [
            (0, g.arrow),
            (g.height - g.arrow, g.arrow),
            (g.start, g.thumb),
        ] {
            surf.fill_rect(g.x, g.y + offset, 16, height, Self::FACE);
            draw_edge(
                surf,
                g.x,
                g.y + offset,
                16,
                height,
                Self::LIGHT,
                Self::SHADOW,
            );
        }
        for (offset, sign) in [(g.arrow / 2, -1), (g.height - g.arrow / 2 - 1, 1)] {
            for row in 0..3 {
                for col in -row..=row {
                    surf.put_pixel(g.x + 8 + col, g.y + offset + sign * row, Self::TEXT);
                }
            }
        }
    }
}
impl Controls {
    pub(super) fn list_scroll_down(&mut self, hwnd: u32, x: i32, y: i32) -> bool {
        let Some(child) = self.get(hwnd).filter(|c| c.enabled) else {
            return false;
        };
        let origin = self.parent_origin(child.parent);
        let Some(g) = child.list_scroll_geometry() else {
            return false;
        };
        if !(g.x..g.x + 16).contains(&(x - origin.0))
            || !(g.y..g.y + g.height).contains(&(y - origin.1))
        {
            return false;
        }
        let at = y - origin.1 - g.y;
        let pos = child.list_scroll_y;
        let delta = if at < g.arrow {
            -g.line
        } else if at >= g.height - g.arrow {
            g.line
        } else if at < g.start {
            -g.page
        } else if at >= g.start + g.thumb {
            g.page
        } else {
            0
        };
        self.get_mut(hwnd).unwrap().list_scroll_y = pos.saturating_add(delta).clamp(0, g.max);
        self.focus = hwnd;
        self.capture = hwnd;
        self.last_list_click = None;
        self.list_scroll_drag = Some(ScrollDrag {
            hwnd,
            grip: if delta == 0 { at - g.start } else { -1 },
        });
        true
    }
    pub(super) fn move_list_scroll(&mut self, y: i32) -> Option<ControlAction> {
        let drag = self.list_scroll_drag?;
        let child = self.get(drag.hwnd)?;
        let origin = self.parent_origin(child.parent);
        if let Some(g) = child.list_scroll_geometry() {
            let travel = g.height - 2 * g.arrow - g.thumb;
            if drag.grip >= 0 && travel > 0 {
                let at = y
                    .saturating_sub(origin.1)
                    .saturating_sub(g.y)
                    .saturating_sub(g.arrow)
                    .saturating_sub(drag.grip)
                    .clamp(0, travel);
                self.get_mut(drag.hwnd)?.list_scroll_y =
                    (i64::from(at) * i64::from(g.max) / i64::from(travel)) as i32;
            }
        }
        Some(ControlAction::Consumed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn list(class: ControlClass, style: u32) -> (Controls, u32) {
        let mut controls = Controls::default();
        let hwnd = controls.create(
            1,
            class,
            7,
            String::new(),
            0x50000000 | style,
            10,
            20,
            120,
            100,
        );
        controls.get_mut(hwnd).unwrap().list_items =
            (0..80).map(|i| (format!("File {i}"), 0)).collect();
        (controls, hwnd)
    }
    #[test]
    fn file_lists_scroll_without_selecting_or_activating_rows() {
        for (class, style) in [
            (ControlClass::ListView, 4),
            (ControlClass::ListBox, 0x00200000),
        ] {
            let (mut controls, hwnd) = list(class, style);
            let g = controls.get(hwnd).unwrap().list_scroll_geometry().unwrap();
            assert!(matches!(
                controls.pointer_down(g.x + 8, g.y + g.height - 4),
                Some(ControlAction::Consumed)
            ));
            assert_eq!(controls.get(hwnd).unwrap().list_scroll_y, g.line);
            assert!(matches!(
                controls.pointer_up(g.x + 8, g.y + g.height - 4),
                Some(ControlAction::Consumed)
            ));
            assert_eq!(controls.get(hwnd).unwrap().list_selected, None);
            let g = controls.get(hwnd).unwrap().list_scroll_geometry().unwrap();
            controls.pointer_down(g.x + 8, g.y + g.start + 2);
            let gdi = crate::gdi::GdiState::default();
            controls.pointer_move_with_fonts(g.x + 100, g.y + g.height + 100, &gdi);
            controls.pointer_up(g.x + 100, g.y + g.height + 100);
            assert_eq!(controls.get(hwnd).unwrap().list_scroll_y, g.max);
            assert_eq!(controls.get(hwnd).unwrap().list_selected, None);
            assert_eq!(
                controls.get(hwnd).unwrap().list_item_at_point(119, 10),
                None
            );
            let g = controls.get(hwnd).unwrap().list_scroll_geometry().unwrap();
            controls.pointer_down(g.x + 8, g.y + g.arrow + 1);
            controls.pointer_up(g.x + 8, g.y + g.arrow + 1);
            assert_eq!(controls.get(hwnd).unwrap().list_scroll_y, g.max - g.page);
        }
    }
    #[test]
    fn scrollbars_follow_overflow_style_and_drop_transient_capture() {
        let (mut controls, hwnd) = list(ControlClass::ListView, 4);
        let g = controls.get(hwnd).unwrap().list_scroll_geometry().unwrap();
        controls.pointer_down(g.x + 8, g.y + g.start + 1);
        assert!(controls.list_scroll_drag.is_some());
        assert!(controls.snapshot_copy().list_scroll_drag.is_none());
        controls.cancel_capture();
        assert!(controls.list_scroll_drag.is_none());
        controls.get_mut(hwnd).unwrap().style |= 0x2000;
        assert_eq!(controls.get(hwnd).unwrap().list_scrollbar_width(), 0);
        controls.get_mut(hwnd).unwrap().style &= !0x2000;
        controls.get_mut(hwnd).unwrap().list_items.truncate(1);
        assert_eq!(controls.get(hwnd).unwrap().list_scrollbar_width(), 0);
        let (controls, hwnd) = list(ControlClass::ListBox, 0);
        assert_eq!(controls.get(hwnd).unwrap().list_scrollbar_width(), 0);
    }
}
