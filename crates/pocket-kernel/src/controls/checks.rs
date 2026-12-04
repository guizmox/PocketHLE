//! One check-state owner for messages, DDX, pointer/keyboard input and snapshots.
use super::*;
use std::collections::HashSet;
impl ChildWindow {
    pub fn check_state(&self) -> u32 {
        if self.indeterminate {
            2
        } else {
            u32::from(self.checked)
        }
    }
    pub fn set_check_state(&mut self, value: u32) {
        let max = match self.button_type() {
            Some(BS_3STATE | BS_AUTO3STATE) => 2,
            Some(BS_CHECKBOX | BS_AUTOCHECKBOX | BS_RADIOBUTTON | BS_AUTORADIOBUTTON) => 1,
            _ => 0,
        };
        let value = value.min(max);
        self.checked = value != 0;
        self.indeterminate = value == 2;
    }
    pub(super) fn advance_check(&mut self) {
        let modulus = if self.button_type() == Some(BS_AUTO3STATE) {
            3
        } else {
            2
        };
        self.set_check_state((self.check_state() + 1) % modulus);
    }
}
impl Controls {
    /// BS_AUTORADIOBUTTON selects one radio in its WS_GROUP sibling group.
    /// A second click must keep it selected. Plain radio styles remain owned
    /// by the application's BM_SETCHECK / CheckRadioButton handling.
    pub(super) fn activate_auto_check(&mut self, hwnd: u32) {
        let Some(child) = self.get(hwnd) else {
            return;
        };
        if child.button_type() != Some(BS_AUTORADIOBUTTON) {
            if child.is_auto_check() {
                self.get_mut(hwnd).unwrap().advance_check();
            }
            return;
        }
        let parent = child.parent;
        let siblings: Vec<_> = self
            .children
            .iter()
            .enumerate()
            .filter_map(|(index, child)| (child.parent == parent).then_some(index))
            .collect();
        let selected = siblings
            .iter()
            .position(|&i| self.children[i].hwnd == hwnd)
            .unwrap();
        let first = (0..=selected)
            .rev()
            .find(|&i| self.children[siblings[i]].style & 0x20000 != 0)
            .unwrap_or(0);
        let end = (selected + 1..siblings.len())
            .find(|&i| self.children[siblings[i]].style & 0x20000 != 0)
            .unwrap_or(siblings.len());
        for &index in &siblings[first..end] {
            let radio = &mut self.children[index];
            if matches!(
                radio.button_type(),
                Some(BS_RADIOBUTTON | BS_AUTORADIOBUTTON)
            ) {
                radio.set_check_state(u32::from(radio.hwnd == hwnd));
            }
        }
    }

    pub fn snapshot_checks(&self) -> HashSet<u32> {
        self.children
            .iter()
            .filter(|c| c.indeterminate)
            .map(|c| c.hwnd)
            .collect()
    }
    pub fn validate_checks(&self, checks: &HashSet<u32>) -> Result<(), String> {
        if checks.iter().any(|h| {
            self.get(*h).is_none_or(|c| {
                !c.checked || !matches!(c.button_type(), Some(BS_3STATE | BS_AUTO3STATE))
            })
        }) {
            return Err("checkpoint indeterminate state has no matching three-state button".into());
        }
        Ok(())
    }
    pub fn restore_checks(&mut self, checks: HashSet<u32>) {
        for child in &mut self.children {
            child.indeterminate = checks.contains(&child.hwnd);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_three_state_cycles_match_for_keyboard_and_pointer_and_manual_checks_do_not_toggle()
    {
        let mut c = Controls::default();
        let h = c.create(
            7,
            ControlClass::Button,
            1,
            "".into(),
            0x50000006,
            0,
            0,
            40,
            20,
        );
        c.focus = h;
        for value in [1, 2, 0, 1] {
            c.key_down(0x20);
            assert_eq!(c.get(h).unwrap().check_state(), value);
        }
        c.pointer_down(4, 4);
        c.pointer_up(4, 4);
        assert_eq!(c.get(h).unwrap().check_state(), 2);
        let states = c.snapshot_checks();
        assert!(c.validate_checks(&states).is_ok());
        let bytes = serde_json::to_vec(&c).unwrap();
        let mut restored: Controls = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored.get(h).unwrap().check_state(), 1);
        restored.restore_checks(states);
        assert_eq!(restored.get(h).unwrap().check_state(), 2);
        restored.get_mut(h).unwrap().style = 0x50000002;
        assert!(restored
            .validate_checks(&restored.snapshot_checks())
            .is_err());
        restored.get_mut(h).unwrap().set_check_state(2);
        assert_eq!(restored.get(h).unwrap().check_state(), 1);
        restored.focus = h;
        restored.key_down(0x20);
        assert_eq!(restored.get(h).unwrap().check_state(), 1);
    }
}

#[cfg(test)]
mod radio_group_tests {
    use super::*;

    #[test]
    fn pointer_and_keyboard_select_exactly_one_year_without_changing_other_groups() {
        let mut controls = Controls::default();
        let mut radios = Vec::new();
        for (index, id) in [21, 7, 42, 105, 91, 13, 77].into_iter().enumerate() {
            let style = 0x50000009 | if matches!(index, 0 | 3) { 0x20000 } else { 0 };
            radios.push(controls.create(
                7,
                ControlClass::Button,
                id,
                String::new(),
                style,
                0,
                index as i32 * 20,
                80,
                16,
            ));
        }
        let other = controls.create(
            8,
            ControlClass::Button,
            105,
            String::new(),
            0x50020009,
            100,
            0,
            60,
            16,
        );
        controls.get_mut(other).unwrap().set_check_state(1);
        controls.get_mut(radios[0]).unwrap().set_check_state(1);
        controls.get_mut(radios[3]).unwrap().set_check_state(1);
        for (index, pointer) in [(4, true), (5, false), (6, true), (6, false), (3, true)] {
            let hwnd = radios[index];
            let action = if pointer {
                controls.pointer_down(5, index as i32 * 20 + 5);
                controls.pointer_up(5, index as i32 * 20 + 5)
            } else {
                controls.focus = hwnd;
                controls.key_down(0x20)
            };
            assert!(matches!(action, Some(ControlAction::Clicked { hwnd: h, .. }) if h == hwnd));
            for (position, &radio) in radios.iter().enumerate().skip(3) {
                assert_eq!(controls.get(radio).unwrap().checked, position == index);
            }
            assert!(controls.get(radios[0]).unwrap().checked);
            assert!(controls.get(other).unwrap().checked);
        }
        let bytes = serde_json::to_vec(&controls).unwrap();
        let mut restored: Controls = serde_json::from_slice(&bytes).unwrap();
        restored.focus = radios[5];
        restored.key_down(0x20);
        assert!(!restored.get(radios[3]).unwrap().checked);
        assert!(restored.get(radios[5]).unwrap().checked);
    }

    #[test]
    fn unchecking_a_radio_erases_its_dot_on_the_same_surface() {
        let mut controls = Controls::default();
        let radio = controls.create(
            7,
            ControlClass::Button,
            1,
            String::new(),
            0x50000009,
            2,
            2,
            30,
            12,
        );
        let mut frame = crate::Framebuffer::new(40, 20);
        let child = controls.get_mut(radio).unwrap();
        child.set_check_state(1);
        child.render(&mut crate::gdi::Surface::Screen(&mut frame), false);
        let offset = (8 * 40 + 8) * 2;
        assert_eq!(&frame.pixels[offset..offset + 2], &0u16.to_le_bytes());
        child.set_check_state(0);
        child.render(&mut crate::gdi::Surface::Screen(&mut frame), false);
        assert_eq!(&frame.pixels[offset..offset + 2], &0xffffu16.to_le_bytes());
    }
}
