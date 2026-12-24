//! Input state belongs to one process. Frontends own the receiver, stop
//! semantics and the point at which a simulated GPS fix is published.
use super::{smartphone_keypad, AccelerometerKeys};
use pocket_core::{
    kernel::{gps::Service, InputEvent, KernelState},
    winceapi::{self, SystemMediaCommand, SystemMediaInput},
};
use pocket_library::LauncherConfig;
use std::collections::VecDeque;

#[derive(Default)]
pub struct SessionInput {
    keypad: bool,
    keys: AccelerometerKeys,
    media: SystemMediaInput,
    commands: Vec<SystemMediaCommand>,
    geofence_down: bool,
}

impl SessionInput {
    pub fn configure(&mut self, launch: &crate::launch::NativeLaunch<'_>) {
        launch.configure_input(&mut self.keypad, &mut self.keys);
    }

    pub fn set_size(&mut self, size: (u32, u32)) {
        self.keys.set_size(size);
    }

    pub fn reset_motion(&mut self) {
        self.keys.reset();
    }

    /// Media shortcuts use the original button. Even after playback stops,
    /// capture must see the release of a key it previously consumed.
    pub fn accept(&mut self, event: InputEvent, media_active: bool) -> Option<InputEvent> {
        if self.media.capture(event, media_active, &mut self.commands) {
            return None;
        }
        self.guest_event(event)
    }

    /// Android's managed runtime has no system player.
    pub fn guest_event(&mut self, event: InputEvent) -> Option<InputEvent> {
        self.keys.accept(smartphone_keypad(event, self.keypad))
    }

    pub fn poll(&mut self, media_active: bool, stopping: bool, pending: &mut VecDeque<InputEvent>) {
        self.keys.poll(!media_active && !stopping, pending);
    }

    pub fn command(&mut self, command: SystemMediaCommand) {
        self.commands.push(command);
    }

    /// Apply both UI and keyboard commands in arrival order, outside the
    /// receiver lock. Only a nonempty batch needs a fresh player status.
    pub fn apply_media(&mut self, state: &mut KernelState) -> bool {
        let changed = !self.commands.is_empty();
        for command in self.commands.drain(..) {
            winceapi::system_media_command(state, command);
        }
        changed
    }

    /// Always deliver the hardware key, including repeats. Only the leading
    /// edge requests a new fix. Android CE routes events outside this queue.
    #[must_use]
    pub fn enqueue(&mut self, event: InputEvent, pending: &mut VecDeque<InputEvent>) -> bool {
        pending.push_back(event);
        match event {
            InputEvent::KeyDown { vk: 0x73 } => !std::mem::replace(&mut self.geofence_down, true),
            InputEvent::KeyUp { vk: 0x73 } => {
                self.geofence_down = false;
                false
            }
            _ => false,
        }
    }
}

/// Only report a fix to the UI after the guest service accepted it.
pub fn refresh_gps(config: Option<&LauncherConfig>, service: &Service) -> Option<(f64, f64)> {
    let position = config?.simulated_gps_position()?;
    service.set_fixed_position(Some(position)).ok()?;
    Some(position)
}

#[cfg(test)]
mod tests {
    use super::*;
    use InputEvent::{KeyDown, KeyUp, PointerDown, PointerMove, PointerUp};
    use SystemMediaCommand::{Forward, Rewind, Stop, TogglePause};

    #[test]
    fn player_receives_physical_buttons_before_phone_conversion() {
        let mut input = SessionInput {
            keypad: true,
            ..Default::default()
        };
        for vk in [0xc1, 0xc2, 0xc3, 0xc4] {
            assert_eq!(input.accept(KeyDown { vk }, true), None);
            assert_eq!(input.accept(KeyUp { vk }, true), None);
        }
        assert_eq!(input.commands, [Forward, Rewind, TogglePause, Stop]);
        assert_eq!(
            input.accept(KeyDown { vk: 0xc1 }, false),
            Some(KeyDown { vk: 0x31 })
        );
        assert_eq!(
            input.guest_event(KeyUp { vk: 0xc1 }),
            Some(KeyUp { vk: 0x31 })
        );
    }

    #[test]
    fn playback_ending_does_not_leak_a_release_or_invent_a_command() {
        let mut input = SessionInput::default();
        for (event, active) in [
            (KeyDown { vk: 0x0d }, true),
            (PointerDown { x: 1, y: 1 }, true),
            (PointerMove { x: 2, y: 2 }, false),
            (PointerUp { x: 2, y: 2 }, false),
            (KeyUp { vk: 0x0d }, false),
        ] {
            assert_eq!(input.accept(event, active), None);
        }
        assert!(input.commands.is_empty());
        let next = PointerDown { x: 3, y: 4 };
        assert_eq!(input.accept(next, false), Some(next));
    }

    #[test]
    fn ui_and_guest_media_commands_share_one_ordered_batch() {
        let mut input = SessionInput::default();
        input.command(Rewind);
        assert!(input.accept(KeyDown { vk: 0x0d }, true).is_none());
        assert!(input.accept(KeyUp { vk: 0x0d }, true).is_none());
        input.command(Forward);
        assert_eq!(input.commands, [Rewind, TogglePause, Forward]);
        let mut state = pocket_core::kernel::test_support::fresh_kernel();
        assert!(input.apply_media(&mut state));
        assert!(!input.apply_media(&mut state));
    }

    #[test]
    fn geofence_repeats_reach_the_guest_but_only_presses_request_a_fix() {
        let mut input = SessionInput::default();
        let mut pending = VecDeque::new();
        let down = KeyDown { vk: 0x73 };
        let up = KeyUp { vk: 0x73 };
        let events = [up, down, down, KeyDown { vk: 0x20 }, up, down, up];
        assert_eq!(
            events.map(|event| input.enqueue(event, &mut pending)),
            [false, true, false, false, false, true, false]
        );
        assert_eq!(pending, events);
    }

    #[test]
    fn foreground_change_resets_motion_without_rearming_a_held_button() {
        let mut input = SessionInput::default();
        let mut pending = VecDeque::new();
        let down = KeyDown { vk: 0x73 };
        assert!(input.enqueue(down, &mut pending));
        input.reset_motion();
        assert!(!input.enqueue(down, &mut pending));
        assert!(SessionInput::default().enqueue(down, &mut pending));
    }

    #[test]
    fn invalid_or_disabled_fix_is_not_advertised_to_the_ui() {
        let service = Service::default();
        service.set_allowed(false);
        let mut config = LauncherConfig {
            gps_fixed_enabled: false,
            gps_fixed_random: false,
            gps_fixed_latitude: 12.0,
            gps_fixed_longitude: 34.0,
            ..Default::default()
        };
        assert_eq!(refresh_gps(None, &service), None);
        assert_eq!(refresh_gps(Some(&config), &service), None);
        config.gps_fixed_enabled = true;
        assert_eq!(refresh_gps(Some(&config), &service), Some((12.0, 34.0)));
        config.gps_fixed_latitude = 91.0;
        assert_eq!(refresh_gps(Some(&config), &service), None);
        assert!(!service.is_enabled());
    }
}
