//! Guest event delivery, gesture routing and focus cleanup.
use super::*;

impl PocketLauncher {
    pub(super) fn cancel_center_tap(&self) {
        let point = self.center_tap.borrow_mut().cancel();
        if let Some((x, y)) = point {
            self.dispatch_input(InputEvent::PointerUp { x, y });
        }
    }

    pub(super) fn send_input(&self, ev: InputEvent) {
        if self.grid.live && self.stylus.editor.is_some() {
            return;
        }
        match ev {
            InputEvent::KeyDown {
                vk: pocket_library::keybindings::STYLUS_CLICK_COMMAND,
            } => {
                if !self.running_is_gizmondo && self.screen == Screen::Run {
                    self.pending_binding_commands
                        .borrow_mut()
                        .push(pocket_library::keybindings::STYLUS_CLICK_COMMAND);
                }
                return;
            }
            InputEvent::KeyUp {
                vk: pocket_library::keybindings::STYLUS_CLICK_COMMAND,
            } => {
                if !self.running_is_gizmondo && self.screen == Screen::Run {
                    self.pending_binding_commands
                        .borrow_mut()
                        .push(pocket_library::keybindings::STYLUS_RELEASE_COMMAND);
                }
                return;
            }
            InputEvent::KeyDown {
                vk:
                    vk @ (pocket_library::keybindings::ROTATION_COMMAND
                    | pocket_library::keybindings::SCREENSHOT_COMMAND
                    | pocket_library::keybindings::SAVE_SNAPSHOT_COMMAND
                    | pocket_library::keybindings::TOGGLE_SHADER_COMMAND
                    | pocket_library::keybindings::LOAD_SNAPSHOT_COMMAND),
            } => {
                if self.screen == Screen::Run {
                    self.pending_binding_commands.borrow_mut().push(vk);
                }
                return;
            }
            InputEvent::KeyUp {
                vk:
                    pocket_library::keybindings::ROTATION_COMMAND
                    | pocket_library::keybindings::SCREENSHOT_COMMAND
                    | pocket_library::keybindings::SAVE_SNAPSHOT_COMMAND
                    | pocket_library::keybindings::TOGGLE_SHADER_COMMAND
                    | pocket_library::keybindings::LOAD_SNAPSHOT_COMMAND,
            } => return,
            InputEvent::KeyDown {
                vk: pocket_library::center_tap::COMMAND,
            } => {
                if self.running_is_gizmondo
                    || self.screen != Screen::Run
                    || self.stylus.pointer_down_at.is_some()
                    || self.stylus.right_pointer_down_at.is_some()
                    || self.grid.router.active()
                {
                    return;
                }
                if let Some(frame) = self.presentation.snapshot.as_ref() {
                    let point = self.center_tap.borrow_mut().press(
                        self.input_gesture_clock.elapsed().as_millis() as u64,
                        frame.width,
                        frame.height,
                    );
                    if let Some((x, y)) = point {
                        self.dispatch_input(InputEvent::StylusAim { x: 0, y: 0 });
                        self.dispatch_input(InputEvent::PointerDown { x, y });
                    }
                }
                return;
            }
            InputEvent::KeyUp {
                vk: pocket_library::center_tap::COMMAND,
            } => return,
            InputEvent::PointerDown { .. }
            | InputEvent::PointerMove { .. }
            | InputEvent::PointerUp { .. } => self.cancel_center_tap(),
            _ => {}
        }
        self.dispatch_input(ev);
    }

    pub(super) fn dispatch_input(&self, ev: InputEvent) {
        if self.grid.live && self.stylus.editor.is_some() {
            return;
        }
        {
            let mut recording = self.recording.lock().unwrap_or_else(|e| e.into_inner());
            recording.set_gizmondo(self.running_is_gizmondo);
            recording.set_touch_steering_enabled(self.touch_steering_enabled());
            recording.observe(ev);
        }
        if let Some(tx) = self.input_tx.as_ref() {
            let _ = tx.send(InputCommand::Input(ev));
        }
    }

    pub(super) fn send_gesture_edges(&mut self, edges: Vec<(u16, bool)>) {
        for (vk, down) in edges {
            let vk = swapped_pocketpc_physical_vk(vk, self.running_swap_button_groups);
            let vk = if self.running_is_gizmondo {
                vk
            } else {
                rotate_direction_vk(vk, (4 - rotation_turns(self.game_rotation)) % 4)
            };
            if down {
                if self.held.press(InputSource::Gesture, vk) {
                    self.send_input(InputEvent::KeyDown { vk });
                }
            } else if self.held.release(InputSource::Gesture, vk) {
                self.send_input(InputEvent::KeyUp { vk });
            }
        }
    }
    pub(super) fn route_long_press(
        &mut self,
        controller: bool,
        device: usize,
        input: &str,
        down: bool,
    ) -> bool {
        if self.screen != Screen::Run {
            return false;
        }
        let config = self.library.config();
        let reserved = if controller {
            matches!(input, "Select" | "Start") || config.gamepad_toggles_fullscreen(input)
        } else {
            pocket_library::keybindings::reserved_host_key(input)
        };
        if reserved {
            return false;
        }
        let key = pocket_library::input_gestures::binding_key(
            self.running_is_gizmondo,
            controller,
            input,
        );
        let long = config.long_press_bindings.get(&key).copied();
        let custom = config.short_press_bindings.get(&key);
        if long.is_none() && custom.is_none() {
            return false;
        }
        let short = if let Some(custom) = custom {
            custom.map(|b| b.vk())
        } else if controller {
            pocket_library::keybindings::steam_deck_guest_button(input, self.running_is_gizmondo)
                .or_else(|| config.gamepad_bindings.get(input).copied())
                .map(|b| b.vk())
        } else {
            pocket_library::keybindings::keyboard_button_for_profile(
                &config.keybindings,
                input,
                self.running_is_gizmondo,
            )
            .map(|b| b.vk())
        };
        let token = format!(
            "{}:{}:{}",
            if controller { "pad" } else { "key" },
            device,
            input
        );
        let edges = if let Some(long) = long {
            self.input_gestures.edge(
                token,
                down,
                self.input_gesture_clock.elapsed().as_millis() as u64,
                short,
                long.vk(),
            )
        } else {
            self.input_gestures.immediate_edge(token, down, short)
        };
        self.send_gesture_edges(edges);
        true
    }
    pub(super) fn release_all_keys(&mut self) {
        self.release_pointer_buttons();
        self.cancel_center_tap();
        self.input_gestures.clear();
        self.cancel_grid();
        self.grid.modifiers = [false; 4];
        if self.steering_axes != (0, 0) {
            self.send_input(InputEvent::TouchSteeringPosition { x: 0, y: 0 });
            self.steering_axes = (0, 0);
        }
        self.stylus.pointer.cancel_click();
        self.pending_binding_commands.borrow_mut().retain(|v| {
            !matches!(
                *v,
                pocket_library::keybindings::STYLUS_CLICK_COMMAND
                    | pocket_library::keybindings::STYLUS_RELEASE_COMMAND
            )
        });
        self.stylus.tick = Instant::now();
        self.stylus.keyboard.clear();
        self.stylus.gamepad.clear();
        self.stylus.touch = [0.0; 4];
        if self.stylus.last != (0, 0) {
            self.send_input(InputEvent::StylusAim { x: 0, y: 0 });
        }
        self.stylus.last = (0, 0);
        self.pad.view_press = None;
        self.pad.menu_press = None;
        self.pad.held.clear();
        for vk in self.held.drain_all() {
            self.send_input(InputEvent::KeyUp { vk });
        }
    }

    pub(super) fn touch_steering_enabled(&self) -> bool {
        self.screen == Screen::Run
            && !self.running_is_gizmondo
            && !self.running_windows_ce
            && self.running_controls_mode == ControlsMode::Zones
    }

    pub(super) fn update_pointer_button(&mut self, vk: u16, down: bool) {
        let source = InputSource::Pointer;
        if self.held.is_held_by(source, vk) == down {
            return;
        }
        if down {
            if self.held.press(source, vk) {
                self.send_input(InputEvent::KeyDown { vk });
            }
        } else if self.held.release(source, vk) {
            self.send_input(InputEvent::KeyUp { vk });
        }
    }
}
