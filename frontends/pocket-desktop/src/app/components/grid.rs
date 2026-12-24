use super::*;
use pocket_library::stylus_grid::{StylusGrid, TouchAction};
#[derive(Default)]
pub(in crate::app) struct GridSession {
    launch_confirmation: bool,
    preview: bool,
    dirty: bool,
    live: bool,
    launch_id: Option<String>,
    chords: [bool; 6],
    router: GridRouter,
    modifiers: [bool; 4],
}
impl GridSession {
    /// A preview is scoped to the requested launch, even when CE disables it.
    pub(in crate::app) fn begin(&mut self, id: &str, windows_ce: bool) {
        let requested = self.launch_id.take();
        self.live = !windows_ce && requested.as_deref() == Some(id);
    }

    pub(in crate::app) fn live(&self) -> bool {
        self.live
    }
    pub(in crate::app) fn dirty(&self) -> bool {
        self.dirty
    }
    pub(in crate::app) fn preview(&self) -> bool {
        self.preview
    }
    pub(in crate::app) fn show_preview(&mut self, visible: bool) {
        self.preview = visible;
    }
    pub(in crate::app) fn launch_confirmation(&self) -> bool {
        self.launch_confirmation
    }
    pub(in crate::app) fn dismiss_confirmation(&mut self) {
        self.launch_confirmation = false;
    }
    pub(in crate::app) fn confirm_launch(&mut self) {
        self.launch_confirmation = true;
    }
    pub(in crate::app) fn request_launch(&mut self, id: String) {
        self.launch_id = Some(id);
    }
    pub(in crate::app) fn mark_dirty(&mut self) {
        self.dirty = true;
    }
    pub(in crate::app) fn mark_saved(&mut self) {
        self.dirty = false;
    }
    pub(in crate::app) fn stop_live(&mut self) {
        self.live = false;
    }
    pub(in crate::app) fn prepare_launch(&mut self) {
        self.live = false;
        self.chords = [false; 6];
    }
    pub(in crate::app) fn leave_game(&mut self) {
        self.prepare_launch();
        self.preview = false;
        self.launch_id = None;
    }
    pub(in crate::app) fn chord_pressed(&mut self, index: usize, down: bool) -> bool {
        let held = std::mem::replace(&mut self.chords[index], down);
        down && !held && self.chords[index ^ 1]
    }
    pub(in crate::app) fn modifier_edges(
        &mut self,
        now: [bool; 4],
        editor: Option<&mut [bool; 4]>,
    ) -> Vec<(HostInput, bool)> {
        let previous = std::mem::replace(editor.unwrap_or(&mut self.modifiers), now);
        ["Shift", "Ctrl", "Alt", "Command"]
            .into_iter()
            .enumerate()
            .filter(|(i, _)| now[*i] != previous[*i])
            .map(|(i, name)| (HostInput::Keyboard(name.into()), now[i]))
            .collect()
    }
    pub(in crate::app) fn reset_modifiers(&mut self) {
        self.modifiers = [false; 4];
    }
    pub(in crate::app) fn routing(&self) -> bool {
        self.router.active()
    }
    pub(in crate::app) fn cancel(&mut self) -> Option<TouchAction> {
        self.router.cancel()
    }
    pub(in crate::app) fn route(
        &mut self,
        grid: &StylusGrid,
        input: HostInput,
        down: bool,
        fullscreen: Option<&str>,
    ) -> (bool, Option<TouchAction>) {
        self.router.input(grid, input, down, fullscreen)
    }
    /// Hysteresis prevents stick noise around the activation threshold from repeating taps.
    pub(in crate::app) fn axis_pressed(&self, input: &HostInput, strength: f32) -> bool {
        strength >= if self.router.held(input) { 0.14 } else { 0.18 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grid_preview_cannot_leak_to_a_later_launch() {
        for (target, ce, expected) in [
            ("game", false, true),
            ("game", true, false),
            ("other", false, false),
        ] {
            let mut session = GridSession {
                launch_id: Some("game".into()),
                ..Default::default()
            };
            session.begin(target, ce);
            assert_eq!(session.live, expected);
            session.begin("game", false);
            assert!(!session.live);
        }
    }
    #[test]
    fn chord_activates_once_and_cannot_cross_sessions() {
        let mut g = GridSession::default();
        assert!(!g.chord_pressed(0, true));
        assert!(g.chord_pressed(1, true));
        assert!(!g.chord_pressed(1, true));
        g.request_launch("first".into());
        g.show_preview(true);
        g.leave_game();
        g.begin("first", false);
        assert!(!g.live());
        assert!(!g.preview());
        assert!(!g.chord_pressed(1, true));
    }

    #[test]
    fn editor_modifiers_do_not_consume_game_edges() {
        let mut g = GridSession::default();
        let mut editor = [false; 4];
        let shift = [true, false, false, false];
        assert_eq!(g.modifier_edges(shift, Some(&mut editor)).len(), 1);
        assert!(g.modifier_edges(shift, Some(&mut editor)).is_empty());
        assert_eq!(g.modifier_edges(shift, None).len(), 1);
        assert_eq!(g.modifier_edges([false; 4], None).len(), 1);
        assert_eq!(editor, shift);
    }
}
