//! Colors setup. Only an explicit start commits the editable draft.
use super::*;
use pocket_library::ColorsLanguage;

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Start,
    Cancel,
    Unlock,
}

fn controller(
    inputs: &mut ColorsInputs<'_>,
    languages: &[ColorsLanguage],
    draft: &mut LauncherConfig,
) -> Option<Command> {
    let events = inputs.actions.drain(..);
    if inputs.busy {
        return None;
    }
    for control in events {
        match control.as_str() {
            "South" => return Some(Command::Start),
            "East" => return Some(Command::Cancel),
            "West" if !inputs.running => return Some(Command::Unlock),
            direction if languages.len() > 1 && crate::deck_navigation::is_direction(direction) => {
                let index = languages
                    .iter()
                    .position(|l| l.id == draft.colors_language)
                    .unwrap_or(0);
                if let Some(next) =
                    crate::deck_navigation::next_index(index, languages.len(), 1, direction)
                {
                    draft.colors_language = languages[next].id.to_owned();
                }
            }
            _ => {}
        }
    }
    None
}

fn gps_options(ui: &mut egui::Ui, draft: &mut LauncherConfig) {
    crate::controller_ui::checkbox(ui, &mut draft.gps_fixed_enabled, "Fake GPS")
        .on_hover_text("Use a simulated position instead of host location.");
    ui.add_enabled_ui(draft.gps_fixed_enabled, |ui| {
        crate::controller_ui::ComboBox::from_id_source("simulated_gps_mode")
            .selected_text(if draft.gps_fixed_random {
                "Near Eiffel Tower (within 800 m)"
            } else {
                "Manual coordinates"
            })
            .show_ui(ui, |ui| {
                crate::controller_ui::selectable_value(
                    ui,
                    &mut draft.gps_fixed_random,
                    true,
                    "Near Eiffel Tower (within 800 m)",
                );
                crate::controller_ui::selectable_value(
                    ui,
                    &mut draft.gps_fixed_random,
                    false,
                    "Manual coordinates",
                );
            });
        if draft.gps_fixed_enabled && draft.gps_fixed_random {
            ui.label("Geofence (default 4): choose a new random position while playing.");
        }
        if !draft.gps_fixed_random {
            ui.horizontal(|ui| {
                ui.label("Latitude");
                ui.add(
                    egui::DragValue::new(&mut draft.gps_fixed_latitude)
                        .speed(0.0001)
                        .clamp_range(-90.0..=90.0)
                        .max_decimals(7),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Longitude");
                ui.add(
                    egui::DragValue::new(&mut draft.gps_fixed_longitude)
                        .speed(0.0001)
                        .clamp_range(-180.0..=180.0)
                        .max_decimals(7),
                );
            });
            ui.label("Decimal coordinates: north/east positive, south/west negative.");
        }
        ui.label("The game will use this simulated position instead of host location.");
    });
}

fn show(
    ctx: &egui::Context,
    mut inputs: ColorsInputs<'_>,
    languages: &[ColorsLanguage],
    draft: &mut LauncherConfig,
) -> Option<Command> {
    let mut command = controller(&mut inputs, languages, draft);
    egui::Window::new("Colors startup")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            if inputs.controller {
                let hints = concat!(
                    "{South}: Start • {East}: Back • ",
                    "{West}: Unlock Turf Wars + Tag Editor • D-pad / stick: language"
                );
                ui.label(crate::controller_labels::text(ctx, hints));
            }
            if languages.len() > 1 {
                ui.label("Language");
                for language in languages {
                    ui.radio_value(
                        &mut draft.colors_language,
                        language.id.to_owned(),
                        language.label,
                    );
                }
            } else if let Some(language) = languages.first() {
                ui.label(format!("Language: {}", language.label));
            }
            gps_options(ui, draft);
            ui.separator();
            ui.label("Colors multiplayer server");
            crate::controller_ui::text_edit(ui, &mut draft.colors_server_url, "").on_hover_text(
                "Host, IP or HTTP(S) origin. Leave empty to use the public Colors server.",
            );
            ui.separator();
            let unlock = egui::Button::new("Unlock Turf Wars + Tag Editor");
            if crate::controller_ui::add_enabled(ui, !inputs.busy && !inputs.running, unlock)
                .clicked()
            {
                command = Some(Command::Unlock);
            }
            if inputs.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Unlocking Turf Wars + Tag Editor…");
                });
            }
            for (label, action) in [("Start", Command::Start), ("Cancel", Command::Cancel)] {
                if crate::controller_ui::add_enabled(ui, !inputs.busy, egui::Button::new(label))
                    .clicked()
                {
                    command.get_or_insert(action);
                }
            }
        });
    command
}

fn endpoint(input: &str) -> Option<String> {
    let input = input.trim().trim_end_matches('/');
    let server = if input.is_empty() || input.contains("://") {
        input.to_owned()
    } else {
        format!("http://{input}")
    };
    pocket_core::kernel::internet::State::default()
        .set_colors_endpoint(&server)
        .ok()?;
    Some(server)
}

fn persist(library: &mut Library, draft: &LauncherConfig, server: String) -> Result<(), String> {
    let previous = library.config().clone();
    let config = library.config_mut();
    config.colors_language.clone_from(&draft.colors_language);
    config.gps_fixed_enabled = draft.gps_fixed_enabled;
    config.gps_fixed_random = draft.gps_fixed_random;
    config.gps_fixed_latitude = draft.gps_fixed_latitude;
    config.gps_fixed_longitude = draft.gps_fixed_longitude;
    config.colors_server_url = server;
    library.save_config().map_err(|error| {
        *library.config_mut() = previous;
        format!("Could not save startup options: {error}")
    })
}

impl StartupPrompts {
    pub(in crate::app) fn ui_colors_startup(
        &mut self,
        ctx: &egui::Context,
        inputs: ColorsInputs<'_>,
        library: &mut Library,
    ) -> ColorsAction {
        if let Some((title, message)) = self.colors_notice.clone() {
            let mut close = ctx.input(|input| {
                input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Escape)
            });
            close |= inputs
                .actions
                .iter()
                .any(|control| matches!(control.as_str(), "South" | "East"));
            inputs.actions.clear();
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(message);
                    close |= crate::controller_ui::button(ui, "OK").clicked();
                });
            if close {
                self.colors_notice = None;
            }
            return ColorsAction::Wait;
        }

        let Some((game, languages, draft)) = self.colors.as_mut() else {
            return ColorsAction::Wait;
        };
        match show(ctx, inputs, languages, draft) {
            None => ColorsAction::Wait,
            Some(Command::Unlock) => ColorsAction::Unlock(Box::new(game.clone())),
            Some(Command::Cancel) => {
                self.colors = None;
                ColorsAction::Wait
            }
            Some(Command::Start) => {
                let Some(server) = endpoint(&draft.colors_server_url) else {
                    self.colors_notice = Some((
                        "Colors startup".into(),
                        "Enter a host or HTTP(S) origin without a path.".into(),
                    ));
                    return ColorsAction::Wait;
                };
                if let Err(message) = persist(library, draft, server) {
                    return ColorsAction::SaveFailed(message);
                }
                let game = Box::new(game.clone());
                self.colors = None;
                ColorsAction::Launch(game)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_preserves_the_public_default_and_rejects_paths() {
        assert_eq!(endpoint("   ").as_deref(), Some(""));
        assert_eq!(
            endpoint(" server.example:80/ ").as_deref(),
            Some("http://server.example:80")
        );
        assert_eq!(
            endpoint("https://server.example/").as_deref(),
            Some("https://server.example")
        );
        assert!(endpoint("server.example/path").is_none());
    }
    #[test]
    fn controller_drains_an_action_batch_without_replaying_it() {
        let mut actions = vec!["DPadDown".into(), "South".into(), "East".into()];
        let mut inputs = ColorsInputs {
            actions: &mut actions,
            controller: true,
            busy: false,
            running: false,
        };
        let languages = [
            ColorsLanguage {
                id: "en",
                label: "English",
            },
            ColorsLanguage {
                id: "fr",
                label: "French",
            },
        ];
        let mut draft = LauncherConfig {
            colors_language: "en".into(),
            ..Default::default()
        };
        assert_eq!(
            controller(&mut inputs, &languages, &mut draft),
            Some(Command::Start)
        );
        assert_eq!(draft.colors_language, "fr");
        assert!(inputs.actions.is_empty());
        inputs.running = true;
        inputs.actions.push("West".into());
        assert_eq!(controller(&mut inputs, &languages, &mut draft), None);
        inputs.busy = true;
        inputs.actions.push("South".into());
        assert_eq!(controller(&mut inputs, &languages, &mut draft), None);
        assert!(inputs.actions.is_empty());
    }
}
