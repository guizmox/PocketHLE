//! Per-frame input, viewport transitions and asynchronous results.
use super::*;

impl PocketLauncher {
    pub(super) fn update_frame_input(&mut self, ctx: &egui::Context) {
        self.shader_library.inspector.poll_export(ctx);
        if self.screen != Screen::Run {
            self.shader_library.inspector.cancel_recording();
        }
        // A late preview reply must not keep an override alive after navigation.
        if self.screen != Screen::Shaders {
            self.shader_library.inspector.cancel_pending();
        }
        let released = self
            .center_tap
            .borrow_mut()
            .release_due(self.input_gesture_clock.elapsed().as_millis() as u64);
        if let Some((x, y)) = released {
            self.dispatch_input(InputEvent::PointerUp { x, y });
        }
        let commands = std::mem::take(&mut *self.pending_binding_commands.borrow_mut());
        for command in commands {
            if matches!(
                command,
                pocket_library::keybindings::STYLUS_CLICK_COMMAND
                    | pocket_library::keybindings::STYLUS_RELEASE_COMMAND
            ) && !ctx.input(|i| i.viewport().focused.unwrap_or(true))
            {
                self.stylus.cancel_click();
                continue;
            }
            match command {
                pocket_library::keybindings::STYLUS_CLICK_COMMAND => self.stylus_button(true),
                pocket_library::keybindings::STYLUS_RELEASE_COMMAND => self.stylus_button(false),
                pocket_library::keybindings::SAVE_SNAPSHOT_COMMAND => self.save_game_snapshot(),
                pocket_library::keybindings::TOGGLE_SHADER_COMMAND => self.toggle_shader(),
                pocket_library::keybindings::LOAD_SNAPSHOT_COMMAND => self.restore_game_snapshot(),
                pocket_library::keybindings::ROTATION_COMMAND => self.cycle_rotation(ctx),
                pocket_library::keybindings::SCREENSHOT_COMMAND
                    if self.presentation.frame().is_some() =>
                {
                    self.capture_screenshot()
                }
                _ => {}
            }
        }
        self.handle_host_keys(ctx);
        if self.screen == Screen::InputSettings {
            self.bindings_visual
                .keyboard_shortcut(ctx, self.input_controller);
        }
        // Input-editor keystrokes are visual tests; the assistant and open popups retain events.
        if self.screen == Screen::InputSettings
            && !self.bindings_visual.quick_active()
            && !ctx.memory(|memory| memory.any_popup_open())
        {
            retain_navigation_events(ctx);
        }

        if self.screen == Screen::Run && ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
            let edges = self
                .input_gestures
                .tick(self.input_gesture_clock.elapsed().as_millis() as u64);
            self.send_gesture_edges(edges);
            if self.input_gestures.active() {
                ctx.request_repaint_after(Duration::from_millis(10));
            }
        }
    }

    pub(super) fn prepare_viewport(&mut self, ctx: &egui::Context) {
        // Observe the launcher before input/events can start a game. Freeze this
        // state throughout the session, including a queued game-to-game launch.
        let observed = LibraryViewport::capture(ctx);
        if self.screen == Screen::Library
            && self.running_game.is_none()
            && self.library_restore_pending.is_none()
        {
            self.library_viewport = observed;
        } else if self.library_viewport.size.is_none() {
            self.library_viewport.size = observed.size;
            self.library_viewport.position = observed.position;
        }
        // Apply startup mode after native restoration, then size a normal window
        // using a fixed physical target capped to the actual monitor, never a game.
        if let Some(fullscreen) = self.startup_window {
            let target = LibraryViewport {
                fullscreen,
                maximized: false,
                size: None,
                position: None,
            };
            if target.restore(ctx) {
                if fullscreen {
                    self.startup_window = None;
                } else {
                    let geometry = ctx.input(|input| {
                        let viewport = input.viewport();
                        let monitor = viewport.monitor_size?;
                        let borders = viewport
                            .inner_rect
                            .zip(viewport.outer_rect)
                            .map_or(Vec2::ZERO, |(inner, outer)| outer.size() - inner.size());
                        crate::launch_args::startup_window_size(
                            [monitor.x, monitor.y],
                            [borders.x, borders.y],
                            input.pixels_per_point,
                        )
                    });
                    if let Some(size) = geometry {
                        let size = Vec2::from(size);
                        let minimum = Vec2::new(640.0, 420.0) / ctx.pixels_per_point();
                        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(
                            minimum.min(size),
                        ));
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                        self.fullscreen_window_size = Some(size);
                        self.library_viewport = LibraryViewport {
                            size: Some(size),
                            ..target
                        };
                        self.startup_window = None;
                    } else {
                        ctx.request_repaint_after(Duration::from_millis(16));
                    }
                }
            }
        }
    }

    pub(super) fn poll_reconstruction(&mut self, ctx: &egui::Context) {
        if let Some(renderer) = self.reconstruction.as_ref() {
            let mut state = renderer.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(message) = state.external.take_notice() {
                // A failed preview can leave the previous shader active. Its
                // sliders cannot edit that program or save the rejected preset.
                if self
                    .shader_library
                    .tuner
                    .as_ref()
                    .is_some_and(|t| !t.is_material())
                    && self
                        .shader_library
                        .draft
                        .as_ref()
                        .is_some_and(|d| !state.external.selected(&d.shader))
                {
                    self.shader_library.tuner = None;
                    self.screen = Screen::Shaders;
                }
                self.control_notice = Some((message, Instant::now() + Duration::from_secs(5)));
            }
            if state.needs_session_cleanup() {
                let renderer = renderer.clone();
                ctx.layer_painter(egui::LayerId::background())
                    .add(egui::PaintCallback {
                        rect: ctx.screen_rect(),
                        callback: std::sync::Arc::new(eframe::egui_glow::CallbackFn::new(
                            move |_, painter| {
                                renderer
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .collect_session_resources(painter.gl());
                            },
                        )),
                    });
            }
        }
    }

    pub(super) fn update_recording(&mut self) {
        if self.screen != Screen::Run || self.presentation.frame().is_none() {
            let mut r = self.recording.lock().unwrap_or_else(|e| e.into_inner());
            if r.active() {
                r.stop();
                if let Some(tx) = &self.input_tx {
                    let _ = tx.send(InputCommand::RecordAudio(None));
                }
            }
        }
        let video_result = {
            self.recording
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .poll()
        };
        if let Some(result) = video_result {
            self.status = match result {
                Ok(paths) => format!(
                    "Video saved: {} ({} segment(s))",
                    paths[0].display(),
                    paths.len()
                ),
                Err(e) => format!("Video recording failed: {e}"),
            };
        }
    }

    pub(super) fn update_controller_holds(&mut self, ctx: &egui::Context) {
        if self.screen == Screen::Run {
            if let Some((_, pressed_at)) = self.pad.view_press() {
                if crate::deck_navigation::menu_action(pressed_at.elapsed(), false)
                    == Some(crate::deck_navigation::MenuAction::ReturnToLibrary)
                {
                    self.pad.take_view();
                    self.return_to_library(ctx);
                }
            }
            let mut toggle_right_recording = false;
            if let Some((_, pressed_at)) = self.pad.menu_press() {
                if crate::deck_navigation::right_fn_action(pressed_at.elapsed(), false)
                    == Some(crate::deck_navigation::RightFnAction::ToggleRecording)
                {
                    self.pad.take_menu();
                    toggle_right_recording = true;
                }
            }
            if toggle_right_recording {
                self.toggle_recording();
            }
        }
        if self.screen != Screen::Library
            || ctx.input(|i| {
                i.pointer.any_pressed() || i.any_touches() || !i.viewport().focused.unwrap_or(true)
            })
            || self.startup.colors_open()
            || self.startup.shell_open()
            || self.library_busy
            || self.rename_draft.is_some()
            || self.remove_game.is_some()
            || self.imports.demo().is_some()
            || self.imports.pending().is_some()
        {
            self.deck_nav_repeat = None;
        } else if let Some((control, next)) = self.deck_nav_repeat.as_mut() {
            if Instant::now() >= *next {
                self.deck_library_actions.push(control.clone());
                *next = Instant::now() + Duration::from_millis(120);
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    pub(super) fn update_screenshot(&mut self) {
        if let Some(result) = self
            .screenshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .completed
            .take()
        {
            self.status = match result {
                Ok(path) => format!("Screenshot saved: {}", path.display()),
                Err(e) => format!("Screenshot failed: {e}"),
            };
        }
        // A game can finish or leave the Run screen before the paint callback.
        if self.screen != Screen::Run || self.presentation.frame().is_none() {
            let mut capture = self.screenshot.lock().unwrap_or_else(|e| e.into_inner());
            if capture.pending.take().is_some() {
                capture.busy = false;
                self.status = "Screenshot cancelled: game screen is unavailable.".into();
            }
        }
    }

    pub(super) fn update_viewport(&mut self, ctx: &egui::Context) -> bool {
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if fullscreen != self.display_fullscreen {
            self.display_fullscreen = fullscreen;
            if !fullscreen
                && self.library_restore_pending.is_none()
                && self.startup_window.is_none()
            {
                let size = self
                    .fullscreen_window_size
                    .take()
                    .or(self.library_viewport.size)
                    .unwrap_or(Vec2::new(1280.0, 800.0));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
            if let Some(frame) = self.presentation.frame().cloned() {
                self.refresh_frame_texture(ctx, &frame);
            }
        }
        if let Some(saved) = self.library_restore_pending {
            if saved.restore(ctx) {
                self.library_restore_pending = None;
            }
        }
        fullscreen && self.screen == Screen::Run
    }
}

// Native keys test the input diagram. Controller navigation injects virtual
// keys without a physical key code, which must still reach focused widgets.
fn retain_navigation_events(ctx: &egui::Context) {
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Key {
                    physical_key: Some(_),
                    ..
                } | egui::Event::Text(_)
            )
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller_ui::{self, Navigation};

    #[test]
    fn input_tabs_navigate_and_activate_without_assigning_the_button() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut editor = crate::bindings_visual::Editor::default();
        let mut controller = false;
        for (control, expected) in [
            ("", false),
            ("DPadDown", false),
            ("South", true),
            ("LeftStickUp", true),
            ("South", false),
        ] {
            if !control.is_empty() {
                assert!(!editor.capture_navigation(&mut nav, controller, 0, control, true));
                nav.press(control);
                assert!(!editor.capture_navigation(&mut nav, controller, 0, control, false));
                nav.release(control);
            }
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: Some(egui::Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            nav.prepare_input(&ctx, &mut raw, true);
            let _ = ctx.run(raw, |ctx| {
                retain_navigation_events(ctx);
                controller_ui::begin_frame(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    controller_ui::page_scope(ui, "input_settings", |ui| {
                        ui.horizontal(|ui| {
                            controller_ui::selectable_value(ui, &mut controller, false, "Keyboard");
                            controller_ui::selectable_value(
                                ui,
                                &mut controller,
                                true,
                                "Controller",
                            );
                        });
                    });
                });
                nav.show(ctx);
            });
            assert_eq!(controller, expected, "{control}");
            assert!(!editor.quick_active());
        }
    }
}
