use super::*;
pub(in crate::app) struct StylusInput {
    keyboard: std::collections::HashSet<String>,
    gamepad: std::collections::HashMap<(usize, String), f32>,
    touch: [f32; 4],
    last: (i16, i16),
    pointer: pocket_library::stylus::StylusPointer,
    clock: Instant,
    tick: Instant,
    editor: Option<StylusEditor>,
    pointer_down_at: Option<(u16, u16)>,
    right_pointer_down_at: Option<(u16, u16)>,
}
impl Default for StylusInput {
    fn default() -> Self {
        Self {
            keyboard: Default::default(),
            gamepad: Default::default(),
            touch: [0.0; 4],
            last: (0, 0),
            pointer: Default::default(),
            clock: Instant::now(),
            tick: Instant::now(),
            editor: None,
            pointer_down_at: None,
            right_pointer_down_at: None,
        }
    }
}
impl StylusInput {
    pub(in crate::app) fn clear_motion(&mut self) {
        self.keyboard.clear();
        self.gamepad.clear();
        self.touch = [0.; 4];
    }

    pub(in crate::app) fn gestures(
        &mut self,
        events: &[egui::Event],
        rect: Rect,
        focused: bool,
        map: impl Fn(Pos2) -> (u16, u16),
    ) -> Vec<crate::desktop_pointer::Stroke> {
        crate::desktop_pointer::gestures(
            events,
            &mut self.pointer_down_at,
            &mut self.right_pointer_down_at,
            rect,
            focused,
            map,
        )
    }
    pub(in crate::app) fn strengths(
        &self,
        config: &pocket_library::stylus::StylusBindings,
    ) -> [f32; 4] {
        let mut strengths = self.touch;

        for (i, strength) in strengths.iter_mut().enumerate() {
            if config.keyboard[i].iter().any(|name| {
                self.keyboard
                    .iter()
                    .any(|k| pocket_library::keybindings::keys_match(k, name))
            }) {
                *strength = 1.0;
            }
            for ((_, name), value) in &self.gamepad {
                if pocket_library::stylus::controller_direction(name) == Some(i) {
                    *strength = strength.max(*value);
                }
            }
        }

        strengths
    }
    pub(in crate::app) fn begin(&mut self) {
        self.pointer = Default::default();
        self.tick = Instant::now();
        self.release_capture();
    }
    pub(in crate::app) fn advance(&mut self, vector: (i16, i16), frame: Option<&FrameSnapshot>) {
        let now = Instant::now();
        let dt = now.duration_since(self.tick).as_secs_f32();
        self.tick = now;
        if let Some(frame) = frame {
            self.pointer
                .advance(vector, dt, (frame.width, frame.height));
        }
    }
    pub(in crate::app) fn release_motion(&mut self) -> bool {
        self.tick = Instant::now();
        self.clear_motion();
        std::mem::take(&mut self.last) != (0, 0)
    }
    pub(in crate::app) fn release_capture(&mut self) {
        self.pointer_down_at = None;
        self.right_pointer_down_at = None;
    }
    pub(in crate::app) fn take_primary(&mut self) -> Option<(u16, u16)> {
        self.pointer_down_at.take()
    }
    pub(in crate::app) fn take_secondary(&mut self) -> Option<(u16, u16)> {
        self.right_pointer_down_at.take()
    }
    pub(in crate::app) fn primary_held(&self) -> bool {
        self.pointer_down_at.is_some()
    }
    pub(in crate::app) fn secondary_held(&self) -> bool {
        self.right_pointer_down_at.is_some()
    }
    pub(in crate::app) fn aim(&self) -> (i16, i16) {
        self.last
    }
    pub(in crate::app) fn record_aim(&mut self, vector: (i16, i16)) {
        self.last = vector;
    }
    pub(in crate::app) fn reset_aim(&mut self) {
        self.last = (0, 0);
    }
    pub(in crate::app) fn move_touch(&mut self, offset: Vec2) {
        self.touch = [
            (-offset.y).max(0.),
            offset.y.max(0.),
            (-offset.x).max(0.),
            offset.x.max(0.),
        ];
    }
    pub(in crate::app) fn clear_touch(&mut self) {
        self.touch = [0.; 4];
    }
    pub(in crate::app) fn open_editor(&mut self, editor: StylusEditor) {
        self.editor = Some(editor);
    }
    pub(in crate::app) fn close_editor(&mut self) {
        self.editor = None;
    }
    pub(in crate::app) fn take_editor(&mut self) -> Option<StylusEditor> {
        self.editor.take()
    }
    pub(in crate::app) fn editing(&self) -> bool {
        self.editor.is_some()
    }
    pub(in crate::app) fn editor(&self) -> Option<&StylusEditor> {
        self.editor.as_ref()
    }
    pub(in crate::app) fn editor_mut(&mut self) -> Option<&mut StylusEditor> {
        self.editor.as_mut()
    }
    pub(in crate::app) fn pointer(&self) -> &pocket_library::stylus::StylusPointer {
        &self.pointer
    }
    pub(in crate::app) fn cancel_click(&mut self) {
        self.pointer.cancel_click();
    }
    pub(in crate::app) fn button(&mut self, down: bool) -> bool {
        self.pointer
            .button(down, self.clock.elapsed().as_millis() as u64)
    }
    pub(in crate::app) fn take_tap(&mut self) -> Option<(u16, u16)> {
        self.pointer
            .take_tap(self.clock.elapsed().as_millis() as u64)
    }
    pub(in crate::app) fn press_key(&mut self, key: String) {
        self.keyboard.insert(key);
    }
    pub(in crate::app) fn release_key(&mut self, key: &str) {
        self.keyboard.remove(key);
    }
    pub(in crate::app) fn press_control(&mut self, key: (usize, String), strength: f32) {
        self.gamepad.insert(key, strength);
    }
    pub(in crate::app) fn release_control(&mut self, key: &(usize, String)) {
        self.gamepad.remove(key);
    }
    pub(in crate::app) fn retain_devices(&mut self, devices: &[(usize, String)]) {
        self.gamepad
            .retain(|(id, _), _| devices.iter().any(|(device, _)| device == id));
    }
}
#[test]
fn focus_loss_neutralizes_all_three_sources_only_once() {
    let mut s = StylusInput::default();
    s.press_control((2, "DPadUp".into()), 0.7);
    s.press_key("X".into());
    s.move_touch(Vec2::new(0.7, 0.2));
    s.record_aim((5, -3));
    assert!(s.release_motion());
    assert!(!s.release_motion());
    assert_eq!(s.strengths(&Default::default()), [0.; 4]);
    assert!(s.keyboard.is_empty() && s.gamepad.is_empty());
}
