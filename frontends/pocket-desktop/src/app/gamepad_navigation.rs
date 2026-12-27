//! Focused gamepad presses after modal capture and binding handling.
use super::*;

impl PocketLauncher {
    pub(super) fn route_widget_press(&mut self, ctx: &egui::Context, control: &str) -> bool {
        if self.release_prompt_ready() {
            if control == "South" {
                if let Some(update) = self.release_update.take() {
                    ctx.open_url(egui::OpenUrl::new_tab(&update.url));
                }
            } else if control == "North" {
                self.release_update = None;
            }
            self.deck_library_actions.clear();
            self.deck_nav_repeat = None;
            return true;
        }
        if self.screen != Screen::Run {
            if self.game_menu.is_some() {
                return false;
            }
            if self.screen == Screen::Library
                && self.library_tab == crate::deck_navigation::LibraryTab::Recordings
                && self.recordings_gallery.modal_open()
            {
                self.deck_library_actions.push(control.to_owned());
                ctx.request_repaint();
                return true;
            }
            if control == "North" && crate::controller_ui::toolbar_focused(ctx) {
                return self.controller_ui.back(ctx);
            }
            let catalogue = self.screen == Screen::Library
                && self.information_game.is_none()
                && self.rename_draft.is_none()
                && self.imports.pending().is_none()
                && self.imports.demo().is_none();
            // The catalogue owns its tabs even when a toolbar button has focus.
            if catalogue && matches!(control, "LeftTrigger" | "RightTrigger") {
                return false;
            }
            if control == "North" {
                self.controller_ui.stop_repeat();
                if catalogue
                    && self.library_tab != crate::deck_navigation::LibraryTab::Recordings
                    && !self.library_query.is_empty()
                {
                    self.library_query.clear();
                    self.deck_scroll_selection = true;
                    ctx.request_repaint();
                    return true;
                }
                return false;
            }
            if !catalogue
                || crate::controller_ui::toolbar_focused(ctx)
                || crate::deck_navigation::toolbar_direction(control).is_some()
            {
                self.deck_nav_repeat = None;
                self.controller_ui.press(control);
                ctx.request_repaint();
                return true;
            }
        }
        false
    }

    pub(super) fn route_host_press(
        &mut self,
        ctx: &egui::Context,
        device: usize,
        control: &str,
    ) -> bool {
        let deck_reserved = (self.screen == Screen::Library
            && crate::deck_navigation::tab_direction(control).is_some())
            || matches!(control, "Select" | "LeftTrigger")
            || (self.screen == Screen::Run
                && (matches!(control, "Start" | "Mode")
                    || pocket_library::keybindings::steam_deck_guest_button(
                        control,
                        self.running_is_gizmondo,
                    )
                    .is_some()));
        if self.screen == Screen::Run
            && !deck_reserved
            && self.library.config().gamepad_toggles_fullscreen(control)
        {
            let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            self.set_fullscreen(ctx, !fullscreen);
            return true;
        }
        if self.screen == Screen::Run && control == "Start" {
            self.pad.press_menu(device);
            return true;
        }
        if control == "Select" {
            self.pad.press_view(device);
            return true;
        }
        false
    }

    pub(super) fn route_library_press(&mut self, ctx: &egui::Context, control: &str) -> bool {
        if control == "North" && self.screen != Screen::Run {
            if let Some(parent) = self.game_menu_parent.take() {
                self.config_draft = None;
                self.game_settings_draft = None;
                self.rename_draft = None;
                self.information_game = None;
                self.screen = Screen::Library;
                self.game_menu = Some(parent);
                self.game_menu_activate = false;
                self.deck_library_actions.clear();
                self.deck_nav_repeat = None;
                ctx.memory_mut(|m| m.open_popup(egui::Id::new("library_game_menu")));
                return true;
            }
        }
        if self.screen == Screen::Library && self.game_menu.is_some() {
            self.deck_library_actions.push(control.to_owned());
            if crate::deck_navigation::is_direction(control) {
                self.deck_nav_repeat = Some((
                    control.to_owned(),
                    Instant::now() + Duration::from_millis(350),
                ));
            }
            return true;
        }
        if self.screen == Screen::Library && self.information_game.is_some() {
            if control == "North" {
                self.information_game = None;
            }
            return true;
        }
        if self.screen == Screen::About && control == "North" {
            self.close_about();
            return true;
        }
        if self.screen != Screen::Run && control == "North" {
            self.config_draft = None;
            self.game_settings_draft = None;
            self.rename_draft = None;
            self.information_game = None;
            self.screen = if self.running_game.is_some() {
                Screen::Run
            } else {
                Screen::Library
            };
            self.deck_library_actions.clear();
            self.deck_nav_repeat = None;
            return true;
        }
        if self.screen == Screen::Library
            && !self.library_busy
            && self.rename_draft.is_none()
            && self.imports.pending().is_none()
            && self.imports.demo().is_none()
        {
            match control {
                control if crate::deck_navigation::tab_direction(control).is_some() => {
                    self.library_tab = self
                        .library_tab
                        .step(crate::deck_navigation::tab_direction(control).unwrap());
                    self.selected_game = None;
                    self.deck_scroll_selection = true;
                    self.deck_library_actions.clear();
                    self.deck_nav_repeat = None;
                }
                "South" | "East" | "West" => self.deck_library_actions.push(control.to_owned()),
                direction if crate::deck_navigation::is_direction(direction) => {
                    self.deck_library_actions.push(control.to_owned());
                    self.deck_nav_repeat = Some((
                        control.to_owned(),
                        Instant::now() + Duration::from_millis(350),
                    ));
                }
                _ => {}
            }
            return true;
        }
        false
    }
}
