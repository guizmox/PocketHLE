//! Main panels, transient notices and repaint scheduling for a completed frame.
use super::*;

impl PocketLauncher {
    fn controller_hint(&mut self, ctx: &egui::Context) -> Option<&'static str> {
        use crate::controller_ui::{menu_open, toolbar_focused};
        use crate::deck_navigation::LibraryTab;
        let hint = if self.controller_ui.keyboard_open() {
            "D-pad / left stick: navigate   {South}: select   {East}: symbols   {North}: cancel"
        } else if self.game_menu.is_some() || menu_open(ctx) {
            "D-pad / left stick ↑↓: navigate   {South}: select   {North}: back"
        } else if let Some(dialog) = &self.file_dialog {
            dialog.controller_hint()
        } else if self.imports.demo().is_some() {
            "↑↓: choose   {South}: select   {North}: keep launcher"
        } else if self.remove_game.is_some() {
            crate::remove_game::DELETE_HINT
        } else if self.release_prompt_ready() {
            "{South}: download   {North}: later"
        } else if self.imports.pending().is_some() {
            "↑↓: choose   {South}: select   {North}: cancel import"
        } else if self.library_busy && !self.dialog_open() {
            return None;
        } else if self.imports.setup_active() {
            "↑↓: navigate   {South}: select   {North}: keep current settings"
        } else if self.shader_library.inspector.recording_menu_open() {
            "↑↓: choose   {South}: select   {North}: resume game"
        } else if self.screen == Screen::Run
            && toolbar_focused(ctx)
            && self.shader_library.tuner.is_some()
        {
            "{South}: open   {North}: return to sliders   Left/right trigger: toolbar"
        } else if self.screen == Screen::Run
            && self.shader_library.tuner.is_some()
            && self.file_dialog.is_none()
        {
            if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                "D-pad / left stick ↑↓: navigate   ←→: adjust   {South}: select   {North}: cancel"
            } else {
                "D-pad / left stick ↑↓: navigate   ←→: adjust   {South}: select   {North}: cancel   Left/right trigger: toolbar"
            }
        } else if self.dialog_open()
            || self.library_busy
            || self.rename_draft.is_some()
            || self.information_game.is_some()
        {
            "D-pad / left stick: navigate   {South}: select   {North}: back"
        } else if self.screen == Screen::Run && self.grid.live() && self.stylus.editing() {
            if self
                .stylus
                .editor()
                .is_some_and(|editor| editor.waiting.is_some())
            {
                "Press an input to assign it   Escape: cancel"
            } else {
                "D-pad / left stick: move   {South}: select   {North}: resume   L1 + R1: grid size   L3 + R3: clear selection"
            }
        } else if self.screen == Screen::Run {
            return None;
        } else if self.screen == Screen::InputSettings && self.bindings_visual.quick_active() {
            self.bindings_visual.assignment_hint()
        } else if self.screen == Screen::Library
            && self.library_tab == LibraryTab::Recordings
            && self.recordings_gallery.modal_open()
        {
            self.recordings_gallery.controller_hint()
        } else if toolbar_focused(ctx) {
            if self.screen == Screen::Library {
                "{South}: open   {North}: return to content   Shoulders: tabs   Left/right trigger: toolbar"
            } else {
                "{South}: open   {North}: return to content   Left/right trigger: toolbar"
            }
        } else if self.screen == Screen::Library {
            if self.library_tab == LibraryTab::Recordings {
                self.recordings_gallery.controller_hint()
            } else if self.selected_game.is_none() {
                if self.library_query.is_empty() {
                    "{South}: import   {West}: search   Shoulders: tabs   Left/right trigger: toolbar"
                } else {
                    "{North}: clear search   {West}: search   Shoulders: tabs   Left/right trigger: toolbar"
                }
            } else if !self.library_query.is_empty() {
                "D-pad / left stick: navigate   {South}: play   {East}: game options   {West}: search   {North}: clear search   Shoulders: tabs   Left/right trigger: toolbar"
            } else {
                "D-pad / left stick: navigate   {South}: play   {East}: game options   {West}: search   {North}: back   Shoulders: tabs   Left/right trigger: toolbar"
            }
        } else if self.screen == Screen::InputSettings && self.input_controller {
            "D-pad / left stick: navigate   {South}: select   {North}: back   L3 + R3: assign   Left/right trigger: toolbar"
        } else {
            crate::toolbar_ui::NAV_HINT
        };
        Some(hint)
    }

    pub(super) fn ui_controller_hint(&mut self, ctx: &egui::Context) {
        if let Some(hint) = self.controller_hint(ctx) {
            crate::toolbar_ui::show_hint(ctx, hint);
        }
    }

    pub(super) fn ui_main_panels(&mut self, ctx: &egui::Context, console_only: bool) {
        if !console_only {
            egui::TopBottomPanel::top("top").show(ctx, |ui| {
                ui.add_enabled_ui(
                    self.information_game.is_none()
                        && self.rename_draft.is_none()
                        && !self.controller_ui.keyboard_open(),
                    |ui| crate::controller_ui::toolbar_scope(ui, |ui| self.ui_top_bar(ui)),
                );
            });
            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(self.status.lines().next().unwrap_or("")).small(),
                    )
                    .truncate(true),
                )
                .on_hover_text(&self.status);
            });
        }
        self.ui_main_panel(ctx, console_only);
        self.ui_overlays(ctx, console_only);
    }

    fn ui_main_panel(&mut self, ctx: &egui::Context, console_only: bool) {
        let central = egui::CentralPanel::default();
        let central = if console_only {
            central.frame(egui::Frame::none().fill(Color32::BLACK))
        } else if self.screen == Screen::Run {
            central.frame(egui::Frame::none())
        } else {
            central
        };
        central.show(ctx, |ui| {
            if self.controller_ui.keyboard_open() {
                ui.set_enabled(false);
            }
            if self.library_busy && self.screen != Screen::About {
                ui.spinner();
                ui.label(&self.status);
                return;
            }
            // The recording controls and deadline apply in game-only fullscreen too.
            if self.screen == Screen::Run && self.shader_library.inspector.recording_bar(ui) {
                self.release_all_keys();
                self.shader_library.return_from_highlight = false;
                self.screen = Screen::Shaders;
                return;
            }
            if console_only && self.shader_library.tuner.is_none() {
                self.ui_game_only(ui, true);
                return;
            }
            match self.screen {
                Screen::About => self.ui_about(ui),
                Screen::Library => {
                    ui.add_enabled_ui(
                        self.information_game.is_none() && self.rename_draft.is_none(),
                        |ui| {
                            crate::controller_ui::page_scope(ui, "library", |ui| {
                                self.ui_library(ui)
                            })
                        },
                    );
                }
                Screen::Settings
                | Screen::GizmondoOptions
                | Screen::PocketPcOptions
                | Screen::InputSettings => {
                    let page = match self.screen {
                        Screen::GizmondoOptions | Screen::PocketPcOptions => "platforms",
                        Screen::InputSettings => "input_settings",
                        _ => "emulator_settings",
                    };
                    crate::controller_ui::page_scope(ui, page, |ui| self.ui_settings(ui));
                }
                Screen::ActSync => {
                    crate::controller_ui::page_scope(ui, "active_sync", |ui| {
                        self.ui_active_sync(ui)
                    });
                }
                Screen::Shaders => {
                    crate::controller_ui::page_scope(ui, "shaders", |ui| {
                        ScrollArea::vertical().show(ui, |ui| {
                            self.ui_shaders(ui);
                            crate::controller_ui::scroll_focus(ui);
                        });
                    });
                }
                Screen::GameSettings if self.stylus.editing() => {
                    ui.heading("PocketPC/WinMobile controls");
                    self.ui_stylus_editor(ui.ctx());
                }
                Screen::GameSettings if self.grid.preview() => {
                    if let Some((_, draft, _)) = self.game_settings_draft.as_ref() {
                        let grid = draft.pocketpc_stylus_grid.clone();
                        self.ui_grid_preview(ui.ctx(), &grid);
                    } else {
                        self.grid.show_preview(false);
                    }
                }
                Screen::GameSettings => {
                    crate::controller_ui::page_scope(ui, "game_settings_page", |ui| {
                        ScrollArea::vertical().show(ui, |ui| {
                            self.ui_game_settings(ui);
                            crate::controller_ui::scroll_focus(ui);
                        });
                    });
                }
                Screen::Run => self.ui_run(ui),
            }
        });
    }

    fn ui_overlays(&mut self, ctx: &egui::Context, console_only: bool) {
        if self.screen == Screen::Library {
            self.ui_game_information(ctx);
        }
        if let Some(label) =
            frame_policy::visible_notice(&mut self.control_notice, true, Instant::now())
        {
            show_notice(
                ctx,
                "control_notice",
                egui::Align2::RIGHT_TOP,
                Vec2::new(-12.0, 12.0),
                label,
            );
        }
        if let Some(message) = self
            .notifications
            .gps_banner(self.screen == Screen::Run, Instant::now())
        {
            show_notice(
                ctx,
                "gps_refresh_notice",
                egui::Align2::CENTER_TOP,
                Vec2::new(0.0, 16.0),
                message,
            );
        }
        if !console_only && !self.library_busy {
            self.ui_demo_import(ctx);
            self.ui_rename_game(ctx);
        }
        if self.game_menu_parent.is_some()
            && self.screen != Screen::GameSettings
            && self.information_game.is_none()
            && self.rename_draft.is_none()
        {
            self.game_menu_parent = None;
        }
        if self.screen != Screen::Run
            || self.shader_library.tuner.is_some()
            || self.shader_library.inspector.recording_menu_open()
            || (self.grid.live() && self.stylus.editing())
        {
            self.controller_ui.show(ctx);
        }
    }

    pub(super) fn schedule_repaint(&mut self, ctx: &egui::Context) {
        // Image arrival wakes the native event loop. Keep a bounded fallback
        // for hover/controller processing when a game stops publishing images.
        let repaint = frame_policy::repaint(self.screen == Screen::Run, self.frame_rx.is_some());
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("pockethle.frame_driven_ui"),
                repaint.frame_driven,
            );
        });
        ctx.request_repaint_after(repaint.fallback);
        if self.center_tap.borrow().active() {
            ctx.request_repaint_after(Duration::from_millis(
                pocket_library::center_tap::DURATION_MS,
            ));
        }
    }
}

fn show_notice(ctx: &egui::Context, id: &str, anchor: egui::Align2, offset: Vec2, text: &str) {
    egui::Area::new(egui::Id::new(id))
        .anchor(anchor, offset)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(text);
            });
        });
}
