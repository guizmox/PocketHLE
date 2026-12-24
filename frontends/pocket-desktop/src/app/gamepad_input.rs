//! Controller event routing, axis handling and device changes.
use super::*;

impl PocketLauncher {
    pub(super) fn update_gamepad_input(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if self.screen != Screen::InputSettings || !focused {
            self.bindings_visual.clear_live();
        }
        if !focused {
            self.pad.host_press.clear();
        }
        if self.screen != Screen::Run
            || !focused
            || self.file_dialog.is_some()
            || self.restore_archive.is_some()
        {
            // UI frames release guest inputs, but a focused View press must
            // survive until release so the UI uses the same tap/hold gesture.
            let view_press = if focused { self.pad.view_press } else { None };
            self.release_all_keys();
            self.pad.view_press = view_press;
        }
        let windows_ce = self.screen == Screen::Run && self.running_windows_ce;
        self.gamepad_rx.set_accelerometer_enabled(
            !windows_ce
                && !self.running_simulated_tilt
                && !(self.grid.live && self.stylus.editor.is_some())
                && (!self.running_accelerometer_aim || !self.stylus.pointer.pointer),
        );
        self.gamepad_rx.set_output(
            self.pad.selected,
            self.screen == Screen::Run
                && !windows_ce
                && self.file_dialog.is_none()
                && self.restore_archive.is_none()
                && self.running_game.is_some()
                && ctx.input(|i| i.viewport().focused.unwrap_or(true)),
        );
        self.handle_gamepads(ctx);
    }

    /// View/Menu host gestures must run before modal capture or UI navigation.
    fn handle_menu_host_control(
        &mut self,
        ctx: &egui::Context,
        device: usize,
        control: &str,
        down: bool,
    ) {
        if self.screen == Screen::InputSettings {
            self.bindings_visual.live_input(device, control, down);
        }
        let key = (device, control.to_owned());
        if down {
            self.pad.host_press.entry(key).or_insert_with(Instant::now);
        } else if let Some(at) = self.pad.host_press.remove(&key) {
            if control == "Select" {
                if at.elapsed() < Duration::from_millis(650) {
                    let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    self.set_fullscreen(ctx, !full);
                } else {
                    self.remove_game = None;
                    self.add_data = None;
                    self.data_game = None;
                    self.deck_library_actions.clear();
                    self.config_draft = None;
                    self.bindings_visual = Default::default();
                    self.screen = Screen::Library;
                }
            } else if at.elapsed() < Duration::from_millis(650) {
                self.cycle_deck_upscale_filter(ctx, true);
            } else if self.screen != Screen::InputSettings {
                self.toggle_recording();
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn handle_gamepads(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.gamepad_rx.rx.try_recv() {
            if self.screen == Screen::Run
                && self.running_windows_ce
                && matches!(
                    &event,
                    crate::gamepad::Event::Input { .. }
                        | crate::gamepad::Event::AimAxis { .. }
                        | crate::gamepad::Event::SteeringAxis { .. }
                )
            {
                continue;
            }
            match event {
                crate::gamepad::Event::SteeringAxis {
                    device,
                    horizontal,
                    value,
                } => self.handle_steering_axis(ctx, device, horizontal, value),
                crate::gamepad::Event::AimAxis {
                    device,
                    horizontal,
                    value,
                } => self.handle_aim_axis(ctx, device, horizontal, value),
                crate::gamepad::Event::Error(error) => {
                    self.pad.error = Some(error);
                    self.bindings_visual.clear_live();
                }
                crate::gamepad::Event::Devices(devices) => self.update_gamepad_devices(devices),
                crate::gamepad::Event::Input {
                    device,
                    control,
                    down,
                } => self.handle_gamepad_button(ctx, device, control, down),
            }
        }
    }

    fn axis_blocked(&self) -> bool {
        self.file_dialog.is_some() || self.restore_archive.is_some() || self.add_data.is_some()
    }

    fn handle_steering_axis(
        &mut self,
        ctx: &egui::Context,
        device: usize,
        horizontal: bool,
        value: f32,
    ) {
        if self.axis_blocked() {
            return;
        }
        if Some(device) == self.pad.selected && ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            if self.capture_grid_axis(ctx, false, horizontal, value) {
                return;
            }
            if let Some(editor) = self.stylus.editor.as_mut() {
                editor.axis(horizontal, value);
                return;
            }
        }
        if Some(device) == self.pad.selected && ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            self.route_grid_axis(false, horizontal, value);
        }
        if (self.touch_steering_enabled()
            || (self.screen == Screen::Run && self.running_simulated_tilt))
            && Some(device) == self.pad.selected
            && ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            let value = (value.clamp(-1.0, 1.0) * 1000.0) as i16;
            if horizontal {
                self.steering_axes.0 = value;
            } else {
                self.steering_axes.1 = value;
            }
            self.send_input(InputEvent::TouchSteeringPosition {
                x: self.steering_axes.0,
                y: self.steering_axes.1,
            });
        }
    }

    fn handle_aim_axis(
        &mut self,
        ctx: &egui::Context,
        device: usize,
        horizontal: bool,
        value: f32,
    ) {
        if self.axis_blocked() {
            return;
        }
        if Some(device) == self.pad.selected && ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            if self.capture_grid_axis(ctx, true, horizontal, value) {
                return;
            }
            if self.running_is_gizmondo {
                self.route_grid_axis(true, horizontal, value);
            }
        }
        if self.screen == Screen::Run
            && !self.running_is_gizmondo
            && Some(device) == self.pad.selected
        {
            let (negative, positive) = if horizontal {
                ("RightStickLeft", "RightStickRight")
            } else {
                ("RightStickUp", "RightStickDown")
            };
            for (name, strength) in [(negative, -value), (positive, value)] {
                let key = (device, name.to_string());
                let strength = ((strength - 0.18) / 0.82).clamp(0.0, 1.0);
                if strength > 0.0 {
                    self.stylus.gamepad.insert(key, strength);
                } else {
                    self.stylus.gamepad.remove(&key);
                }
            }
        }
    }

    fn update_gamepad_devices(&mut self, devices: Vec<(usize, String)>) {
        let connected = devices.iter().any(|(id, _)| Some(*id) == self.pad.selected);
        if !connected {
            self.stylus.pointer.cancel_click();
            if self.pad.selected.is_some() {
                self.cancel_grid();
                self.send_input(InputEvent::TouchSteeringPosition { x: 0, y: 0 });
                self.steering_axes = (0, 0);
            }
        }
        self.deck_nav_repeat = None;
        self.pad.menu_press = None;
        self.pad.view_press = None;
        let disconnected: Vec<_> = self
            .pad
            .devices
            .iter()
            .filter(|(id, _)| !devices.iter().any(|(new, _)| new == id))
            .map(|(id, _)| *id)
            .collect();
        for id in disconnected {
            let edges = self.input_gestures.cancel_prefix(&format!("pad:{id}:"));
            self.send_gesture_edges(edges);
        }
        self.pad
            .host_press
            .retain(|(id, _), _| devices.iter().any(|(device, _)| device == id));
        self.pad.devices = devices;
        self.bindings_visual.retain_live_devices(&self.pad.devices);
        self.stylus
            .gamepad
            .retain(|(id, _), _| self.pad.devices.iter().any(|(device, _)| device == id));
        if !connected {
            self.pad.selected = self.pad.devices.first().map(|(id, _)| *id);
        }
        let gone: Vec<_> = self
            .pad
            .held
            .keys()
            .filter(|(id, _)| {
                !self
                    .pad
                    .devices
                    .iter()
                    .any(|(connected, _)| connected == id)
            })
            .cloned()
            .collect();
        for key in gone {
            self.release_gamepad_control(&key);
        }
    }

    /// Preserve capture priority. Releases must reach their owner even after focus changes.
    fn handle_gamepad_button(
        &mut self,
        ctx: &egui::Context,
        device: usize,
        control: String,
        down: bool,
    ) {
        if self.capture_gamepad_button(ctx, device, &control, down)
            || self.route_dialog_button(ctx, device, &control, down)
            || self.route_gamepad_binding(ctx, device, &control, down)
        {
            return;
        }
        if !down {
            self.release_gamepad_button(ctx, device, control);
            return;
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let selected = Some(device) == self.pad.selected;
        if !selected || !focused {
            return;
        }

        if self.route_widget_press(ctx, &control)
            || self.route_host_press(ctx, device, &control)
            || self.route_library_press(ctx, &control)
        {
            return;
        }
        if self.screen != Screen::Run {
            return;
        }
        let deck_button = pocket_library::keybindings::steam_deck_guest_button(
            &control,
            self.running_is_gizmondo,
        );
        let Some(button) = deck_button.or_else(|| {
            self.library
                .config()
                .gamepad_bindings
                .get(&control)
                .copied()
        }) else {
            return;
        };
        let vk = swapped_pocketpc_physical_vk(button.vk(), self.running_swap_button_groups);
        let vk = if self.running_is_gizmondo {
            vk
        } else {
            rotate_direction_vk(vk, (4 - rotation_turns(self.game_rotation)) % 4)
        };
        self.pad.held.insert((device, control), vk);
        if self.held.press(InputSource::Gamepad, vk) {
            self.send_input(InputEvent::KeyDown { vk });
        }
    }
    fn capture_gamepad_button(
        &mut self,
        ctx: &egui::Context,
        device: usize,
        control: &str,
        down: bool,
    ) -> bool {
        if down && Some(device) == self.pad.selected {
            crate::controller_labels::activate(ctx, device);
        }
        if self.grid.live
            && self.screen == Screen::Run
            && Some(device) == self.pad.selected
            && ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            if self.live_grid_chord(control, down) {
                ctx.request_repaint();
                return true;
            }
            if self.stylus.editor.is_some() {
                self.stylus_editor_pad(ctx, control, down);
                return true;
            }
        }
        if self.run_diagnostic.is_some() {
            if Some(device) == self.pad.selected
                && ctx.input(|i| i.viewport().focused.unwrap_or(true))
            {
                if down {
                    self.controller_ui.press(control);
                } else {
                    self.controller_ui.release(control);
                }
                ctx.request_repaint();
            }
            return true;
        }
        // Host gestures precede binding capture and generic menu navigation.
        if self.screen != Screen::Run
            && Some(device) == self.pad.selected
            && ctx.input(|i| i.viewport().focused.unwrap_or(true))
            && matches!(control, "Select" | "Start")
        {
            if let Some(editor) = self.stylus.editor.as_mut().filter(|e| e.waiting.is_some()) {
                if down {
                    editor.reserved_input_attempt();
                }
                return true;
            }
            if down
                && self.screen == Screen::InputSettings
                && self.bindings_visual.reserved_input_attempt()
            {
                self.control_notice = Some((
                    "This input is reserved by PocketHLE-Reborn.".into(),
                    Instant::now() + Duration::from_secs(3),
                ));
            }
            self.handle_menu_host_control(ctx, device, control, down);
            return true;
        }
        if self.screen == Screen::InputSettings {
            let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
            if Some(device) == self.pad.selected && focused {
                self.bindings_visual.live_input(device, control, down);
                if self.input_controller {
                    self.bindings_visual.controller_shortcut(device);
                }
                ctx.request_repaint();
                if !down {
                    self.controller_ui.release(control);
                }
                return true;
            }
        }
        if self.screen == Screen::Run
            && !self.running_is_gizmondo
            && Some(device) == self.pad.selected
            && pocket_library::stylus::controller_reserved(control, false)
        {
            if control == "RightThumb" && ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
                self.stylus_button(down);
            }
            return true;
        }
        false
    }

    fn route_dialog_button(
        &mut self,
        ctx: &egui::Context,
        device: usize,
        control: &str,
        down: bool,
    ) -> bool {
        if Some(device) != self.pad.selected || !ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            return false;
        }
        if self.remove_game.is_some() {
            if down && matches!(control, "South" | "East") {
                self.deck_library_actions.push(control.to_owned());
                ctx.request_repaint();
            }
            return true;
        }
        if self.imports.demo.is_some() && !self.library_busy {
            if !down {
                self.controller_ui.release(control);
            } else if matches!(control, "South" | "East") {
                self.deck_library_actions.push(control.to_owned());
                ctx.request_repaint();
            }
            return true;
        }
        if let Some(pending) = self.imports.pending.as_ref() {
            let confirming_update =
                matches!(pending.next_review(), pocket_library::ImportReview::Update);
            if !down {
                self.controller_ui.release(control);
            } else if control == "East" || (control == "South" && confirming_update) {
                self.deck_library_actions.push(control.to_owned());
            } else {
                self.controller_ui.press(control);
            }
            ctx.request_repaint();
            return true;
        }
        if self.imports.current_setup.is_some() {
            if down {
                if control == "East" {
                    if let Some(setup) = self.imports.current_setup.as_mut() {
                        setup.skip = true;
                    }
                } else {
                    self.controller_ui.press(control);
                }
            } else {
                self.controller_ui.release(control);
            }
            ctx.request_repaint();
            return true;
        }
        if self.screen == Screen::Library
            && !self.library_busy
            && !self.imports.options.is_empty()
            && self.rename_draft.is_none()
            && self.file_dialog.is_none()
            && self.add_data.is_none()
            && self.launch_executable_choices.is_none()
        {
            if down {
                self.controller_ui.press(control);
            } else {
                self.controller_ui.release(control);
            }
            ctx.request_repaint();
            return true;
        }
        if self.screen == Screen::GameSettings && self.grid.preview {
            if !down {
                self.controller_ui.release(control);
            } else if control == "East" {
                self.grid.preview = false;
                self.controller_ui.stop_repeat();
            } else {
                self.controller_ui.press(control);
            }
            ctx.request_repaint();
            return true;
        }
        false
    }

    fn route_gamepad_binding(
        &mut self,
        ctx: &egui::Context,
        device: usize,
        control: &str,
        down: bool,
    ) -> bool {
        if Some(device) == self.pad.selected
            && ctx.input(|i| i.viewport().focused.unwrap_or(true))
            && self.route_long_press(true, device, control, down)
        {
            return true;
        }
        if (self.file_dialog.is_some()
            || self.restore_archive.is_some()
            || self.add_data.is_some()
            || self.startup.shell.is_some())
            && Some(device) == self.pad.selected
            && ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            if !down {
                self.controller_ui.release(control);
            } else if self.controller_ui.keyboard_open() {
                self.controller_ui.press(control);
            } else if control == "East" && self.controller_ui.back(ctx) {
                // Close a popup before closing its owner.
            } else if let Some(dialog) = self.file_dialog.as_mut() {
                if !dialog.controller(control) {
                    self.controller_ui.press(control);
                }
            } else {
                self.controller_ui
                    .press(if control == "East" { "Escape" } else { control });
            }
            // Controller events arrive after raw_input_hook. Schedule
            // the next frame to consume the queued widget input.
            ctx.request_repaint();
            return true;
        }
        if (self.touch_steering_enabled()
            || (self.screen == Screen::Run && self.running_simulated_tilt))
            && control.starts_with("LeftStick")
            && Some(device) == self.pad.selected
        {
            return true;
        }
        if Some(device) == self.pad.selected && ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            if (control.starts_with("LeftStick") || control.starts_with("RightStick"))
                && (self
                    .stylus
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.owns_stick_input(control))
                    || self.grid_assigned(&HostInput::Controller(control.to_owned())))
            {
                return true;
            }
            if self.stylus_editor_pad(ctx, control, down) {
                return true;
            }
            if ctx.input(|i| i.viewport().focused.unwrap_or(true))
                && self.route_grid(HostInput::Controller(control.to_owned()), down)
            {
                return true;
            }
        }
        false
    }

    fn release_gamepad_button(&mut self, ctx: &egui::Context, device: usize, control: String) {
        self.controller_ui.release(&control);
        if control == "Select"
            && self
                .pad
                .view_press
                .as_ref()
                .is_some_and(|(id, _)| *id == device)
        {
            if let Some((_, pressed_at)) = self.pad.view_press.take() {
                if ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
                    let elapsed = pressed_at.elapsed();
                    if self.screen == Screen::Run
                        && crate::deck_navigation::menu_action(elapsed, true)
                            == Some(crate::deck_navigation::MenuAction::ReturnToLibrary)
                    {
                        // Both device profiles: View/FN hold returns to the catalogue.
                        self.return_to_library(ctx);
                    } else {
                        // A short View tap toggles fullscreen.
                        self.handle_deck_view(ctx, device, elapsed, true);
                    }
                }
            }
        }
        if control == "Start"
            && self
                .pad
                .menu_press
                .as_ref()
                .is_some_and(|(id, _)| *id == device)
        {
            if let Some((_, pressed_at)) = self.pad.menu_press.take() {
                if self.screen == Screen::Run && ctx.input(|i| i.viewport().focused.unwrap_or(true))
                {
                    match crate::deck_navigation::right_fn_action(pressed_at.elapsed(), true) {
                        Some(crate::deck_navigation::RightFnAction::NextFilter) => {
                            self.cycle_deck_upscale_filter(ctx, true)
                        }
                        Some(crate::deck_navigation::RightFnAction::ToggleRecording) => {
                            self.toggle_recording()
                        }
                        None => {}
                    }
                }
            }
        }
        if Some(device) == self.pad.selected
            && self
                .deck_nav_repeat
                .as_ref()
                .is_some_and(|(held, _)| held == &control)
        {
            self.deck_nav_repeat = None;
        }
        self.release_gamepad_control(&(device, control));
    }

    pub(super) fn release_gamepad_control(&mut self, key: &(usize, String)) {
        self.stylus.gamepad.remove(key);
        if let Some(vk) = self.pad.release(key) {
            if self.held.release(InputSource::Gamepad, vk) {
                self.send_input(InputEvent::KeyUp { vk });
            }
        }
    }

    fn handle_deck_view(
        &mut self,
        ctx: &egui::Context,
        _device: usize,
        elapsed: Duration,
        released: bool,
    ) {
        match crate::deck_navigation::view_action(elapsed, released) {
            Some(crate::deck_navigation::ViewAction::ToggleFullscreen) => {
                let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                self.set_fullscreen(ctx, !fullscreen);
            }
            Some(crate::deck_navigation::ViewAction::ReturnToLibrary) => {
                self.return_to_library(ctx)
            }
            None => {}
        }
    }

    pub(super) fn cycle_deck_upscale_filter(&mut self, ctx: &egui::Context, forward: bool) {
        if self.screen != Screen::Run {
            return;
        }
        let Some(game) = self.running_game.as_ref() else {
            return;
        };
        let id = &game.id;
        let Some(mut settings) = self.library.get(id).map(|game| game.settings.clone()) else {
            return;
        };
        let next = self.upscale_filter.stepped(forward);
        settings.upscale_filter = next.id().into();
        if let Err(error) = self.library.update_settings(id, settings) {
            self.status = format!("Could not save filter: {error}");
            return;
        }
        if let Some((_, draft, _)) = &mut self.game_settings_draft {
            draft.upscale_filter = next.id().into();
        }
        self.upscale_filter = next;
        self.status = format!("Upscaling filter: {}", next.label());
        self.control_notice = Some((
            format!("Scaling Filter: {}", self.upscale_filter.label()),
            Instant::now() + Duration::from_secs(3),
        ));
        if let Some(frame) = self.presentation.snapshot.clone() {
            self.refresh_frame_texture(ctx, &frame);
        }
    }
}
