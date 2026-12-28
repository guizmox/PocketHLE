//! Host shortcuts, keyboard bindings and direct Windows CE text input.
use super::*;

impl PocketLauncher {
    /// Run reserved host keys before any editor, grid or guest key consumer.
    pub(super) fn handle_host_keys(&mut self, ctx: &egui::Context) {
        let keys = crate::host_shortcuts::take(ctx);
        let mut fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        for key in keys {
            if let Some(editor) = self.stylus.editor_mut().filter(|e| e.waiting.is_some()) {
                editor.reserved_input_attempt();
                continue;
            }
            if self.screen == Screen::InputSettings && self.bindings_visual.reserved_input_attempt()
            {
                self.control_notice = Some((
                    "This input is reserved by PocketHLE-Reborn.".into(),
                    Instant::now() + Duration::from_secs(3),
                ));
            }
            match key {
                #[cfg(feature = "unicorn")]
                egui::Key::F4 if !self.snapshot_in_progress() => {
                    self.status = self
                        .runner
                        .dock
                        .update(Some(pocket_core::activesync::Command::Enable));
                }
                egui::Key::F5 => self.save_game_snapshot(),
                egui::Key::F6 => self.restore_game_snapshot(),
                egui::Key::F7 => self.cycle_rotation(ctx),
                egui::Key::F8 => {
                    self.remove_game = None;
                    self.add_data = None;
                    self.data_game = None;
                    self.deck_library_actions.clear();
                    self.bindings_visual.clear_live();
                    self.config_draft = None;
                    self.game_settings_draft = None;
                    self.file_dialog = None;
                    self.profile_manager = None;
                    self.stylus.close_editor();
                    self.information_game = None;
                    self.rename_draft = None;
                    self.game_menu = None;
                    if self.running_game.is_some() || self.game_viewport_active {
                        self.return_to_library(ctx);
                    } else {
                        self.pending_run = None;
                        #[cfg(feature = "unicorn")]
                        {
                            self.snapshot_preflight = None;
                        }
                        self.release_all_keys();
                        self.screen = Screen::Library;
                        ctx.request_repaint();
                    }
                }
                egui::Key::F3 => self.toggle_shader(),
                egui::Key::F9 => {
                    self.cycle_deck_upscale_filter(ctx, true);
                }
                egui::Key::F10
                    if self.screen != Screen::InputSettings
                        && self.presentation.frame().is_some() =>
                {
                    self.capture_screenshot()
                }
                egui::Key::F11 if self.screen != Screen::InputSettings => self.toggle_recording(),
                egui::Key::F12 => {
                    fullscreen = !fullscreen;
                    self.set_fullscreen(ctx, fullscreen);
                }
                _ => {}
            }
        }
    }
    fn keyboard_profile_vk(&self, key: &str) -> Option<u16> {
        pocket_library::keybindings::keyboard_button_for_profile(
            &self.library.config().keybindings,
            key,
            self.running_is_gizmondo,
        )
        .map(|b| b.vk())
    }

    pub(super) fn handle_physical_keyboard(&mut self, ctx: &egui::Context) {
        const VK_BACK: u16 = 0x08;
        if self.screen == Screen::InputSettings
            || self.shader_library.tuner.is_some()
            || self.shader_library.inspector.recording_menu_open()
        {
            return;
        }

        if self.stylus_editor_keyboard(ctx) {
            return;
        }
        if !ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
            if self.screen == Screen::Run && self.direct_keyboard {
                self.release_all_keys();
            }
            return;
        }
        let text_input = self.screen == Screen::Run
            && !self.running_is_gizmondo
            && self.presentation.frame().is_some_and(|f| f.text_input);
        if self.screen == Screen::Run && self.direct_keyboard {
            self.handle_direct_keyboard(ctx, text_input);
            return;
        }
        if !text_input {
            for (input, down) in self.grid_modifier_edges(ctx) {
                self.route_grid(input, down);
            }
        }
        let events = ctx.input(|input| input.events.clone());
        for event in events {
            if let egui::Event::Key {
                key: egui::Key::Backspace,
                pressed,
                repeat,
                ..
            } = &event
            {
                let source = InputSource::Keyboard;
                let held = self.held.is_held_by(source, VK_BACK);
                if text_input || held {
                    // Native editors may handle deletion on WM_KEYDOWN.
                    if *pressed && text_input {
                        let send_press = if *repeat {
                            held
                        } else {
                            self.held.press(source, VK_BACK)
                        };
                        if send_press {
                            self.send_input(InputEvent::KeyDown { vk: VK_BACK });
                        }
                    } else if !*pressed && self.held.release(source, VK_BACK) {
                        self.send_input(InputEvent::KeyUp { vk: VK_BACK });
                    }
                    continue;
                }
            }
            if text_input {
                if let egui::Event::Text(text) | egui::Event::Paste(text) = &event {
                    for character in text.chars().filter(|c| !c.is_control()) {
                        self.send_input(InputEvent::Text { character });
                    }
                    continue;
                }
                if let egui::Event::Key { key, .. } = &event {
                    // Printable keys arrive as committed Text, never as game actions.
                    if !matches!(
                        key,
                        egui::Key::Tab
                            | egui::Key::Enter
                            | egui::Key::Escape
                            | egui::Key::ArrowLeft
                            | egui::Key::ArrowRight
                            | egui::Key::ArrowUp
                            | egui::Key::ArrowDown
                            | egui::Key::F10
                            | egui::Key::F12
                            | egui::Key::F11
                    ) {
                        continue;
                    }
                }
            }

            let egui::Event::Key {
                key,
                pressed,
                repeat,
                ..
            } = event
            else {
                continue;
            };
            if key == egui::Key::Escape
                && self.screen == Screen::Run
                && ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
            {
                if pressed && !repeat {
                    self.set_fullscreen(ctx, false);
                }
                continue;
            }
            if self.screen == Screen::About && key == egui::Key::Escape && pressed && !repeat {
                self.close_about();
                continue;
            }
            if self.screen != Screen::Run {
                continue;
            }
            if !text_input && self.route_long_press(false, 0, key.name(), pressed) {
                continue;
            }
            if !text_input && self.route_grid(HostInput::Keyboard(key.name().into()), pressed) {
                continue;
            }
            let steering_direction = self.touch_steering_enabled()
                && self
                    .keyboard_profile_vk(key.name())
                    .is_some_and(|vk| matches!(vk, 0x25..=0x28));
            if !self.running_is_gizmondo
                && !text_input
                && !steering_direction
                && self
                    .library
                    .config()
                    .stylus_stick
                    .keyboard
                    .iter()
                    .any(|names| {
                        names
                            .iter()
                            .any(|n| pocket_library::keybindings::keys_match(n, key.name()))
                    })
            {
                if pressed {
                    self.stylus.press_key(key.name().into());
                } else {
                    self.stylus.release_key(key.name());
                }
                continue;
            }
            // Both PocketPC and Gizmondo use the same configurable host-key map.
            // PocketPC directions follow the displayed image; action bindings follow the per-game swap.
            let vk = self.keyboard_profile_vk(key.name());
            let Some(vk) = vk else {
                continue;
            };
            let vk = swapped_pocketpc_physical_vk(vk, self.running_swap_button_groups);
            let vk = if self.running_is_gizmondo {
                vk
            } else {
                rotate_direction_vk(vk, (4 - rotation_turns(self.game_rotation)) % 4)
            };
            if pressed {
                if !repeat && self.held.press(InputSource::Keyboard, vk) {
                    self.send_input(InputEvent::KeyDown { vk });
                }
            } else if self.held.release(InputSource::Keyboard, vk) {
                self.send_input(InputEvent::KeyUp { vk });
            }
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            self.release_all_keys();
        }
    }

    fn sync_direct_modifiers(&mut self, modifiers: egui::Modifiers) {
        for (vk, down) in [
            (0x10, modifiers.shift),
            (0x11, modifiers.ctrl || modifiers.mac_cmd),
            (0x12, modifiers.alt),
        ] {
            let source = InputSource::Keyboard;
            if down {
                if self.held.press(source, vk) {
                    self.send_input(InputEvent::KeyDown { vk });
                }
            } else if self.held.release(source, vk) {
                self.send_input(InputEvent::KeyUp { vk });
            }
        }
    }

    fn handle_direct_keyboard(&mut self, ctx: &egui::Context, text_input: bool) {
        let (events, modifiers) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let source = InputSource::Keyboard;
        if text_input {
            self.held.pending_translation = None;
        }
        for event in events {
            match event {
                egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } => {
                    self.held.pending_translation = None;
                    if key == egui::Key::Escape
                        && ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
                    {
                        if pressed && !repeat {
                            self.set_fullscreen(ctx, false);
                        }
                        continue;
                    }
                    self.sync_direct_modifiers(modifiers);
                    let Some(vk) = windows_ce_virtual_key(key) else {
                        continue;
                    };
                    if pressed {
                        if text_input
                            && !modifiers.ctrl
                            && !modifiers.mac_cmd
                            && !modifiers.alt
                            && ((0x30..=0x5a).contains(&vk)
                                || vk == 0x20
                                || (0xba..=0xde).contains(&vk))
                        {
                            continue;
                        }
                        let send_press = if repeat {
                            self.held.is_held_by(source, vk)
                        } else {
                            self.held.press(source, vk)
                        };
                        if send_press {
                            if !text_input
                                && !modifiers.ctrl
                                && !modifiers.alt
                                && !modifiers.mac_cmd
                            {
                                self.held.pending_translation = Some(vk);
                            }
                            self.send_input(InputEvent::KeyDown { vk });
                        }
                    } else if self.held.release(source, vk) {
                        self.send_input(InputEvent::KeyUp { vk });
                    }
                }
                egui::Event::Text(ref text)
                    if self
                        .held
                        .pending_translation
                        .take()
                        .is_some_and(|vk| translated_key_text(vk, text)) => {}
                egui::Event::Text(text)
                | egui::Event::Paste(text)
                | egui::Event::CompositionEnd(text) => {
                    self.held.pending_translation = None;
                    for character in text.chars().filter(|c| !c.is_control()) {
                        self.send_input(InputEvent::Text { character });
                    }
                }
                egui::Event::Copy | egui::Event::Cut => {
                    self.held.pending_translation = None;
                    let vk = if matches!(event, egui::Event::Copy) {
                        0x43
                    } else {
                        0x58
                    };
                    self.sync_direct_modifiers(egui::Modifiers::CTRL);
                    self.send_input(InputEvent::KeyDown { vk });
                    self.send_input(InputEvent::KeyUp { vk });
                }
                egui::Event::CompositionStart | egui::Event::WindowFocused(false) => {
                    self.held.pending_translation = None
                }
                _ => {}
            }
        }
        self.sync_direct_modifiers(modifiers);
    }
}
pub(super) fn windows_ce_virtual_key(key: egui::Key) -> Option<u16> {
    use egui::Key::*;
    Some(match key {
        Backspace => 0x08,
        Tab => 0x09,
        Enter => 0x0d,
        Escape => 0x1b,
        Space => 0x20,
        PageUp => 0x21,
        PageDown => 0x22,
        End => 0x23,
        Home => 0x24,
        ArrowLeft => 0x25,
        ArrowUp => 0x26,
        ArrowRight => 0x27,
        ArrowDown => 0x28,
        Insert => 0x2d,
        Delete => 0x2e,
        Semicolon | Colon => 0xba,
        Equals | Plus => 0xbb,
        Comma => 0xbc,
        Minus => 0xbd,
        Period => 0xbe,
        Slash | Questionmark => 0xbf,
        Backtick => 0xc0,
        OpenBracket => 0xdb,
        Backslash | Pipe => 0xdc,
        CloseBracket => 0xdd,
        _ => match key.name().as_bytes() {
            [ch] if ch.is_ascii_alphanumeric() => u16::from(ch.to_ascii_uppercase()),
            [b'F', ch @ b'1'..=b'8'] => 0x70 + u16::from(ch - b'1'),
            _ => return None,
        },
    })
}
