//! Optional PocketPC logical-button conversion to a Windows Mobile phone keypad.
//! Applied after host shortcuts, touch routing and action/application bank swaps.
//! These are guest key codes: star/pound must not invoke host F8/F9 shortcuts.

const BUTTONS: [(u16, u16, &str); 11] = [
    (0x09, 0x70, "F1"),
    (0x1b, 0x71, "F2"),
    (0x72, 0x35, "5"),
    (0xc1, 0x31, "1"),
    (0xc2, 0x33, "3"),
    (0xc3, 0x37, "7"),
    (0xc4, 0x39, "9"),
    (0x11, 0x77, "*"),
    (0x20, 0x78, "#"),
    (0x10, 0x30, "0"),
    (0x0d, 0x0d, "Enter"),
];

/// Convert one logical guest key. Directions and host-command tags are unchanged.
pub fn key(vk: u16) -> u16 {
    BUTTONS
        .iter()
        .find(|&&(source, _, _)| source == vk)
        .map_or(vk, |&(_, destination, _)| destination)
}

/// Label the same logical key, after any action/application bank swap.
pub fn label(vk: u16) -> Option<&'static str> {
    BUTTONS
        .iter()
        .find(|&&(source, _, _)| source == vk)
        .map(|&(_, _, label)| label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::GuestButton;

    #[test]
    fn displayed_phone_labels_match_the_delivered_logical_keys() {
        for (button, expected_key, expected_label) in [
            (GuestButton::Soft1, 0x70, "F1"),
            (GuestButton::Soft2, 0x71, "F2"),
            (GuestButton::Turbo, 0x35, "5"),
            (GuestButton::PocketPcApp1, 0x31, "1"),
            (GuestButton::PocketPcApp2, 0x33, "3"),
            (GuestButton::PocketPcApp3, 0x37, "7"),
            (GuestButton::PocketPcApp4, 0x39, "9"),
            (GuestButton::ButtonA, 0x77, "*"),
            (GuestButton::ButtonB, 0x78, "#"),
            (GuestButton::ButtonC, 0x30, "0"),
            (GuestButton::Action, 0x0d, "Enter"),
        ] {
            assert_eq!(key(button.vk()), expected_key);
            assert_eq!(label(button.vk()), Some(expected_label));
        }
    }
}
