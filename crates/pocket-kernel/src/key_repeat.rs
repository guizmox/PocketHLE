//! One repeat clock for the scheduler, PeekMessage and GetMessage.
//! A peek never advances the round-robin cursor.
use crate::KernelState;

impl KernelState {
    /// How long a key must be held before the guest starts seeing repeats,
    /// in milliseconds.
    ///
    /// This is Windows' own default keyboard delay (`SPI_GETKEYBOARDDELAY`
    /// setting 1), and it has to be that long: JumpyBall steps its level
    /// menu once per `WM_KEYDOWN` and never polls `GetAsyncKeyState`, so
    /// every repeat is another menu row. A deliberate tap — on a keyboard
    /// or on the Android on-screen D-pad — lasts 100-250 ms, which the old
    /// 120 ms delay turned into the two or three rows of overshoot users
    /// reported. Past this point a hold still repeats, which is the only
    /// way a `WM_KEYDOWN`-driven game keeps moving while a key is down.
    pub const KEY_REPEAT_DELAY_MS: u64 = 400;

    /// Interval between repeats once they have started, in milliseconds
    /// (~30 Hz). Matched to the rate a Pocket PC keypad repeats at, and
    /// slower than the 16 ms paint pump so a repeat never crowds out the
    /// frame it is supposed to move something in.
    pub const KEY_REPEAT_INTERVAL_MS: u64 = 33;

    pub fn hold_key(&mut self, vk: u16, now: u64) {
        if let Some(pressed) = self.pressed_keys.get_mut(usize::from(vk)) {
            *pressed = true;
        }
        if !self.held_keys.contains(&vk) {
            self.held_keys.push(vk);
        }
        // Give the newest press a full delay, even during a diagonal.
        let delay = if self.device_settings.enabled {
            self.device_settings.key_repeat_delay_ms
        } else {
            Self::KEY_REPEAT_DELAY_MS
        };
        self.key_repeat_next_ms = Some(now.saturating_add(delay));
        self.key_repeat_cursor = 0;
    }

    pub fn release_key(&mut self, vk: u16) {
        if let Some(pressed) = self.pressed_keys.get_mut(usize::from(vk)) {
            *pressed = false;
        }
        self.held_keys.retain(|&key| key != vk);
        self.key_repeat_cursor = 0;
        if self.held_keys.is_empty() {
            self.key_repeat_next_ms = None;
        }
    }

    pub fn held_keys(&self) -> &[u16] {
        &self.held_keys
    }

    pub fn key_repeat_deadline(&self) -> Option<u64> {
        self.key_repeat_next_ms
            .filter(|_| !self.held_keys.is_empty() && self.controls.is_empty())
    }

    pub fn peek_key_repeat(&self, now: u64) -> Option<u16> {
        if now < self.key_repeat_deadline()? {
            return None;
        }
        self.held_keys.get(self.key_repeat_cursor).copied()
    }

    pub fn take_key_repeat(&mut self, now: u64) -> Option<u16> {
        let key = self.peek_key_repeat(now)?;
        self.key_repeat_cursor += 1;
        if self.key_repeat_cursor == self.held_keys.len() {
            self.key_repeat_cursor = 0;
            // Each held key gets a turn, without catching up missed intervals.
            let interval = if self.device_settings.enabled {
                self.device_settings.key_repeat_interval_ms
            } else {
                Self::KEY_REPEAT_INTERVAL_MS
            };
            self.key_repeat_next_ms = Some(now.saturating_add(interval));
        }
        Some(key)
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::fresh_kernel;
    #[test]
    fn peeking_does_not_consume_or_retime_a_diagonal() {
        let mut k = fresh_kernel();
        k.device_settings.enabled = false;
        k.hold_key(37, 100);
        k.hold_key(38, 150);
        k.hold_key(38, 151);
        assert_eq!(k.held_keys(), &[37, 38]);
        assert_eq!(k.peek_key_repeat(550), None);
        for key in [37, 38] {
            assert_eq!(k.peek_key_repeat(800), Some(key));
            assert_eq!(k.peek_key_repeat(800), Some(key));
            assert_eq!(k.take_key_repeat(800), Some(key));
        }
        assert_eq!(k.key_repeat_deadline(), Some(833));
        k.release_key(37);
        assert!(!k.pressed_keys[37]);
        assert_eq!(k.take_key_repeat(833), Some(38));
        k.release_key(38);
        assert_eq!(k.key_repeat_deadline(), None);
        assert_eq!(k.peek_key_repeat(u64::MAX), None);
    }

    #[test]
    fn device_timing_survives_partial_release_and_clock_saturation() {
        let mut k = fresh_kernel();
        k.device_settings.enabled = true;
        k.device_settings.key_repeat_delay_ms = 175;
        k.device_settings.key_repeat_interval_ms = 20;
        k.hold_key(1, 1);
        k.hold_key(300, 2);
        assert_eq!(k.take_key_repeat(177), Some(1));
        k.release_key(1);
        assert_eq!(k.take_key_repeat(177), Some(300));
        assert_eq!(k.key_repeat_deadline(), Some(197));
        k.hold_key(37, u64::MAX - 1);
        assert_eq!(k.key_repeat_deadline(), Some(u64::MAX));
    }
}
