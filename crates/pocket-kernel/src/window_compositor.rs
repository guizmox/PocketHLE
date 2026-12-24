//! Classic CE uses the same backing surfaces and controls, composed onto the
//! presentation copy. Borrowed GDI pixels and bounded, clipped work buffers keep
//! overlays out of guest memory and avoid a screen copy for every child window.
use crate::{
    gdi::{Bitmap, Surface},
    KernelState,
};
use std::{
    collections::HashSet,
    hash::{Hash, Hasher},
};
const MAX_PIXELS: usize = 16 * 1024 * 1024;
fn intersection(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}
fn bounds(r: (i32, i32, i32, i32)) -> [i32; 4] {
    [
        r.0,
        r.1,
        r.0.saturating_add(r.2.max(0)),
        r.1.saturating_add(r.3.max(0)),
    ]
}
pub(crate) struct HashWriter<'a, H>(pub &'a mut H);
impl<H: Hasher> std::io::Write for HashWriter<'_, H> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.write(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl KernelState {
    pub(crate) fn classic_visual_stamp(&self) -> Result<u64, String> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.active_window.hash(&mut h);
        self.window_aux.classic.z_order.hash(&mut h);
        self.window_aux.classic.pressed.hash(&mut h);
        self.window_aux.classic.system_menu.hash(&mut h);
        for frame in &self.window_destroy_frames {
            frame.windows.hash(&mut h);
        }
        for value in [
            &self.window_rects as &dyn ErasedStamp,
            &self.window_styles,
            &self.window_visibility,
            &self.window_titles,
            &self.window_menus,
            &self.menu_items,
            &self.window_extra,
            &self.gdi.shell_menus,
        ] {
            value.stamp(&mut h)?;
        }
        for (&handle, bar) in &self.gdi.shell_menus.bars {
            (handle, bar.bounds, bar.close_button).hash(&mut h);
        }
        self.gdi.shell_menus.close_capture.hash(&mut h);
        self.gdi.shell_menus.command_bar_adornments.hash(&mut h);
        self.controls.visual_stamp(&mut h)?;
        for (&hwnd, &dc) in self
            .window_dcs
            .iter()
            .chain(self.window_aux.classic.window_dcs.iter())
        {
            hwnd.hash(&mut h);
            if let Some(b) = self
                .gdi
                .dc(dc)
                .and_then(|d| d.selected_bitmap)
                .and_then(|b| self.gdi.bitmap(b))
            {
                (b.width, b.height, b.paint_generation).hash(&mut h);
            }
        }
        for (&id, list) in &self.gdi.image_lists {
            (
                id,
                list.width,
                list.height,
                list.background,
                list.images.len(),
                list.revision,
            )
                .hash(&mut h);
        }
        self.gdi.icons.len().hash(&mut h);
        self.gdi.installed_fonts.len().hash(&mut h);
        Ok(h.finish())
    }
    pub fn window_icon(&self, hwnd: u32) -> Option<&crate::imaging::Image> {
        let class = self.window_classes.get(&hwnd).map(|s| s.to_lowercase());
        [
            self.window_extra.get(&(hwnd, -1300)).copied().unwrap_or(0),
            self.window_extra.get(&(hwnd, -1301)).copied().unwrap_or(0),
            class
                .as_ref()
                .and_then(|s| self.gdi.class_values.get(&(s.clone(), -14)))
                .copied()
                .unwrap_or(0),
        ]
        .into_iter()
        .find_map(|h| self.gdi.icons.get(&h))
    }
    pub(crate) fn render_classic_windows(&self, s: &mut Surface<'_>) -> Result<(), String> {
        let (w, h) = s.dimensions();
        let clip = [0, 0, w as i32, h as i32];
        // A work-area HWND can leave its navigation title outside its own
        // bounds. Render that shared strip on the presentation copy before
        // native frames; real windows/popups still cover it in normal z-order.
        if self.pocket_pc_taskbar_visible() && !self.window_rects.is_empty() {
            let owner = if self.active_window == 0 {
                0xdead0001
            } else {
                self.active_window
            };
            let title = self.window_titles.get(&owner).map_or("", String::as_str);
            let dialog = self
                .controls
                .panel(owner)
                .filter(|p| p.visible && p.uses_navigation_bar());
            self.gdi.shell_menus.render_taskbar(s, title, dialog);
        }
        let mut roots: Vec<_> = self
            .window_rects
            .keys()
            .copied()
            .filter(|h| {
                self.controls.get(*h).is_none()
                    && self.controls.panel(*h).is_none()
                    && self
                        .window_styles
                        .get(h)
                        .is_none_or(|s| s.0 & 0x40000000 == 0)
            })
            .collect();
        roots.sort_by_key(|h| {
            self.window_aux
                .classic
                .z_order
                .iter()
                .position(|v| v == h)
                .map_or((false, *h as usize), |i| (true, i))
        });
        let mut budget = MAX_PIXELS;
        let mut visited = HashSet::new();
        for hwnd in roots {
            render_node(self, hwnd, s, (0, 0), clip, &mut budget, &mut visited, 0)?;
        }
        for hwnd in self
            .controls
            .panel_handles()
            .filter(|&h| self.embedded_dialog_parent(h).is_none())
        {
            render_node(self, hwnd, s, (0, 0), clip, &mut budget, &mut visited, 0)?;
        }
        // A combo's list is a popup. Drawing it inside render_node clips it
        // to the collapsed header (and to enclosing toolbars/rebars). Reuse
        // the row renderer on the presentation copy after ordinary windows.
        self.controls.render_choice_popups(s, &self.gdi);
        if let Some(hwnd) = self.window_aux.classic.system_menu {
            if let Some(r) = self.native_window_screen_rect(hwnd) {
                crate::windowing::draw_system_menu(
                    s,
                    r,
                    self.window_styles.get(&hwnd).map_or(0, |s| s.0),
                    self.window_metrics(hwnd),
                    &crate::gdi::Font::new(-13),
                );
            }
        }
        if let Some(modal) = &self.modal {
            modal.render(s);
        }
        Ok(())
    }
}
trait ErasedStamp {
    fn stamp(&self, h: &mut std::collections::hash_map::DefaultHasher) -> Result<(), String>;
}
impl<T: serde::Serialize> ErasedStamp for T {
    fn stamp(&self, h: &mut std::collections::hash_map::DefaultHasher) -> Result<(), String> {
        pocket_snapshot::write_value(HashWriter(h), self)
            .map_err(|e| format!("Cannot serialize window presentation metadata: {e}"))
    }
}
#[allow(clippy::too_many_arguments)]
fn render_node(
    k: &KernelState,
    hwnd: u32,
    target: &mut Surface<'_>,
    target_origin: (i32, i32),
    clip: [i32; 4],
    budget: &mut usize,
    visited: &mut HashSet<u32>,
    depth: usize,
) -> Result<(), String> {
    if depth >= 64 || !visited.insert(hwnd) || !k.window_tree_visible(hwnd, |_| false) {
        return Ok(());
    }
    // SHCreateMenuBar owns a screen-relative popup root. Bound command bars
    // instead paint in their owning window's client coordinates below.
    if depth == 0
        && k.gdi
            .shell_menus
            .bars
            .get(&hwnd)
            .is_some_and(|bar| bar.bounds.is_none())
    {
        if k.active_shell_bar() == Some(hwnd) {
            k.gdi
                .shell_menus
                .render_bar(hwnd, target, &k.gdi, &k.menu_items);
        }
        return Ok(());
    }
    let rect = k
        .controls
        .screen_rect(hwnd)
        .or_else(|| k.native_window_screen_rect(hwnd));
    let Some(rect) = rect else {
        return Ok(());
    };
    let visible = intersection(bounds(rect), clip);
    if visible[0] >= visible[2] || visible[1] >= visible[3] {
        return Ok(());
    }
    let (w, h) = (
        (visible[2] - visible[0]) as u32,
        (visible[3] - visible[1]) as u32,
    );
    let count = w as usize * h as usize;
    if count > *budget {
        return Err("Classic window composition exceeded its scratch limit".into());
    }
    *budget -= count;
    let mut buffer = Bitmap::new(1, 1);
    buffer
        .pixels
        .try_reserve_exact(count * 2)
        .map_err(|_| "Cannot allocate classic window composition buffer")?;
    buffer.pixels.resize(count * 2, 0);
    buffer.width = w;
    buffer.height = h;
    let (tw, _) = target.dimensions();
    for row in 0..h as usize {
        let src = ((visible[1] - target_origin.1) as usize + row) * tw as usize * 2
            + (visible[0] - target_origin.0) as usize * 2;
        buffer.pixels[row * w as usize * 2..(row + 1) * w as usize * 2]
            .copy_from_slice(&target.pixels()[src..src + w as usize * 2]);
    }
    let mut surface = Surface::Bitmap(&mut buffer);
    let local = (
        rect.0.saturating_sub(visible[0]),
        rect.1.saturating_sub(visible[1]),
        rect.2,
        rect.3,
    );
    let client = paint_window(k, hwnd, &mut surface, rect, local, visible);
    paint_overlays(k, hwnd, &mut surface, rect, local, visible);
    for child in ordered_children(k, hwnd) {
        render_node(
            k,
            child,
            &mut surface,
            (visible[0], visible[1]),
            intersection(visible, client),
            budget,
            visited,
            depth + 1,
        )?;
    }
    paint_caret(k, hwnd, &mut surface, visible, client);
    if let Some(region) = k.window_aux.regions.get(&hwnd) {
        use crate::window_aux::clipped_region;
        for [left, top, right, bottom] in clipped_region(region, (rect.0, rect.1), visible) {
            let bytes = (right - left) as usize * 2;
            for y in top..bottom {
                let dst = ((y - target_origin.1) as usize * tw as usize
                    + (left - target_origin.0) as usize)
                    * 2;
                let src =
                    ((y - visible[1]) as usize * w as usize + (left - visible[0]) as usize) * 2;
                target.pixels_mut()[dst..dst + bytes]
                    .copy_from_slice(&buffer.pixels[src..src + bytes]);
            }
        }
    } else {
        target.blit_window_clipped(
            visible[0] - target_origin.0,
            visible[1] - target_origin.1,
            &buffer,
            w,
            h,
        );
    }
    *budget += count;
    Ok(())
}

type WindowRect = (i32, i32, i32, i32);

fn paint_window(
    k: &KernelState,
    hwnd: u32,
    surface: &mut Surface<'_>,
    rect: WindowRect,
    local: WindowRect,
    visible: [i32; 4],
) -> [i32; 4] {
    if let Some(c) = k.controls.get(hwnd) {
        let mut c = c.clone();
        c.x = local.0;
        c.y = local.1;
        c.render_with_images(surface, hwnd == k.controls.focus, Some(&k.gdi));
        bounds(rect)
    } else if let Some(p) = k.controls.panel(hwnd) {
        let mut p = p.clone();
        p.x = local.0;
        p.y = local.1;
        p.render(surface);
        let origin = k.window_client_origin(hwnd).unwrap_or((rect.0, rect.1));
        [
            origin.0,
            origin.1,
            rect.0.saturating_add(rect.2),
            rect.1.saturating_add(rect.3),
        ]
    } else {
        let metrics = k.window_metrics(hwnd);
        let style = k.window_styles.get(&hwnd).map_or(0, |s| s.0);
        let mut font = crate::gdi::Font::new(-13);
        crate::text::bind_resource(&k.gdi.installed_fonts, &mut font);
        crate::windowing::draw_window_frame(
            surface,
            local,
            style,
            metrics,
            crate::windowing::FrameContent {
                title: k.window_titles.get(&hwnd).map_or("", String::as_str),
                active: k.active_window == hwnd,
                pressed: k
                    .window_aux
                    .classic
                    .pressed
                    .filter(|p| p.0 == hwnd)
                    .map(|p| p.1),
                face: Some(&font),
                icon: k.window_icon(hwnd),
            },
        );
        let i = metrics.insets();
        let origin = (rect.0.saturating_add(i[0]), rect.1.saturating_add(i[1]));
        let size = metrics.client_size(rect.2, rect.3);
        if let Some(b) = k
            .window_dcs
            .get(&hwnd)
            .and_then(|d| k.gdi.dc(*d))
            .and_then(|d| d.selected_bitmap)
            .and_then(|b| k.gdi.bitmap(b))
        {
            surface.blit_window_clipped(
                origin.0.saturating_sub(visible[0]),
                origin.1.saturating_sub(visible[1]),
                b,
                size.0 as u32,
                size.1 as u32,
            );
        }
        if let Some(b) = k
            .window_aux
            .classic
            .window_dcs
            .get(&hwnd)
            .and_then(|d| k.gdi.dc(*d))
            .and_then(|d| d.selected_bitmap)
            .and_then(|b| k.gdi.bitmap(b))
        {
            surface.blit_window_clipped(
                local.0,
                local.1,
                b,
                rect.2.max(0) as u32,
                rect.3.max(0) as u32,
            );
        }
        [
            origin.0,
            origin.1,
            origin.0.saturating_add(size.0),
            origin.1.saturating_add(size.1),
        ]
    }
}

fn paint_overlays(
    k: &KernelState,
    hwnd: u32,
    surface: &mut Surface<'_>,
    rect: WindowRect,
    local: WindowRect,
    visible: [i32; 4],
) {
    if let Some(control) = k.controls.get(hwnd) {
        if let Some(b) = k
            .window_dcs
            .get(&hwnd)
            .and_then(|d| k.gdi.dc(*d))
            .and_then(|d| d.selected_bitmap)
            .and_then(|b| k.gdi.bitmap(b))
        {
            surface.blit_window_clipped(
                local.0,
                local.1,
                b,
                rect.2.max(0) as u32,
                rect.3.max(0) as u32,
            );
        }
        // The native DC contains client pixels. List scrollbars use the
        // control's non-client bounds and remain visible over that bitmap.
        control.render_list_scrollbar(
            surface,
            (
                local.0.saturating_sub(control.x),
                local.1.saturating_sub(control.y),
            ),
        );
    }
    k.controls
        .render_list_marquee(surface, hwnd, (local.0, local.1));
    if k.gdi
        .shell_menus
        .bars
        .get(&hwnd)
        .is_some_and(|b| b.bounds.is_some())
    {
        k.gdi.shell_menus.render_bar_in(
            hwnd,
            surface,
            &k.gdi,
            &k.menu_items,
            (visible[0], visible[1]),
        );
    }
    if let Some(&bar) = k.window_aux.classic.menu_bars.get(&hwnd) {
        k.gdi.shell_menus.render_bar_in(
            bar,
            surface,
            &k.gdi,
            &k.menu_items,
            (visible[0], visible[1]),
        );
    }
}

fn ordered_children(k: &KernelState, hwnd: u32) -> Vec<u32> {
    let mut children = k.controls.children_of(hwnd);
    children.extend(k.window_parents.iter().filter_map(|(&h, &p)| {
        (p == hwnd
            && k.window_styles
                .get(&h)
                .is_some_and(|s| s.0 & 0x40000000 != 0))
        .then_some(h)
    }));
    children.sort_unstable();
    children.dedup();
    children.sort_by_key(|h| {
        k.controls.get(*h).map_or(1, |c| {
            if c.choice_open {
                2
            } else if c.is_group_box() {
                0
            } else {
                1
            }
        })
    });
    children
}

fn paint_caret(
    k: &KernelState,
    hwnd: u32,
    surface: &mut Surface<'_>,
    visible: [i32; 4],
    client: [i32; 4],
) {
    if let Some(c) = k.native_caret().filter(|c| {
        c.hwnd == hwnd && c.shown(std::time::Instant::now(), k.window_aux.carets.blink_ms)
    }) {
        if let Some(o) = k.window_client_origin(hwnd) {
            let clip = intersection(visible, client);
            c.render(
                surface,
                (
                    o.0.saturating_sub(visible[0]),
                    o.1.saturating_sub(visible[1]),
                ),
                [
                    clip[0].saturating_sub(visible[0]),
                    clip[1].saturating_sub(visible[1]),
                    clip[2].saturating_sub(visible[0]),
                    clip[3].saturating_sub(visible[1]),
                ],
            );
        }
    }
}
