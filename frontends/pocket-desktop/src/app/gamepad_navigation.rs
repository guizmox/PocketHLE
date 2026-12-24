//! Focused gamepad presses after modal capture and binding handling.
use super::*;

impl PocketLauncher {
    pub(super) fn route_widget_press(&mut self, ctx: &egui::Context, control: &str) -> bool {
        if self.release_prompt_ready() {
            if control == "South" {
                if let Some(update) = self.release_update.take() {
                    ctx.open_url(egui::OpenUrl::new_tab(&update.url));
                }
            } else if control == "East" {
                self.release_update = None;
            }
            self.deck_library_actions.clear();
            self.deck_nav_repeat = None;
            return true;
        }
        if self.colors_startup_prompt.is_some() {
            self.deck_library_actions.push(control.to_owned());
            return true;
        }
        if self.screen == Screen::Library
            && self.library_tab == crate::deck_navigation::LibraryTab::Recordings
            && control == "East"
        {
            self.deck_library_actions.push(control.to_owned());
            return true;
        }
        if self.screen != Screen::Run {
            if control == "LeftThumb" {
                self.deck_library_actions.clear();
                self.deck_nav_repeat = None;
                self.controller_ui.press(control);
                ctx.request_repaint();
                return true;
            }
            if self.launch_executable_choices.is_some() {
                if control == "East" {
                    self.launch_executable_choices = None;
                } else {
                    self.controller_ui.press(control);
                }
                return true;
            }
            if self.game_id_popup.is_some() {
                if control == "East" {
                    self.game_id_popup = None;
                } else {
                    self.controller_ui.press(control);
                }
                return true;
            }
            if self.controller_ui.keyboard_open() {
                self.controller_ui.press(control);
                return true;
            }
            let catalogue = self.screen == Screen::Library
                && self.information_game.is_none()
                && self.rename_draft.is_none()
                && self.pending_import.is_none()
                && self.demo_import.is_none()
                && self.colors_startup_prompt.is_none()
                && !crate::controller_ui::toolbar_focused(ctx)
                && (!crate::controller_ui::menu_open(ctx) || self.game_menu.is_some());
            if self.game_menu.is_none() && control == "East" && self.controller_ui.back(ctx) {
                return true;
            }
            if !catalogue && control != "East" {
                self.controller_ui.press(control);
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
            self.deck_menu_press.get_or_insert((device, Instant::now()));
            return true;
        }
        if control == "Select" {
            self.deck_view_press = Some((device, Instant::now()));
            return true;
        }
        false
    }

    pub(super) fn route_library_press(&mut self, ctx: &egui::Context, control: &str) -> bool {
        if control == "East" && self.screen != Screen::Run {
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
            if control == "East" {
                self.information_game = None;
            }
            return true;
        }
        if self.screen == Screen::About && control == "East" {
            self.close_about();
            return true;
        }
        if self.screen != Screen::Run && control == "East" {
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
            && self.pending_import.is_none()
            && self.demo_import.is_none()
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
                "South" | "North" => self.deck_library_actions.push(control.to_owned()),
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
