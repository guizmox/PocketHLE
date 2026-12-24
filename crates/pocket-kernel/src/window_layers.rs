//! Prepare guest painting before compositing. Never invoke guest code from presentation.
use super::*;

type Layer = (u32, u32, i32, i32, gdi::Bitmap, Option<(u32, u32)>);

fn queue_paint(messages: &mut VecDeque<(u32, u32, u32, u32)>, hwnd: u32) {
    if !messages.iter().any(|m| m.0 == hwnd && m.1 == 0xf) {
        messages.push_back((hwnd, 0xf, 0, 0));
    }
}

// A full queue must not acknowledge the change. Retry on the next frame.
fn queue_changed_paint<T: PartialEq>(
    stamps: &mut HashMap<u32, T>,
    messages: &mut VecDeque<(u32, u32, u32, u32)>,
    hwnd: u32,
    stamp: T,
) {
    if messages.len() < 256 && stamps.get(&hwnd) != Some(&stamp) {
        stamps.insert(hwnd, stamp);
        queue_paint(messages, hwnd);
    }
}

fn layer_order(
    hwnd: u32,
    styles: &HashMap<u32, (u32, u32)>,
    parents: &HashMap<u32, u32>,
    stack: &[u32],
) -> (bool, (bool, usize), u32) {
    let mut root = hwnd;
    for _ in 0..64 {
        if !styles
            .get(&root)
            .is_some_and(|(style, _)| style & 0x4000_0000 != 0)
        {
            break;
        }
        let Some(&parent) = parents.get(&root) else {
            break;
        };
        root = parent;
    }
    let topmost = styles.get(&root).is_some_and(|s| s.1 & 8 != 0);
    let position = stack
        .iter()
        .position(|&hwnd| hwnd == root)
        .map_or((false, root as usize), |index| (true, index));
    (topmost, position, hwnd)
}

impl KernelState {
    pub(super) fn composite_window_layers(&mut self, present_windows: bool) {
        self.refresh_control_visibility();
        // A hidden browser can retain controls and cached native window
        // surfaces after the shell returns to its own renderer. Replay
        // backings on a completed native paint or to compose a visible
        // overlay. Mere retention must not cover a newer video or GLES frame.
        if !present_windows
            && !self.controls.has_visible_content()
            && self.modal.is_none()
            && self.active_shell_bar().is_none()
            && !self.pocket_pc_taskbar_visible()
            && (!self.shell_keyboard.visible || self.shell_keyboard.sip)
        {
            return;
        }
        // Measure before notification stamps/item rectangles, not only before
        // the final render: native list painting must use the same row height.
        self.controls.update_choice_fonts(&self.gdi);
        self.queue_control_paints();
        self.queue_owner_paints();
        self.controls
            .layout_choice_popups(self.framebuffer.height as i32);
        if self.window_aux.classic.enabled {
            if present_windows {
                self.publish_classic_paint();
            }
            return;
        }
        self.compose_layers(present_windows);
    }

    fn paint_ancestors_visible(&self, mut ancestor: u32) -> bool {
        for _ in 0..64 {
            if ancestor == 0 {
                break;
            }
            if self.window_visibility.get(&ancestor) == Some(&false)
                || self.controls.is_visible(ancestor) == Some(false)
            {
                return false;
            }
            let next = self.window_parents.get(&ancestor).copied().unwrap_or(0);
            if next == ancestor {
                return false;
            }
            ancestor = next;
        }
        true
    }

    // Queue guest paint notifications in list-before-color order.
    fn queue_control_paints(&mut self) {
        use std::hash::{Hash, Hasher};
        let lists = self.controls.visible_list_views().map(|c| (c, true));
        let colors = self.controls.visible_color_controls().map(|c| (c, false));
        for (c, is_list) in lists.chain(colors) {
            let proc = self.window_procs.get(&c.parent).copied().unwrap_or(0);
            if proc == 0 {
                continue;
            }
            if !self.paint_ancestors_visible(c.parent) {
                continue;
            }
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            if is_list {
                (
                    proc,
                    c.x,
                    c.y,
                    c.w,
                    c.h,
                    c.style,
                    c.font,
                    c.list_selected,
                    c.list_scroll_y,
                    c.list_spacing,
                )
                    .hash(&mut hash);
                (
                    c.list_background,
                    c.list_text_color,
                    self.controls.focus == c.hwnd,
                )
                    .hash(&mut hash);
                c.list_items.hash(&mut hash);
                c.list_images.hash(&mut hash);
                c.list_image_lists.hash(&mut hash);
                c.list_positions.hash(&mut hash);
                c.list_selection.hash(&mut hash);
                c.list_states.hash(&mut hash);
            } else {
                (
                    proc, c.x, c.y, c.w, c.h, c.style, c.font, c.image, c.enabled, c.checked,
                    c.pressed,
                )
                    .hash(&mut hash);
                c.text.hash(&mut hash);
            }
            queue_changed_paint(
                &mut self.gdi.list_paint_stamps,
                &mut self.posted_messages,
                c.hwnd,
                hash.finish(),
            );
        }
    }

    fn queue_owner_paints(&mut self) {
        for c in self.controls.owner_draw_controls() {
            if !self.paint_ancestors_visible(c.parent) {
                continue;
            }
            let state = (
                c.pressed,
                c.enabled,
                self.controls.focus == c.hwnd,
                c.w,
                c.h,
            );
            queue_changed_paint(
                &mut self.gdi.owner_draw_states,
                &mut self.posted_messages,
                c.hwnd,
                state,
            );
        }
    }

    fn publish_classic_paint(&mut self) {
        let mut changed = false;
        for (&hwnd, &dc) in self
            .window_dcs
            .iter()
            .chain(self.window_aux.classic.window_dcs.iter())
        {
            if !self.window_tree_visible(hwnd, |_| false) {
                continue;
            }
            if let Some(b) = self
                .gdi
                .dc(dc)
                .and_then(|d| d.selected_bitmap)
                .and_then(|b| self.gdi.bitmap_mut(b))
            {
                changed |= b.paint_generation != b.published_generation;
                b.published_generation = b.paint_generation;
            }
        }
        if changed {
            self.framebuffer.mark_dirty();
        }
    }

    fn layer_origin(&self, controls: &controls::Controls, hwnd: u32) -> Option<(u32, i32, i32)> {
        let (mut current, mut x, mut y, mut owner, mut visible) = (hwnd, 0i32, 0i32, 0u32, true);
        for _ in 0..64 {
            if self.window_visibility.get(&current) == Some(&false) {
                visible = false;
                break;
            }
            // Match window_client_origin: a real panel takes precedence
            // over the implicit canvas alias and owns its backing layer.
            if let Some(panel) = controls.panel(current) {
                visible &= panel.visible;
                let (ox, oy) = panel.client_origin();
                x = x.saturating_add(ox);
                y = y.saturating_add(oy);
                owner = current;
                break;
            }
            if current == 0
                || current == 0xdead0000
                || (current == 0xdead0001 && !self.window_rects.contains_key(&current))
            {
                break;
            }
            let child = controls.get(current);
            if child.is_some_and(|c| !c.visible) {
                visible = false;
                break;
            }
            if let Some(rect) = self.window_rects.get(&current) {
                x = x.saturating_add(rect.0);
                y = y.saturating_add(rect.1);
            } else if let Some(child) = child {
                x = x.saturating_add(child.x);
                y = y.saturating_add(child.y);
            }
            // Dialog-template controls live in Controls; unlike windows
            // created through CreateWindowEx, they may have no entry in
            // window_parents. Their backing pixels still use client coords.
            let Some(parent) = self
                .window_parents
                .get(&current)
                .copied()
                .or_else(|| child.map(|c| c.parent))
            else {
                break;
            };
            if parent == current {
                visible = false;
                break;
            }
            current = parent;
        }
        visible.then_some((owner, x, y))
    }

    fn collect_layers(
        &self,
        controls: &controls::Controls,
        present_windows: bool,
    ) -> (Vec<Layer>, bool) {
        let mut layers = Vec::new();
        let mut native_paint_changed = false;
        for (&hwnd, &dc) in &self.window_dcs {
            // The fullscreen primary surface owns this window's pixels.
            // Other windows can still composite their GDI content.
            if self.directdraw_owns_window_pixels(hwnd) {
                continue;
            }
            if !present_windows
                && controls.direct_surface_hwnd != 0
                && hwnd == controls.direct_surface_hwnd
            {
                continue;
            }
            let Some(meta) = self.gdi.dc(dc) else {
                continue;
            };
            let Some(bitmap) = meta.selected_bitmap.and_then(|h| self.gdi.bitmap(h)) else {
                continue;
            };
            if let Some((owner, x, y)) = self.layer_origin(controls, hwnd) {
                native_paint_changed |= bitmap.paint_generation != bitmap.published_generation;
                let clip = controls
                    .get(hwnd)
                    .map(|c| {
                        (
                            c.w.max(0) as u32,
                            (if c.class == controls::ControlClass::ComboBox {
                                c.choice_closed_height()
                            } else {
                                c.h.max(0)
                            }) as u32,
                        )
                    })
                    .or_else(|| {
                        // A native child may keep a larger backing bitmap after a
                        // resize. Never replay pixels outside its current window.
                        controls
                            .panel(hwnd)
                            .is_none()
                            .then(|| self.window_rects.get(&hwnd))
                            .flatten()
                            .map(|r| (r.2.max(0) as u32, r.3.max(0) as u32))
                    });
                layers.push((hwnd, owner, x, y, bitmap.clone(), clip));
            }
        }
        (layers, native_paint_changed)
    }

    fn compose_layers(&mut self, present_windows: bool) {
        let frame_counter = self.framebuffer.frame_counter;
        let controls = self.controls.clone();
        let modal = self.modal.clone();
        let shell_bar = self.active_shell_bar();
        // No synthetic application title strip precedes the first native
        // window. Layout queries still reserve the normal work area at startup.
        let taskbar = self.pocket_pc_taskbar_visible()
            && (!self.window_rects.is_empty() || self.controls.has_visible_content());
        let title_owner = if self.active_window == 0 {
            0xdead0001
        } else {
            self.active_window
        };
        let taskbar_title = self
            .window_titles
            .get(&title_owner)
            .map(String::as_str)
            .unwrap_or("");
        let navigation_dialog = controls
            .panel(self.active_window)
            .filter(|panel| panel.visible && panel.uses_navigation_bar());
        let (mut layers, native_paint_changed) = self.collect_layers(&controls, present_windows);
        // EndPaint validates the paint transaction; it is not a request to
        // replay an unchanged cached background over an EGL/DirectDraw frame.
        if present_windows && !native_paint_changed {
            return;
        }
        if !present_windows
            && layers.is_empty()
            && !controls.has_visible_content()
            && modal.is_none()
            && shell_bar.is_none()
            && !taskbar
            && !(self.shell_keyboard.visible && !self.shell_keyboard.sip)
        {
            return;
        }
        // A completed but unchanged paint is not a framebuffer write. Acquire
        // CPU pixels only after that decision, or merely polling EndPaint
        // would materialize and invalidate an otherwise valid shared GPU image.
        let layered_bar = shell_bar.filter(|&h| self.shell_bar_control_layer(h).is_some());
        let frame = match self.framebuffer.cpu_mut() {
            Ok(frame) => frame,
            Err(error) => {
                log::error!("CPU compositor could not access GPU pixels: {error}");
                return;
            }
        };
        let mut surf = gdi::Surface::Screen(frame);
        // Keep each root and its child backings together in USER z-order.
        // HWND allocation order cannot track later activation or placement.
        let stack = &self.window_aux.classic.z_order;
        layers.sort_by_cached_key(|layer| {
            layer_order(layer.0, &self.window_styles, &self.window_parents, stack)
        });
        controls.render_composited_with_images(&mut surf, &self.gdi, |owner, surface| {
            for (hwnd, parent, x, y, bm, clip) in &layers {
                if *hwnd == owner
                    || (*parent == owner
                        && controls.get(*hwnd).is_none()
                        && controls.panel(*hwnd).is_none())
                {
                    let (w, h) = clip.unwrap_or((bm.width, bm.height));
                    surface.blit_window_clipped(*x, *y, bm, w, h);
                }
            }
            if layered_bar == Some(owner) {
                self.gdi
                    .shell_menus
                    .render_bar(owner, surface, &self.gdi, &self.menu_items);
            }
        });
        if let Some(handle) = shell_bar.filter(|h| Some(*h) != layered_bar) {
            self.gdi
                .shell_menus
                .render_bar(handle, &mut surf, &self.gdi, &self.menu_items);
        }
        if taskbar {
            self.gdi
                .shell_menus
                .render_taskbar(&mut surf, taskbar_title, navigation_dialog);
        }
        if !self.shell_keyboard.sip {
            self.shell_keyboard.render(&mut surf);
        }
        // The modal goes last: it is a separate top-level window and
        // has to cover whatever the application and its children drew.
        if let Some(modal) = modal {
            modal.render(&mut surf);
        }
        // Polling/compositing overlays must not manufacture another guest frame.
        // Explicit native GDI completion, however, presents window backing pixels
        // that were painted off-screen and never advanced the screen's counter.
        self.framebuffer.frame_counter = frame_counter;
        if present_windows && native_paint_changed {
            self.publish_layers(&layers);
        }
    }

    fn publish_layers(&mut self, layers: &[Layer]) {
        for (hwnd, ..) in layers {
            let bitmap = self
                .window_dcs
                .get(hwnd)
                .and_then(|dc| self.gdi.dc(*dc))
                .and_then(|dc| dc.selected_bitmap);
            if let Some(bitmap) = bitmap.and_then(|handle| self.gdi.bitmap_mut(handle)) {
                bitmap.published_generation = bitmap.paint_generation;
            }
        }
        self.framebuffer.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_state_only_change_invalidates_the_paint_stamp() {
        let mut kernel = crate::test_support::fresh_kernel();
        let parent = 0x1234;
        kernel.window_procs.insert(parent, 0x1000);
        let hwnd = kernel.controls.create(
            parent,
            crate::controls::ControlClass::ListView,
            1,
            String::new(),
            0x1000_0000,
            0,
            0,
            16,
            16,
        );
        kernel.queue_control_paints();
        assert_eq!(kernel.posted_messages.pop_front(), Some((hwnd, 0xf, 0, 0)));
        kernel.queue_control_paints();
        assert!(kernel.posted_messages.is_empty());
        kernel.controls.get_mut(hwnd).unwrap().list_states.push(1);
        kernel.queue_control_paints();
        assert_eq!(kernel.posted_messages.pop_front(), Some((hwnd, 0xf, 0, 0)));
    }

    #[test]
    fn full_queue_retries_changed_stamp_without_repainting_unchanged_controls() {
        let mut stamps = HashMap::from([(1, 7)]);
        let mut queue = VecDeque::from(vec![(2, 0, 0, 0); 256]);
        queue_changed_paint(&mut stamps, &mut queue, 1, 8);
        assert_eq!(stamps[&1], 7);
        queue.clear();
        queue_changed_paint(&mut stamps, &mut queue, 1, 8);
        assert_eq!(queue.pop_front(), Some((1, 0xf, 0, 0)));
        queue_changed_paint(&mut stamps, &mut queue, 1, 8);
        assert!(queue.is_empty());
    }
    #[test]
    fn paint_queue_coalesces_only_matching_window_and_message() {
        let mut queue = VecDeque::from([(1, 1, 0, 0), (2, 15, 0, 0)]);
        queue_paint(&mut queue, 1);
        queue_paint(&mut queue, 2);
        queue_paint(&mut queue, 1);
        assert_eq!(
            queue,
            VecDeque::from([(1, 1, 0, 0), (2, 15, 0, 0), (1, 15, 0, 0)])
        );
    }

    #[test]
    fn child_layer_inherits_topmost_and_stack_position_from_root() {
        let styles = HashMap::from([(1, (0, 8)), (2, (0x4000_0000, 0)), (3, (0x4000_0000, 0))]);
        let parents = HashMap::from([(3, 2), (2, 1)]);
        assert_eq!(
            layer_order(3, &styles, &parents, &[4, 1]),
            (true, (true, 1), 3)
        );
        assert_eq!(
            layer_order(7, &styles, &parents, &[]),
            (false, (false, 7), 7)
        );
    }

    #[test]
    fn cyclic_parent_chain_has_bounded_traversal() {
        let styles = HashMap::from([(2, (0x4000_0000, 0)), (3, (0x4000_0000, 0))]);
        let parents = HashMap::from([(3, 2), (2, 3)]);
        assert_eq!(
            layer_order(3, &styles, &parents, &[]),
            (false, (false, 3), 3)
        );
    }
}
