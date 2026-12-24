//! Pointer capture, touch and stylus motion.
use super::*;
impl PocketLauncher {
    pub(super) fn release_pointer_buttons(&mut self) {
        if let Some((x, y)) = self.stylus.pointer_down_at.take() {
            self.send_input(InputEvent::PointerUp { x, y });
        }
        if let Some((x, y)) = self.stylus.right_pointer_down_at.take() {
            self.send_input(InputEvent::MouseMessage {
                message: 0x205,
                x,
                y,
                data: 0,
            });
        }
    }

    pub(super) fn handle_pointer(&mut self, ctx: &egui::Context, rect: &Rect, size: Vec2) {
        self.handle_pointer_clipped(ctx, rect, size, *rect);
    }

    pub(super) fn handle_pointer_clipped(
        &mut self,
        ctx: &egui::Context,
        rect: &Rect,
        size: Vec2,
        clip: Rect,
    ) {
        if self.grid.live && self.stylus.editor.is_some() {
            return;
        }
        let events = ctx.input(|input| input.events.clone());
        let focused = ctx.input(|input| input.viewport().focused.unwrap_or(true));
        let rotation = self.game_rotation;
        let strokes = crate::desktop_pointer::gestures(
            &events,
            &mut self.stylus.pointer_down_at,
            &mut self.stylus.right_pointer_down_at,
            rect.intersect(clip),
            focused,
            |pos| rotated_pointer_to_game(pos - rect.min, rect.size(), size, rotation),
        );
        for stroke in strokes {
            let event = match stroke {
                crate::desktop_pointer::Stroke::Down(x, y) => {
                    // The guest cancels its emulated stroke on physical Down.
                    // Rearm a held stick after even a same-frame touch tap.
                    self.cancel_grid();
                    self.stylus.pointer.cancel_click();
                    self.stylus.last = (0, 0);
                    InputEvent::PointerDown { x, y }
                }
                crate::desktop_pointer::Stroke::Move(x, y) => InputEvent::PointerMove { x, y },
                crate::desktop_pointer::Stroke::Up(x, y) => InputEvent::PointerUp { x, y },
                crate::desktop_pointer::Stroke::RightDown(x, y) => {
                    self.cancel_grid();
                    self.stylus.pointer.cancel_click();
                    InputEvent::MouseMessage {
                        message: 0x204,
                        x,
                        y,
                        data: 0,
                    }
                }
                crate::desktop_pointer::Stroke::RightUp(x, y) => InputEvent::MouseMessage {
                    message: 0x205,
                    x,
                    y,
                    data: 0,
                },
            };
            self.send_input(event);
        }
        if self.running_windows_ce && focused {
            let region = rect.intersect(clip);
            let pos = ctx.input(|i| i.pointer.hover_pos());
            if let Some(pos) = pos.filter(|p| region.contains(*p)) {
                let (x, y) = rotated_pointer_to_game(pos - rect.min, rect.size(), size, rotation);
                if self.stylus.pointer_down_at.is_none()
                    && self.stylus.right_pointer_down_at.is_none()
                    && events
                        .iter()
                        .any(|e| matches!(e, egui::Event::PointerMoved(_)))
                {
                    self.send_input(InputEvent::MouseMessage {
                        message: 0x0200,
                        x,
                        y,
                        data: 0,
                    });
                }
                for event in events {
                    if let egui::Event::MouseWheel { unit, delta, .. } = event {
                        let scale = match unit {
                            egui::MouseWheelUnit::Point => 3.0,
                            egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => 120.0,
                        };
                        let data = (delta.y * scale).round() as i16;
                        if data != 0 {
                            self.send_input(InputEvent::MouseMessage {
                                message: 0x20a,
                                x,
                                y,
                                data,
                            });
                        }
                    }
                }
            }
        }
    }

    pub(super) fn persist_rotation(&mut self, rotation: RotationPref) {
        self.cancel_grid();
        if !self.running_is_gizmondo {
            self.send_input(InputEvent::KeyboardRotation {
                turns: rotation_turns(rotation),
            });
        }

        let Some(id) = self.running_game.as_ref().map(|game| game.id.clone()) else {
            return;
        };
        let Some(mut settings) = self.library.get(&id).map(|g| g.settings.clone()) else {
            return;
        };
        settings.rotation = rotation;
        if let Err(e) = self.library.update_settings(&id, settings) {
            self.status = format!("Could not save rotation: {e}");
        } else if let Some((game, draft, _)) = &mut self.game_settings_draft {
            if game == &id {
                draft.rotation = rotation;
            }
        }
    }

    pub(super) fn stylus_button(&mut self, down: bool) {
        if self.screen != Screen::Run
            || self.direct_keyboard
            || self.running_is_gizmondo
            || self
                .presentation
                .snapshot
                .as_ref()
                .is_some_and(|f| f.text_input)
        {
            return;
        }
        if self
            .stylus
            .pointer
            .button(down, self.stylus.clock.elapsed().as_millis() as u64)
        {
            self.send_input(InputEvent::StylusAim { x: 0, y: 0 });
            self.stylus.last = (0, 0);
            let mode = if self.stylus.pointer.pointer {
                "Pointer"
            } else {
                "Stick"
            };
            self.control_notice = Some((
                format!("Stylus mode: {mode}"),
                Instant::now() + Duration::from_secs(3),
            ));
        }
    }

    pub(super) fn update_stylus_input(&mut self, ctx: &egui::Context) {
        if self.direct_keyboard {
            return;
        }
        let mut strengths = self.stylus.touch;
        let config = &self.library.config().stylus_stick;
        for (i, strength) in strengths.iter_mut().enumerate() {
            if config.keyboard[i].iter().any(|name| {
                self.stylus
                    .keyboard
                    .iter()
                    .any(|k| pocket_library::keybindings::keys_match(k, name))
            }) {
                *strength = 1.0;
            }
            for ((_, name), value) in &self.stylus.gamepad {
                if pocket_library::stylus::controller_direction(name) == Some(i) {
                    *strength = strength.max(*value);
                }
            }
        }

        let active = self.screen == Screen::Run
            && !self.running_is_gizmondo
            && self.running_game.is_some()
            && ctx.input(|i| i.viewport().focused.unwrap_or(true))
            && !self
                .presentation
                .snapshot
                .as_ref()
                .is_some_and(|f| f.text_input);
        if !active {
            self.stylus.clear_motion();
        }
        // Touch temporarily owns the stylus, but does not release held
        // controller axes. SDL may not send another event for an unchanged
        // stick position when the finger lifts.
        let vector = if active
            && self.stylus.pointer_down_at.is_none()
            && self.stylus.right_pointer_down_at.is_none()
            && !self.grid.router.active()
            && !self.center_tap.borrow().active()
        {
            self.presentation.snapshot.as_ref().map_or((0, 0), |frame| {
                config.velocity_for_size(
                    strengths,
                    rotation_turns(self.game_rotation),
                    frame.width,
                    frame.height,
                )
            })
        } else {
            (0, 0)
        };
        let now = Instant::now();
        let dt = now.duration_since(self.stylus.tick).as_secs_f32();
        self.stylus.tick = now;
        if let Some(frame) = self.presentation.snapshot.as_ref() {
            self.stylus
                .pointer
                .advance(vector, dt, (frame.width, frame.height));
        }
        if !active {
            self.stylus.pointer.cancel_click();
        }
        if let Some((x, y)) = self
            .stylus
            .pointer
            .take_tap(self.stylus.clock.elapsed().as_millis() as u64)
        {
            if active
                && self.stylus.pointer_down_at.is_none()
                && self.stylus.right_pointer_down_at.is_none()
                && !self.grid.router.active()
                && !self.center_tap.borrow().active()
            {
                let started = self
                    .center_tap
                    .borrow_mut()
                    .press_at(self.input_gesture_clock.elapsed().as_millis() as u64, x, y)
                    .is_some();
                if started {
                    self.dispatch_input(InputEvent::StylusAim { x: 0, y: 0 });
                    self.dispatch_input(InputEvent::PointerDown { x, y });
                }
            }
        }
        let animate = self.stylus.pointer.needs_tick(vector);
        let vector = if self.stylus.pointer.pointer {
            (0, 0)
        } else {
            vector
        };
        if active && animate {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        self.recording
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .aim(vector.0 as i32, vector.1 as i32);
        if vector != self.stylus.last {
            self.send_input(InputEvent::StylusAim {
                x: vector.0,
                y: vector.1,
            });
            self.stylus.last = vector;
        }
    }
}
