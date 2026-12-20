//! One metadata owner for explicit DestroyWindow and implicit GUI-thread exit.
//! Guest destroy messages are dispatched by winceapi before this final release.
use crate::{KernelError, KernelState};
impl KernelState {
    pub fn is_broadcast_window(&self, hwnd: u32) -> bool {
        const WS_CHILD: u32 = 0x4000_0000;
        self.window_procs.get(&hwnd).is_some_and(|&proc| proc != 0)
            && self
                .window_styles
                .get(&hwnd)
                .is_none_or(|style| style.0 & WS_CHILD == 0)
            && self
                .controls
                .get(hwnd)
                .is_none_or(|control| control.style & WS_CHILD == 0)
    }

    pub fn publish_broadcast_window(&self, hwnd: u32) {
        self.object_handles
            .set_broadcast_window(hwnd, self.is_broadcast_window(hwnd));
    }

    /// Client and non-client backing DCs belong to USER, not to the application.
    pub fn owned_window_dcs(&self) -> impl Iterator<Item = u32> + '_ {
        self.window_dcs
            .values()
            .chain(self.window_aux.classic.window_dcs.values())
            .copied()
    }

    pub(crate) fn reclaim_finished_windows(
        &mut self,
        finished: impl Fn(usize) -> bool,
    ) -> Result<(), KernelError> {
        let paint_handles: Vec<_> = self
            .paint_regions
            .iter()
            .filter(|((thread, _, _), _)| finished(*thread))
            .map(|(_, h)| *h)
            .collect();
        self.paint_regions
            .retain(|(thread, _, _), _| !finished(*thread));
        for h in paint_handles {
            self.gdi.delete(h);
        }
        let requests: Vec<_> = self
            .internet
            .notifications
            .iter()
            .filter(|(_, n)| {
                finished(n.thread) && n.pending != crate::internet::PendingNotification::None
            })
            .map(|(&h, _)| h)
            .collect();
        for h in requests {
            self.internet.close_with_files(&mut self.vfs, h);
        }
        let contexts: Vec<_> = self
            .input_contexts
            .iter()
            .filter_map(|(&h, &t)| finished(t).then_some(h))
            .collect();
        for h in contexts {
            self.input_contexts.remove(&h);
            self.controls.ime_open_contexts.remove(&h);
            self.controls.ime_compositions.remove(&h);
            self.window_input_contexts
                .retain(|_, context| *context != h);
        }
        self.controls.ime_compositions.retain(|&context, _| {
            !context
                .checked_sub(0x494d_0001)
                .filter(|_| context < 0x494e_0000)
                .is_some_and(|thread| finished(thread as usize))
        });
        let roots: Vec<_> = self
            .window_threads
            .iter()
            .filter_map(|(&h, &t)| finished(t).then_some(h))
            .collect();
        let retired = self.window_retirement_tree(&roots);
        self.retire_window_system_owners(&retired)?;
        let heap = &mut self.heap;
        self.gdi.list_paint_frames.retain(|f| {
            if finished(f.thread) {
                heap.free(f.scratch);
                false
            } else {
                true
            }
        });
        self.gdi.owner_draw_frames.retain(|f| {
            if finished(f.thread) {
                heap.free(f.scratch);
                false
            } else {
                true
            }
        });
        let mut dcs = Vec::new();
        self.gdi.control_color_frames.retain(|f| {
            if finished(f.thread) {
                dcs.push(f.dc);
                false
            } else {
                true
            }
        });
        for dc in dcs {
            self.gdi.delete(dc);
        }
        self.gdi.paint_erase_frames.retain(|f| !finished(f.thread));
        self.window_destroy_frames.retain(|f| !finished(f.thread));
        self.control_notify_frames.retain(|f| !finished(f.thread));
        self.gdi
            .paint_presentations
            .retain(|(t, _), _| !finished(*t));
        for h in retired.iter().rev() {
            self.discard_one_window_metadata(h);
        }
        if !retired.is_empty() {
            self.composite_controls();
            self.framebuffer.mark_dirty();
        }
        Ok(())
    }
    pub fn window_retirement_tree(&self, roots: &[u32]) -> Vec<u32> {
        // Reverse postorder keeps parents before descendants even when roots
        // already contain both. A visited set also bounds malformed cycles.
        let mut pending: Vec<_> = roots.iter().rev().map(|&h| (h, false)).collect();
        let mut seen = std::collections::HashSet::new();
        let mut retired = Vec::new();
        while let Some((owner, expanded)) = pending.pop() {
            if expanded {
                retired.push(owner);
                continue;
            }
            if !seen.insert(owner) {
                continue;
            }
            pending.push((owner, true));
            pending.extend(
                self.controls
                    .children_of(owner)
                    .into_iter()
                    .chain(self.window_parents.iter().filter_map(|(&child, &parent)| {
                        (parent == owner
                            && self
                                .window_styles
                                .get(&child)
                                .is_some_and(|s| s.0 & 0x40000000 != 0))
                        .then_some(child)
                    }))
                    .map(|h| (h, false)),
            );
        }
        retired.reverse();
        retired
    }
    pub fn retire_window_system_owners(&mut self, windows: &[u32]) -> Result<(), KernelError> {
        self.object_handles.with_clipboard(|clipboard, pid| {
            for &hwnd in windows {
                clipboard.release_window(pid, hwnd);
            }
        })?;
        if self
            .controls
            .file_dialog
            .as_ref()
            .is_some_and(|f| windows.contains(&f.hwnd))
        {
            let dialog = self.controls.file_dialog.take().unwrap();
            self.gdi.image_lists.remove(&dialog.image_list);
            self.active_window = dialog.previous_active;
            self.controls.focus = dialog.previous_focus;
        }

        if self
            .control_panel
            .as_ref()
            .is_some_and(|p| windows.contains(&p.hwnd))
        {
            let panel = self.control_panel.take().unwrap();
            self.active_window = panel.previous_active;
            self.controls.focus = panel.previous_focus;
        }
        for &hwnd in windows {
            if let Some(tracking) = self.gdi.shell_menus.tracking.as_mut() {
                if tracking.owner == hwnd {
                    tracking.result = Some(0);
                }
            }
            if self
                .gdi
                .image_drag
                .as_ref()
                .is_some_and(|drag| drag.window == hwnd)
                && self.gdi.end_image_drag()
            {
                self.framebuffer.mark_dirty();
            }
            self.window_aux.classic.discard(hwnd, &mut self.gdi);
            self.window_aux.discard_window(&mut self.heap, hwnd);
        }
        Ok(())
    }
    pub fn discard_one_window_metadata(&mut self, hwnd: &u32) {
        let paint_handles: Vec<_> = self
            .paint_regions
            .iter()
            .filter(|((_, owner, _), _)| owner == hwnd)
            .map(|(_, h)| *h)
            .collect();
        self.paint_regions.retain(|(_, owner, _), _| owner != hwnd);
        for h in paint_handles {
            self.gdi.delete(h);
        }
        self.property_sheets.discard_window(&mut self.heap, *hwnd);
        if self.console.view.as_ref().is_some_and(|v| v.hwnd == *hwnd) {
            self.release_console_window();
        }
        if self.controls.focus == *hwnd {
            self.controls.focus = 0;
        }
        if self.shell_keyboard.target == *hwnd {
            self.shell_keyboard.target = 0;
            self.shell_keyboard.visible = false;
            self.shell_keyboard.requested = false;
        }
        let directdraw = &mut self.framebuffer.directdraw;
        if directdraw
            .fullscreen_owner
            .is_some_and(|(_, owner)| owner == *hwnd)
        {
            directdraw.fullscreen_owner = None;
        }
        self.controls
            .pointer_capture
            .retain(|_, owner| owner != hwnd);
        self.discard_toolbar(*hwnd);
        self.controls.destroy(*hwnd);
        self.controls.destroy_children_of(*hwnd);
        self.timers.retain(|key, _| key.1 != *hwnd);
        self.posted_messages.retain(|msg| msg.0 != *hwnd);
        self.gdi.generated_window_paints.remove(hwnd);
        self.gdi.pending_window_updates.remove(hwnd);
        self.gdi
            .paint_presentations
            .retain(|(_, owner), _| owner != hwnd);
        self.window_rects.remove(hwnd);
        self.window_menus.remove(hwnd);
        self.notification_icons
            .retain(|(owner, _), _| owner != hwnd);
        self.gdi.pending_window_erases.remove(hwnd);
        self.gdi.owner_draw_states.remove(hwnd);
        self.gdi.list_paint_stamps.remove(hwnd);
        self.gdi.dialog_backgrounds.remove(hwnd);
        if self.pending_message.is_some_and(|m| m.0 == *hwnd) {
            self.pending_message = None;
        }
        if let Some(dc) = self.window_dcs.remove(hwnd) {
            let bitmap = self.gdi.dc(dc).and_then(|d| d.selected_bitmap);
            self.gdi.delete(dc);
            if let Some(bitmap) = bitmap {
                self.gdi.delete(bitmap);
            }
        }
        self.gdi.shell_menus.remove_bar(*hwnd);
        self.discard_shell_menu_bar(*hwnd);
        for bits in self.gdi.collect_deleted_bitmap_bits() {
            self.heap.free(bits);
        }
        self.shell_registration.remove(*hwnd);
        self.shell_registration.taskbar_notifications.remove(*hwnd);
        self.window_classes.remove(hwnd);
        self.window_titles.remove(hwnd);
        self.window_ids.remove(hwnd);
        self.scroll_info.retain(|(h, _), _| h != hwnd);
        if let Some(ptr) = self.window_extra.get(&(*hwnd, -1001)).copied() {
            self.heap.free(ptr);
        }
        self.window_extra.retain(|(h, _), _| h != hwnd);
        self.window_styles.remove(hwnd);
        self.window_threads.remove(hwnd);
        self.window_input_contexts.remove(hwnd);
        self.window_parents.remove(hwnd);
        self.window_visibility.remove(hwnd);
        self.object_handles.set_broadcast_window(*hwnd, false);
        if *hwnd == self.controls.direct_surface_hwnd {
            self.gx_minimize_pending = false;
        }
        self.window_procs.remove(hwnd);
        self.previous_window_adapters.remove(hwnd);
        for pointer in self.object_handles.remove_cedb_window(*hwnd) {
            self.heap.free(pointer);
        }
        self.window_userdata.remove(hwnd);
        if self.active_window == *hwnd {
            self.active_window = if self.window_aux.classic.enabled {
                self.window_aux
                    .classic
                    .z_order
                    .iter()
                    .rev()
                    .copied()
                    .find(|h| self.window_tree_visible(*h, |_| false))
                    .unwrap_or(0xdead0001)
            } else {
                0xdead0001
            };
        }
    }
    pub fn discard_toolbar(&mut self, hwnd: u32) {
        if let Some(toolbar) = self.gdi.shell_toolbars.remove(&hwnd) {
            for bitmap in toolbar.owned_bitmaps {
                self.gdi.delete(bitmap);
            }
        }
        let owned = self
            .window_extra
            .iter()
            .filter_map(|(&(h, key), &bitmap)| {
                (h == hwnd && (-69632..-65536).contains(&key)).then_some(bitmap)
            })
            .collect::<Vec<_>>();
        for bitmap in owned {
            self.gdi.delete(bitmap);
        }
    }
    pub fn destroy_owned_menu(&mut self, handle: u32) -> bool {
        let existed = self.menus.contains_key(&handle);
        let mut todo = vec![handle];
        let mut seen = std::collections::HashSet::new();
        while let Some(h) = todo.pop() {
            if !seen.insert(h) {
                continue;
            }
            if let Some(items) = self.menu_items.remove(&h) {
                todo.extend(items.into_iter().map(|i| i.submenu).filter(|h| *h != 0));
            }
            self.menus.remove(&h);
        }
        self.window_menus.retain(|_, v| !seen.contains(v));
        self.gdi
            .shell_menus
            .measurements
            .retain(|(h, _), _| !seen.contains(h));
        if let Some(t) = self.gdi.shell_menus.tracking.as_mut() {
            if t.drawing
                .paints
                .iter()
                .any(|p| seen.contains(&p.layout.menu))
            {
                t.result = Some(0);
            }
        }
        if self
            .gdi
            .shell_menus
            .active_popup()
            .is_some_and(|(h, _, _)| seen.contains(&h))
        {
            self.gdi.shell_menus.close();
        }
        self.framebuffer.mark_dirty();
        existed
    }
    fn discard_shell_menu_bar(&mut self, hwnd: u32) {
        use crate::window_aux::{
            SHELL_BAR_OWNED_DISPLAY as OWNED_DISPLAY, SHELL_BAR_OWNED_ROOT as OWNED_ROOT,
            SHELL_BAR_SOURCE_ROOT as SOURCE_ROOT,
        };
        // The projected toolbar borrows submenus from its source menu. Removing
        // that projection must never recursively delete a caller-owned submenu.
        if let Some(display) = self.window_extra.remove(&(hwnd, OWNED_DISPLAY)) {
            self.menu_items.remove(&display);
            self.menus.remove(&display);
        }
        if let Some(root) = self.window_extra.remove(&(hwnd, OWNED_ROOT)) {
            self.destroy_owned_menu(root);
        }
        self.window_extra.remove(&(hwnd, SOURCE_ROOT));
    }
}
