//! Launcher-owned confirmation: gamepad and keyboard input never leaves egui.
use egui::{Context, Key};

pub struct Prompt {
    pub id: String,
    pub name: String,
    pub selected_remove: bool,
}
/// Both deletion dialogs open on Cancel. A cancellation wins the entire frame.
pub fn deletion_choice(selected: &mut bool, actions: &[String]) -> Option<bool> {
    let mut result = None;
    for action in actions {
        match action.as_str() {
            "North" => return Some(false),
            "DPadUp" | "LeftStickUp" => *selected = false,
            "DPadDown" | "LeftStickDown" => *selected = true,
            "South" if result.is_none() => result = Some(*selected),
            _ => {}
        }
    }
    result
}

pub const DELETE_HINT: &str = "↑↓: choose   {South}: select   {North}: cancel";

impl Prompt {
    pub fn show(&mut self, ctx: &Context, actions: &[String]) -> Option<bool> {
        let choice = deletion_choice(&mut self.selected_remove, actions);
        let mut confirm = choice == Some(true) || ctx.input(|i| i.key_pressed(Key::Enter));
        let mut cancel = choice == Some(false) || ctx.input(|i| i.key_pressed(Key::Escape));
        crate::controller_ui::claim_modal_input(ctx);
        egui::CentralPanel::default().show(ctx, |_| {});
        let mut open = true;
        egui::Window::new("Remove application?")
            .id(egui::Id::new("remove_game_confirmation"))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .default_width(400.0)
            .max_width((ctx.screen_rect().width() - 32.0).max(100.0))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(format!("Remove {} from the library?", self.name));
                ui.label("This permanently deletes its installed files, saves and settings.");
                ui.label(crate::controller_labels::text(ctx, DELETE_HINT));
                cancel |= ui
                    .selectable_label(!self.selected_remove, "Cancel")
                    .clicked();
                confirm |= ui
                    .selectable_label(self.selected_remove, "Remove")
                    .clicked();
                ui.weak("Keyboard: Enter to remove · Escape to cancel");
            });
        if cancel || !open {
            Some(false)
        } else if confirm {
            Some(true)
        } else {
            None
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn removal_waits_for_explicit_confirmation_and_cancel_wins() {
        for (actions, expected) in [
            (vec![], None),
            (vec!["South".into()], Some(false)),
            (vec!["DPadDown".into(), "South".into()], Some(true)),
            (
                vec!["LeftStickDown".into(), "DPadUp".into(), "South".into()],
                Some(false),
            ),
            (
                vec!["DPadDown".into(), "South".into(), "North".into()],
                Some(false),
            ),
            (vec!["North".into()], Some(false)),
            (vec!["South".into(), "North".into()], Some(false)),
        ] {
            let ctx = Context::default();
            let mut prompt = Prompt {
                selected_remove: false,
                id: "game".into(),
                name: "PocketPC or Gizmondo game".into(),
            };
            let _ = ctx.run(Default::default(), |ctx| {
                assert_eq!(prompt.show(ctx, &actions), expected)
            });
        }
    }
    #[test]
    fn enter_confirms_escape_cancels_and_escape_wins_together() {
        for (keys, expected) in [
            (vec![Key::Enter], true),
            (vec![Key::Escape], false),
            (vec![Key::Enter, Key::Escape], false),
        ] {
            let ctx = Context::default();
            let raw = egui::RawInput {
                events: keys
                    .into_iter()
                    .map(|key| egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Default::default(),
                    })
                    .collect(),
                ..Default::default()
            };
            let mut prompt = Prompt {
                selected_remove: false,
                id: "game".into(),
                name: "Game".into(),
            };
            let _ = ctx.run(raw, |ctx| assert_eq!(prompt.show(ctx, &[]), Some(expected)));
        }
    }
}
