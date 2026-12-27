//! Transient title filter. Let egui handle editing, selection and pasted text.
use egui::{Event, Key, TextEdit, Ui};

pub(super) fn field(ui: &mut Ui, query: &mut String) -> bool {
    let id = ui.make_persistent_id("library_search");
    let active = ui.is_enabled() && !ui.memory(|m| m.any_popup_open());
    if !active {
        ui.memory_mut(|m| m.surrender_focus(id));
    }
    let mut changed = crate::controller_ui::apply_keyboard_edit(ui, id, query);
    if active && ui.input(|i| i.focused) {
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            changed = !query.is_empty();
            query.clear();
            ui.memory_mut(|m| m.surrender_focus(id));
        } else if ui.input(|i| {
            i.events.iter().any(|e| match e {
                Event::Text(s) | Event::Paste(s) => !s.trim().is_empty() || !query.is_empty(),
                Event::Key {
                    key: Key::Backspace,
                    pressed: true,
                    ..
                } => !query.is_empty(),
                _ => false,
            })
        }) {
            // Focus before TextEdit reads this frame, including the very first letter.
            ui.memory_mut(|m| m.request_focus(id));
        }
    }
    let width = (ui.available_width() - 115.0).clamp(70.0, 320.0);
    changed |= ui
        .add_enabled(
            active,
            TextEdit::singleline(query)
                .id(id)
                .desired_width(width)
                .hint_text("Type to filter games…"),
        )
        .changed();
    if !query.is_empty() && ui.add_enabled(active, egui::Button::new("Clear")).clicked() {
        query.clear();
        changed = true;
    }
    changed
}

pub(super) fn filter<'a>(indices: &mut Vec<usize>, query: &str, title: impl Fn(usize) -> &'a str) {
    let needle = query.trim().to_lowercase();
    if !needle.is_empty() {
        indices.retain(|&i| title(i).to_lowercase().contains(&needle));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrows_without_changing_card_indices_or_order() {
        let titles = ["Asphalt", "Cubis", "Game Pass", "Élan"];
        for (query, expected) in [
            ("a", vec![2, 0, 3]),
            ("AS", vec![2, 0]),
            ("asp", vec![0]),
            ("éL", vec![3]),
            ("zz", vec![]),
            ("", vec![2, 0, 3]),
        ] {
            let mut cards = vec![2, 0, 3];
            filter(&mut cards, query, |i| titles[i]);
            assert_eq!(cards, expected);
        }
    }

    #[test]
    fn typing_filters_immediately_and_respects_disabled_library() {
        let ctx = egui::Context::default();
        let mut query = String::new();
        let mut frame = |event, enabled| {
            let input = egui::RawInput {
                events: vec![event],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_enabled(enabled);
                    field(ui, &mut query);
                });
            });
            query.clone()
        };
        let press = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        assert_eq!(frame(Event::Text("A".into()), true), "A");
        assert_eq!(frame(Event::Text("s".into()), true), "As");
        assert_eq!(frame(press(Key::Backspace), true), "A");
        assert_eq!(frame(Event::Text("x".into()), false), "A");
        assert_eq!(frame(Event::Paste("bc".into()), true), "Abc");
        assert_eq!(frame(press(Key::Escape), true), "");
    }
}
