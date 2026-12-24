//! A guest key is held until the last physical or synthetic source releases it.
use std::collections::{BTreeSet, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InputSource {
    Keyboard,
    Pointer,
    Gamepad,
    Gesture,
}

#[derive(Debug, Default)]
pub(super) struct HeldButtons {
    // A key and its text may arrive in consecutive egui frames.
    pub(super) pending_translation: Option<u16>,
    sources: [HashSet<u16>; 4],
}

impl HeldButtons {
    /// Only the first press is visible to the guest.
    pub(super) fn press(&mut self, source: InputSource, vk: u16) -> bool {
        let held = self.is_held(vk);
        self.sources[source as usize].insert(vk);
        !held
    }

    pub(super) fn release(&mut self, source: InputSource, vk: u16) -> bool {
        self.sources[source as usize].remove(&vk) && !self.is_held(vk)
    }

    pub(super) fn is_held(&self, vk: u16) -> bool {
        self.sources.iter().any(|keys| keys.contains(&vk))
    }

    pub(super) fn is_held_by(&self, source: InputSource, vk: u16) -> bool {
        self.sources[source as usize].contains(&vk)
    }

    /// Recording starts with physical holds only, in the original source order.
    pub(super) fn physical_keys(&self) -> impl Iterator<Item = &u16> {
        use InputSource::*;
        [Keyboard, Pointer, Gamepad]
            .into_iter()
            .flat_map(|source| self.sources[source as usize].iter())
    }

    pub(super) fn drain_all(&mut self) -> Vec<u16> {
        self.pending_translation = None;
        self.sources
            .iter_mut()
            .flat_map(HashSet::drain)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

// TranslateMessage generates WM_CHAR for these guest keydowns.
// Keep paste, composed text and characters with no matching key event intact.
pub(super) fn translated_key_text(vk: u16, text: &str) -> bool {
    // Number-row keys are normalized by physical position, so their text
    // can be a different character (e.g. AZERTY 2 produces é). Outside an
    // editor the guest owns that translation. Editors receive text only.
    match vk {
        0x30..=0x39 => text.chars().count() == 1,
        0x20 | 0x41..=0x5a => {
            text.len() == 1 && u16::from(text.as_bytes()[0].to_ascii_uppercase()) == vk
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use InputSource::*;

    #[test]
    fn only_first_press_and_last_release_reach_the_guest() {
        let sources = [Keyboard, Pointer, Gamepad, Gesture];
        for mask in 0..16 {
            for source in sources {
                let mut held = HeldButtons::default();
                for owner in sources {
                    if mask & (1 << owner as usize) != 0 {
                        held.press(owner, 42);
                    }
                }
                assert_eq!(held.press(source, 42), mask == 0);
                assert!(!held.press(source, 42));
                assert!(held.is_held_by(source, 42));
                assert_eq!(
                    held.release(source, 42),
                    mask & !(1 << source as usize) == 0
                );
                assert!(!held.release(source, 42));
                assert!(!held.is_held_by(source, 42));
            }
        }
    }

    #[test]
    fn focus_loss_clears_all_owners_and_pending_text() {
        let mut held = HeldButtons {
            pending_translation: Some(65),
            ..Default::default()
        };
        for source in [Gesture, Keyboard, Gamepad, Pointer] {
            held.press(source, 65);
        }
        held.press(Gesture, 32);
        assert_eq!(held.drain_all(), vec![32, 65]);
        assert!(held.drain_all().is_empty());
        assert_eq!(held.pending_translation, None);
        assert!(held.press(Pointer, 65));
    }

    #[test]
    fn recording_sees_physical_owners_but_not_synthetic_gestures() {
        let mut held = HeldButtons::default();
        held.press(Gesture, 4);
        held.press(Gamepad, 3);
        held.press(Pointer, 1);
        held.press(Keyboard, 1);
        assert_eq!(
            held.physical_keys().copied().collect::<Vec<_>>(),
            vec![1, 1, 3]
        );
    }

    #[test]
    fn translated_text_leaves_paste_and_composed_letters_intact() {
        assert!(translated_key_text(0x32, "é"));
        assert!(translated_key_text(0x56, "v"));
        assert!(!translated_key_text(0x45, "é"));
        assert!(!translated_key_text(0x56, "version"));
        assert!(!translated_key_text(0x56, ""));
    }
}
