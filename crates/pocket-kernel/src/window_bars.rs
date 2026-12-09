//! Presentation-only native menu bars share the shell popup/input service.
//! Synthetic bar IDs are never HWNDs and never intercept a guest WndProc.
use crate::{shell_menu, InputEvent, KernelState};
impl KernelState {
    pub(crate) fn sync_window_bars(&mut self) -> Result<(), String> {
        let stale: Vec<_> = self
            .window_aux
            .classic
            .menu_bars
            .iter()
            .filter_map(|(&w, &b)| {
                (!self.window_aux.classic.enabled
                    || !self.window_rects.contains_key(&w)
                    || !self.window_menus.contains_key(&w))
                .then_some((w, b))
            })
            .collect();
        for (w, b) in stale {
            self.window_aux.classic.menu_bars.remove(&w);
            self.gdi.shell_menus.remove_bar(b);
        }
        if self.window_aux.classic.enabled {
            let mut menus: Vec<_> = self
                .window_menus
                .iter()
                .filter_map(|(&h, &m)| {
                    (m != 0
                        && self.controls.get(h).is_none()
                        && self.controls.panel(h).is_none()
                        && self.window_rects.contains_key(&h))
                    .then_some((h, m))
                })
                .collect();
            menus.sort_unstable();
            if menus.len() > 4096 {
                return Err("native menu-bar quota exceeded".into());
            }
            for (owner, menu) in menus {
                let bar = if let Some(&b) = self.window_aux.classic.menu_bars.get(&owner) {
                    b
                } else {
                    let b = (0xfffc0000..0xfffd0000)
                        .find(|b| {
                            !self.gdi.shell_menus.bars.contains_key(b)
                                && !self.window_rects.contains_key(b)
                        })
                        .ok_or("native menu-bar handles exhausted")?;
                    self.window_aux.classic.menu_bars.insert(owner, b);
                    b
                };
                let Some(r) = self.native_window_screen_rect(owner) else {
                    continue;
                };
                let metrics = self.window_metrics(owner);
                let x = r.0.saturating_add(metrics.border);
                let y =
                    r.1.saturating_add(metrics.border)
                        .saturating_add(metrics.caption);
                let bounds = [
                    x,
                    y,
                    r.0.saturating_add(r.2)
                        .saturating_sub(metrics.border)
                        .max(x),
                    y.saturating_add(metrics.menu),
                ];
                self.gdi.shell_menus.bars.insert(
                    bar,
                    shell_menu::Bar {
                        owner,
                        menu,
                        sip: false,
                        background: crate::framebuffer::colorref_to_rgb565(
                            crate::gdi_frame::system_color(15),
                        ),
                        bounds: Some(bounds),
                        close_button: false,
                    },
                );
            }
        }
        let positions: Vec<_> = self
            .gdi
            .shell_menus
            .bars
            .iter()
            .filter_map(|(&h, b)| {
                b.bounds?;
                let c = self.controls.get(h)?;
                let r = self.controls.screen_rect(h)?;
                let mut owner = c.parent;
                for _ in 0..64 {
                    if let Some(c) = self.controls.get(owner) {
                        owner = c.parent;
                    } else if self
                        .window_styles
                        .get(&owner)
                        .is_some_and(|s| s.0 & 0x40000000 != 0)
                    {
                        owner = self.window_parents.get(&owner).copied().unwrap_or(owner);
                    } else {
                        break;
                    }
                }
                Some((
                    h,
                    owner,
                    [
                        r.0,
                        r.1,
                        r.0.saturating_add(c.w.max(0)),
                        r.1.saturating_add(c.h.max(0)),
                    ],
                ))
            })
            .collect();
        for (h, owner, r) in positions {
            let bar = self.gdi.shell_menus.bars.get_mut(&h).unwrap();
            bar.bounds = Some(r);
            bar.owner = owner;
        }
        Ok(())
    }
    pub(crate) fn shell_bar_control_layer(
        &self,
        handle: u32,
    ) -> Option<&crate::controls::ChildWindow> {
        if self.window_aux.classic.enabled {
            return None;
        }
        self.gdi.shell_menus.bars.get(&handle)?.bounds?;
        self.controls.get(handle)
    }

    pub(crate) fn shell_bar_covered_by_dialog(&self, handle: u32, bar: &shell_menu::Bar) -> bool {
        let Some([left, top, right, bottom]) = bar.bounds else {
            return false;
        };
        let covers = |dialog| {
            self.window_tree_visible(dialog, |_| false)
                && self
                    .native_window_screen_rect(dialog)
                    .is_some_and(|(x, y, w, h)| {
                        x <= left
                            && y <= top
                            && x.saturating_add(w) >= right
                            && y.saturating_add(h) >= bottom
                    })
        };
        if let Some(control) = self.shell_bar_control_layer(handle) {
            // The control compositor draws frame children before dialog panels.
            return self
                .controls
                .panel_handles()
                .rev()
                .take_while(|&dialog| dialog != control.parent)
                .any(covers);
        }
        let dialog = self.active_window;
        if dialog == bar.owner
            || !self
                .window_styles
                .get(&dialog)
                .is_some_and(|&(style, _)| style & 0xc000_0000 == 0x8000_0000)
        {
            return false;
        }
        // A popup dialog stacks above its owner and the owner's child bars.
        // Screen-relative shell strips have separate layout.
        self.controls.panel(dialog).is_some() && covers(dialog)
    }

    pub(crate) fn shell_bar_foreground(&self, handle: u32) -> bool {
        let Some(bar) = self.gdi.shell_menus.bars.get(&handle) else {
            return false;
        };
        if self.shell_bar_covered_by_dialog(handle, bar) {
            return false;
        }
        // A visible owner does not make its hidden command bar interactive.
        if (self.controls.get(handle).is_some()
            || self.window_styles.contains_key(&handle)
            || self.window_visibility.contains_key(&handle))
            && !self.window_tree_visible(handle, |_| false)
        {
            return false;
        }
        let mut h = if self.active_window != 0 {
            self.active_window
        } else {
            0xdead0001
        };
        for _ in 0..64 {
            if h == bar.owner {
                return self.window_tree_visible(h, |_| false);
            }
            let p = self.window_parents.get(&h).copied().unwrap_or(0);
            if p == 0 || p == h {
                break;
            }
            h = p;
        }
        false
    }
    pub fn shell_bar_for_input(&self, ev: InputEvent) -> Option<u32> {
        if let Some(h) = self.gdi.shell_menus.close_capture {
            return self
                .gdi
                .shell_menus
                .bars
                .get(&h)
                .filter(|b| b.close_button && self.shell_bar_foreground(h))
                .map(|_| h);
        }
        if let Some(h) = self
            .presentation_menu_handle()
            .filter(|h| *h != shell_menu::TRACKING_HANDLE)
        {
            return Some(h);
        }
        let point = match ev {
            InputEvent::PointerDown { x, y }
            | InputEvent::PointerUp { x, y }
            | InputEvent::PointerMove { x, y } => Some((i32::from(x), i32::from(y))),
            _ => None,
        };
        if let Some((x, y)) = point {
            let accepts_point = |h| {
                self.shell_bar_control_layer(h).is_none() || self.controls.hit_test(x, y) == Some(h)
            };
            if let Some(h) = self
                .gdi
                .shell_menus
                .bars
                .keys()
                .copied()
                .filter(|&h| {
                    self.gdi.shell_menus.hits_bar(h, x, y)
                        && accepts_point(h)
                        && self.shell_bar_foreground(h)
                })
                .max()
            {
                return Some(h);
            }
            return self.active_shell_bar().filter(|&h| accepts_point(h));
        }
        self.active_shell_bar()
    }
}
