//! WinForms docks siblings in reverse collection order.
use super::Forms;

impl Forms {
    pub fn dock_controls(&mut self) {
        let Some(form) = self.main_form.and_then(|id| self.controls.get(&id)) else {
            return;
        };
        let children = form.children.clone();
        let (width, height) = self.canvas_size();
        let (right, mut bottom) = (width as i32, height as i32);
        let (mut x, mut y) = (0, 0);
        for &id in &children {
            let Some(menu) = self
                .controls
                .get_mut(&id)
                .filter(|c| c.kind.as_str() == "MainMenu")
            else {
                continue;
            };
            let h = 24.min(bottom);
            bottom -= h;
            menu.position = (0, bottom);
            menu.size = (right, h);
            let items = menu.children.clone();
            let n = items.len() as i64;
            for (i, key) in items.into_iter().enumerate() {
                if let Some(item) = self.controls.get_mut(&key) {
                    let edge = |i: usize| (i as i64 * i64::from(right) / n) as i32;
                    item.position = (edge(i), 0);
                    item.size = (edge(i + 1) - edge(i), h);
                }
            }
        }
        for id in children.into_iter().rev() {
            let Some(c) = self.controls.get_mut(&id) else {
                continue;
            };
            let (w, h) = (right - x, bottom - y);
            let origin = (x, y);
            c.size = match c.integer_properties.get("Dock") {
                Some(1) => {
                    let dy = c.size.1.clamp(0, h);
                    y += dy;
                    (w, dy)
                }
                Some(3) => {
                    let dx = c.size.0.clamp(0, w);
                    x += dx;
                    (dx, h)
                }
                Some(5) => (w, h),
                _ => continue,
            };
            c.position = origin;
        }
    }
    pub fn release_splitter(&mut self, x: i32, y: i32) -> bool {
        let Some((id, start_x, start_y)) = self.splitter.take() else {
            return false;
        };
        let Some(split) = self.controls.get(&id) else {
            return false;
        };
        let vertical = split.integer_properties.get("Dock") == Some(&3);
        let (dx, dy) = (x - start_x, y - start_y);
        let (width, height) = self.canvas_size();
        let Some(form) = self.main_form.and_then(|id| self.controls.get(&id)) else {
            return false;
        };
        let Some(&target) = form
            .children
            .iter()
            .skip_while(|&&child| child != id)
            .nth(1)
        else {
            return false;
        };
        let Some(c) = self.controls.get_mut(&target) else {
            return false;
        };
        if vertical {
            c.size.0 = c
                .size
                .0
                .saturating_add(dx)
                .clamp(36, (width as i32 - 40).max(36));
        } else {
            c.size.1 = c
                .size
                .1
                .saturating_add(dy)
                .clamp(36, (height as i32 - 64).max(36));
        }
        true
    }
}
