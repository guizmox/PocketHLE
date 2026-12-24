use super::*;
#[derive(Default)]
pub(in crate::app) struct Gamepads {
    devices: Vec<(usize, String)>,
    selected: Option<usize>,
    held: std::collections::HashMap<(usize, String), u16>,
    error: Option<String>,
    menu_press: Option<(usize, Instant)>,
    view_press: Option<(usize, Instant)>,
    host_press: std::collections::HashMap<(usize, String), Instant>,
}
/// The UI applies the effects only after the device list and bindings agree.
pub(in crate::app) struct DeviceChange {
    pub(in crate::app) selection_missing: bool,
    pub(in crate::app) lost_selection: bool,
    pub(in crate::app) disconnected: Vec<usize>,
    pub(in crate::app) released: Vec<ReleasedControl>,
}

pub(in crate::app) struct ReleasedControl {
    pub(in crate::app) key: (usize, String),
    pub(in crate::app) vk: Option<u16>,
}

impl Gamepads {
    /// A key can be held by two physical controls at the same time.
    pub(in crate::app) fn release(&mut self, key: &(usize, String)) -> Option<u16> {
        let vk = self.held.remove(key)?;
        (!self.held.values().any(|other| *other == vk)).then_some(vk)
    }

    pub(in crate::app) fn connected(&self) -> bool {
        !self.devices.is_empty()
    }

    pub(in crate::app) fn choose(&mut self, ui: &mut egui::Ui) -> Option<Vec<ReleasedControl>> {
        let old = self.selected;
        crate::controller_ui::ComboBox::from_id_source("selected_controller")
            .selected_text(
                self.devices
                    .iter()
                    .find(|(id, _)| Some(*id) == old)
                    .map(|(_, name)| name.as_str())
                    .unwrap_or("Controller"),
            )
            .show_ui(ui, |ui| {
                for (id, name) in &self.devices {
                    crate::controller_ui::selectable_value(ui, &mut self.selected, Some(*id), name);
                }
            });
        (old != self.selected).then(|| {
            self.reset_shortcuts();
            self.release_matching(|_| true)
        })
    }

    fn release_matching(&mut self, remove: impl Fn(usize) -> bool) -> Vec<ReleasedControl> {
        let keys: Vec<_> = self
            .held
            .keys()
            .filter(|(id, _)| remove(*id))
            .cloned()
            .collect();
        keys.into_iter()
            .map(|key| ReleasedControl {
                vk: self.release(&key),
                key,
            })
            .collect()
    }

    pub(in crate::app) fn reconcile(&mut self, devices: Vec<(usize, String)>) -> DeviceChange {
        let present = |id: usize| devices.iter().any(|(device, _)| *device == id);
        let selection_missing = !self.selected.is_some_and(present);
        let lost_selection = selection_missing && self.selected.is_some();
        let disconnected = self
            .devices
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !present(*id))
            .collect();
        self.reset_shortcuts();
        self.host_press.retain(|(id, _), _| present(*id));
        let released = self.release_matching(|id| !present(id));
        if selection_missing {
            self.selected = devices.first().map(|(id, _)| *id);
        }
        self.devices = devices;
        DeviceChange {
            selection_missing,
            lost_selection,
            disconnected,
            released,
        }
    }
    pub(in crate::app) fn devices(&self) -> &[(usize, String)] {
        &self.devices
    }
    pub(in crate::app) fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub(in crate::app) fn take_view(&mut self) -> Option<(usize, Instant)> {
        self.view_press.take()
    }
    pub(in crate::app) fn take_menu(&mut self) -> Option<(usize, Instant)> {
        self.menu_press.take()
    }
    pub(in crate::app) fn view_press(&self) -> Option<(usize, Instant)> {
        self.view_press
    }
    pub(in crate::app) fn menu_press(&self) -> Option<(usize, Instant)> {
        self.menu_press
    }
    pub(in crate::app) fn press_view(&mut self, device: usize) {
        self.view_press = Some((device, Instant::now()));
    }
    pub(in crate::app) fn press_menu(&mut self, device: usize) {
        self.menu_press.get_or_insert((device, Instant::now()));
    }
    pub(in crate::app) fn restore_view_press(&mut self, press: Option<(usize, Instant)>) {
        self.view_press = press;
    }
    fn reset_shortcuts(&mut self) {
        self.menu_press = None;
        self.view_press = None;
    }
    pub(in crate::app) fn host_down(&mut self, key: (usize, String)) {
        self.host_press.entry(key).or_insert_with(Instant::now);
    }
    pub(in crate::app) fn host_up(&mut self, key: &(usize, String)) -> Option<Instant> {
        self.host_press.remove(key)
    }
    pub(in crate::app) fn clear_host(&mut self) {
        self.host_press.clear();
    }
    pub(in crate::app) fn report_error(&mut self, error: String) {
        self.error = Some(error);
    }
    pub(in crate::app) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub(in crate::app) fn release_all(&mut self) {
        self.reset_shortcuts();
        self.held.clear();
    }
    pub(in crate::app) fn hold(&mut self, device: usize, control: String, vk: u16) {
        self.held.insert((device, control), vk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_bindings_release_only_the_last_control() {
        let mut pad = Gamepads::default();
        let a = (1, "South".to_string());
        let b = (2, "North".to_string());
        pad.held.insert(a.clone(), 42);
        pad.held.insert(b.clone(), 42);
        assert_eq!(pad.release(&a), None);
        assert_eq!(pad.release(&b), Some(42));
        assert_eq!(pad.release(&b), None);
    }
    #[test]
    fn disconnect_preserves_a_shared_guest_key_until_the_last_release() {
        let mut p = Gamepads::default();
        p.reconcile(vec![(1, "a".into()), (2, "b".into())]);
        p.hold(1, "X".into(), 9);
        p.hold(2, "Y".into(), 9);
        p.press_menu(1);
        p.host_down((1, "X".into()));
        let devices = vec![(2, "b".into())];
        let change = p.reconcile(devices);
        assert!(change.lost_selection);
        assert_eq!(change.disconnected, vec![1]);
        let gone = change.released;
        assert_eq!(p.selected(), Some(2));
        assert!(p.menu_press().is_none());
        assert_eq!(gone.len(), 1);
        assert!(p.host_up(&gone[0].key).is_none());
        assert_eq!(gone[0].vk, None);
        assert_eq!(p.release(&(2, "Y".into())), Some(9));
    }

    #[test]
    fn simultaneous_disconnect_releases_one_shared_key_exactly_once() {
        let mut p = Gamepads::default();
        p.reconcile(vec![(1, "a".into()), (2, "b".into())]);
        p.hold(1, "X".into(), 9);
        p.hold(2, "Y".into(), 9);
        let change = p.reconcile(Vec::new());
        assert_eq!(change.released.len(), 2);
        assert_eq!(
            change
                .released
                .iter()
                .filter_map(|c| c.vk)
                .collect::<Vec<_>>(),
            [9]
        );
        assert!(p.reconcile(Vec::new()).released.is_empty());
        assert_eq!(p.selected(), None);
    }
}
