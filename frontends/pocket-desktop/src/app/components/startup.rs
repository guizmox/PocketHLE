//! Keep prompt drafts and async responses together. Only the launcher starts games.
use super::*;
pub(in crate::app) enum ShellAction {
    Wait,
    Import(crate::file_dialog::Purpose),
    Launch(Box<GameEntry>),
}
pub(in crate::app) enum ColorsAction {
    Wait,
    Launch(Box<GameEntry>),
    Unlock(Box<GameEntry>),
    SaveFailed(String),
}
pub(in crate::app) struct ColorsInputs<'a> {
    pub(in crate::app) actions: &'a mut Vec<String>,
    pub(in crate::app) running: bool,
    pub(in crate::app) controller: bool,
    pub(in crate::app) busy: bool,
}
#[derive(Default)]
pub(in crate::app) struct StartupPrompts {
    colors: Option<(
        GameEntry,
        Vec<pocket_library::ColorsLanguage>,
        LauncherConfig,
    )>,
    colors_notice: Option<(String, String)>,
    shell: Option<(GameEntry, pocket_library::gizmondo_profile::Settings)>,
    data_notice: Option<String>,
    data_importing: bool,
    card_import: Option<std::path::PathBuf>,
}
impl StartupPrompts {
    pub(in crate::app) fn reviewing_card(&self) -> bool {
        self.card_import.is_some()
    }
    pub(in crate::app) fn shell_open(&self) -> bool {
        self.shell.is_some()
    }
    pub(in crate::app) fn colors_open(&self) -> bool {
        self.colors.is_some()
    }
    pub(in crate::app) fn shell_game(&self) -> Option<&GameEntry> {
        self.shell.as_ref().map(|(game, _)| game)
    }
    pub(in crate::app) fn start_shell(
        &mut self,
        game: GameEntry,
        options: pocket_library::gizmondo_profile::Settings,
    ) {
        self.shell = Some((game, options));
        self.data_notice = None;
        self.card_import = None;
    }
    pub(in crate::app) fn start_colors(
        &mut self,
        game: GameEntry,
        languages: Vec<pocket_library::ColorsLanguage>,
        draft: LauncherConfig,
    ) {
        self.colors = Some((game, languages, draft));
    }
    pub(in crate::app) fn review_card(&mut self, path: std::path::PathBuf) {
        self.card_import = Some(path);
    }
    pub(in crate::app) fn begin_import(&mut self, message: &str) {
        self.data_importing = true;
        self.data_notice = Some(message.into());
    }
    pub(in crate::app) fn ui_gtshell_startup(
        &mut self,
        ctx: &egui::Context,
        navigation: &mut crate::controller_ui::Navigation,
        library: &mut Library,
    ) -> ShellAction {
        use pocket_library::gizmondo_profile::{
            HOST_RADIO_HINT, SHOW_IMSI_FIELD, SIM_EMULATION_LABEL,
        };

        let Some((game, options)) = self.shell.as_mut() else {
            return ShellAction::Wait;
        };
        let importing = self.data_importing;
        let mut launch = false;
        let mut cancel =
            ctx.input(|input| input.key_pressed(egui::Key::Escape)) && !navigation.back(ctx);
        egui::CentralPanel::default().show(ctx, |_| {});
        let mut import = None;
        egui::Window::new("GTShell options")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.add_enabled_ui(!importing, |ui| {
                    crate::controller_ui::page_scope(ui, "gtshell_options", |ui| {
                        ui.label(HOST_RADIO_HINT);
                        ui.separator();
                        crate::controller_ui::checkbox(
                            ui,
                            &mut options.simulated_radio,
                            SIM_EMULATION_LABEL,
                        );
                        if options.simulated_radio {
                            ui.label("Operator");
                            crate::controller_ui::text_edit(
                                ui,
                                &mut options.operator,
                                "PocketHLE-Telecom",
                            );
                            let signal = ui.add(
                                egui::Slider::new(&mut options.signal_percent, 0..=100)
                                    .step_by(1.0)
                                    .suffix("%")
                                    .text("Signal quality"),
                            );
                            crate::controller_ui::track_focus(ui, &signal);
                            if SHOW_IMSI_FIELD {
                                ui.label("IMSI");
                                crate::controller_ui::text_edit(
                                    ui,
                                    &mut options.identity.imsi,
                                    "5 to 15 digits",
                                );
                            }
                            ui.label("SIM number");
                            crate::controller_ui::text_edit(
                                ui,
                                &mut options.identity.number,
                                "Up to 14 characters",
                            );
                        }
                        ui.label("Server origin");
                        crate::controller_ui::text_edit(
                            ui,
                            &mut options.server,
                            "https://server.example",
                        );
                        crate::controller_ui::checkbox(
                            ui,
                            &mut options.server_registration,
                            "Send registration to this server",
                        );
                        let mut smartadds = options.smartadds_enabled();
                        if crate::controller_ui::checkbox(ui, &mut smartadds, "Enable SmartAdds")
                            .changed()
                        {
                            options.smartadds = Some(smartadds);
                        }
                        ui.separator();
                        ui.label(
                            "Use ActSync during emulation to sync contacts and other PIM data.",
                        );
                        if crate::controller_ui::button(ui, "Import up to 100 SMS from file…")
                            .clicked()
                        {
                            import = Some(crate::file_dialog::Purpose::GtshellSms);
                        }
                        if crate::controller_ui::button(
                            ui,
                            pocket_library::gizmondo_profile::IMPORT_SD_CARD_LABEL,
                        )
                        .clicked()
                        {
                            import = Some(crate::file_dialog::Purpose::GtshellCard);
                        }
                        if let Some(notice) = &self.data_notice {
                            ui.label(notice);
                        }
                        ui.horizontal(|ui| {
                            cancel |= crate::controller_ui::button(ui, "Cancel").clicked();
                            launch = crate::controller_ui::button(ui, "Launch").clicked();
                        });
                    })
                });
            });
        if importing {
            ctx.request_repaint_after(Duration::from_millis(100));
            return ShellAction::Wait;
        }
        if let Some(purpose) = import {
            return ShellAction::Import(purpose);
        } else if cancel {
            navigation.stop_repeat();
            self.shell = None;
        } else if launch {
            match pocket_session::gizmondo_profile::save_options(library, &game.id, options.clone())
            {
                Ok(saved) => {
                    game.settings.gtshell = Some(saved);
                    let game = game.clone();
                    navigation.stop_repeat();
                    self.shell = None;
                    return ShellAction::Launch(Box::new(game));
                }
                Err(error) => self.data_notice = Some(error.to_string()),
            }
        }
        ShellAction::Wait
    }
    pub(in crate::app) fn ui_gtshell_card_import(
        &mut self,
        ctx: &egui::Context,
        navigation: &mut crate::controller_ui::Navigation,
        library: &Library,
        events: &Sender<UiEvent>,
        running: bool,
    ) {
        let Some(path) = self.card_import.as_ref() else {
            return;
        };
        let mut cancel = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        let mut confirm = false;
        egui::CentralPanel::default().show(ctx, |_| {});
        egui::Window::new("Replace GTShell SD card?")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "gtshell_card_import", |ui| {
                    ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                    ui.label("This replaces the current SD card. Any files and saves on that card will be removed.");
                    cancel |= crate::controller_ui::button(ui, "Cancel").clicked();
                    confirm = crate::controller_ui::button(ui, "Replace SD Card").clicked();
                });
            });
        if cancel {
            self.card_import = None;
            navigation.stop_repeat();
        } else if confirm {
            let Some((game, _)) = self.shell.as_ref() else {
                return;
            };
            if running {
                self.card_import = None;
                self.data_notice =
                    Some("Stop the running game before importing an SD card.".into());
                return;
            }
            let id = game.id.clone();
            let Some(path) = self.card_import.take() else {
                return;
            };
            navigation.stop_repeat();
            self.begin_import("Importing SD card…");
            let root = library.root().to_path_buf();
            let profile = library.profile();
            let tx = events.clone();
            std::thread::spawn(move || {
                let result = (|| -> anyhow::Result<std::path::PathBuf> {
                    let name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or_else(|| anyhow::anyhow!("Invalid SD card filename"))?;
                    let mut library = Library::open_with_profile(root, profile)?;
                    pocket_library::add_data::import_gtshell_card(&mut library, &id, &path, name)
                })()
                .map_err(|error| format!("{error:#}"));
                let _ = tx.send(UiEvent::GtshellCardImported(result));
            });
        }
    }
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
        let Some((game, languages, previous)) = self.colors.as_ref() else {
            return ColorsAction::Wait;
        };
        let game = game.clone();
        let languages = languages.clone();
        let mut draft = previous.clone();
        let mut selected = None;
        let mut cancelled = false;
        let mut unlock_requested = false;
        if inputs.busy {
            inputs.actions.clear();
        }
        if !inputs.busy {
            for control in std::mem::take(inputs.actions) {
                match control.as_str() {
                    "South" => {
                        selected = Some(draft.clone());
                        break;
                    }
                    "East" => {
                        cancelled = true;
                        break;
                    }
                    "West" if !inputs.running => {
                        unlock_requested = true;
                        break;
                    }
                    direction
                        if crate::deck_navigation::is_direction(direction)
                            && languages.len() > 1 =>
                    {
                        let index = languages
                            .iter()
                            .position(|language| language.id == draft.colors_language)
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
        }
        egui::Window::new("Colors startup")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                if inputs.controller {
                    ui.label(crate::controller_labels::text(ctx, "{South}: Start • {East}: Back • {West}: Unlock Turf Wars + Tag Editor • D-pad / stick: language"));
                }
                if languages.len() > 1 {
                ui.label("Language");
                for language in &languages {
                    ui.radio_value(&mut draft.colors_language, language.id.to_owned(), language.label);
                }
                } else if let Some(language) = languages.first() { ui.label(format!("Language: {}", language.label)); }
        {
            crate::controller_ui::checkbox(ui, &mut draft.gps_fixed_enabled, "Fake GPS")
                .on_hover_text("Use a simulated position instead of host location.");
            ui.add_enabled_ui(draft.gps_fixed_enabled, |ui| {
                crate::controller_ui::ComboBox::from_id_source("simulated_gps_mode")
                    .selected_text(if draft.gps_fixed_random { "Near Eiffel Tower (within 800 m)" } else { "Manual coordinates" })
                    .show_ui(ui, |ui| {
                        crate::controller_ui::selectable_value(ui, &mut draft.gps_fixed_random, true, "Near Eiffel Tower (within 800 m)");
                        crate::controller_ui::selectable_value(ui, &mut draft.gps_fixed_random, false, "Manual coordinates");
                    });
                if draft.gps_fixed_enabled && draft.gps_fixed_random {
                    ui.label("Geofence (default 4): choose a new random position while playing.");
                }
                if !draft.gps_fixed_random {
                ui.horizontal(|ui| {
                    ui.label("Latitude");
                    ui.add(egui::DragValue::new(&mut draft.gps_fixed_latitude).speed(0.0001).clamp_range(-90.0..=90.0).max_decimals(7));
                });
                ui.horizontal(|ui| {
                    ui.label("Longitude");
                    ui.add(egui::DragValue::new(&mut draft.gps_fixed_longitude).speed(0.0001).clamp_range(-180.0..=180.0).max_decimals(7));
                });
                ui.label("Decimal coordinates: north/east positive, south/west negative.");
                }
                ui.label("The game will use this simulated position instead of host location.");
            });
        }
                ui.separator();
                ui.label("Colors multiplayer server");
                crate::controller_ui::text_edit(ui, &mut draft.colors_server_url, "")
                    .on_hover_text("Host, IP or HTTP(S) origin. Leave empty to use the public Colors server.");
                ui.separator();
                if crate::controller_ui::add_enabled(ui, !inputs.busy && !inputs.running, egui::Button::new("Unlock Turf Wars + Tag Editor")).clicked() {
                    unlock_requested = true;
                }
                if inputs.busy { ui.horizontal(|ui| { ui.spinner(); ui.label("Unlocking Turf Wars + Tag Editor…"); }); }
                if crate::controller_ui::add_enabled(ui, !inputs.busy, egui::Button::new("Start")).clicked() {
                    selected = Some(draft.clone());
                }
                if crate::controller_ui::add_enabled(ui, !inputs.busy, egui::Button::new("Cancel")).clicked() {
                    cancelled = true;
                }
            });
        if let Some((_, _, value)) = self.colors.as_mut() {
            *value = draft;
        }
        if unlock_requested && !inputs.busy && !inputs.running {
            return ColorsAction::Unlock(Box::new(game));
        }
        if let Some(draft) = selected {
            let input = draft.colors_server_url.trim().trim_end_matches('/');
            let server = if input.is_empty() || input.contains("://") {
                input.to_owned()
            } else {
                format!("http://{input}")
            };
            if pocket_core::kernel::internet::State::default()
                .set_colors_endpoint(&server)
                .is_err()
            {
                self.colors_notice = Some((
                    "Colors startup".into(),
                    "Enter a host or HTTP(S) origin without a path.".into(),
                ));
                return ColorsAction::Wait;
            }
            let previous = library.config().clone();
            let config = library.config_mut();
            config.colors_language = draft.colors_language;
            config.gps_fixed_enabled = draft.gps_fixed_enabled;
            config.gps_fixed_random = draft.gps_fixed_random;
            config.gps_fixed_latitude = draft.gps_fixed_latitude;
            config.gps_fixed_longitude = draft.gps_fixed_longitude;
            config.colors_server_url = server;
            match library.save_config() {
                Ok(()) => {
                    self.colors = None;
                    return ColorsAction::Launch(Box::new(game));
                }
                Err(error) => {
                    *library.config_mut() = previous;
                    return ColorsAction::SaveFailed(format!(
                        "Could not save startup options: {error}"
                    ));
                }
            }
        } else if cancelled {
            self.colors = None;
        }
        ColorsAction::Wait
    }
    pub(in crate::app) fn finish_shell_data(&mut self, result: Result<usize, String>) {
        self.data_importing = false;
        self.data_notice = Some(match result {
            Ok(count) => format!("Imported or updated {count} records."),
            Err(error) => format!("Import failed: {error}"),
        });
    }
    pub(in crate::app) fn finish_shell_card(&mut self, result: Result<std::path::PathBuf, String>) {
        self.data_importing = false;
        self.data_notice = Some(match result {
            Ok(card) => {
                if let Some((game, _)) = self.shell.as_mut() {
                    game.settings.storage_card_dir = Some(card);
                }
                "SD card imported.".into()
            }
            Err(error) => format!("SD card import failed: {error}"),
        });
    }
    pub(in crate::app) fn finish_colors_unlock(&mut self, result: Result<String, String>) {
        self.colors_notice = Some((
            "Unlock Turf Wars + Tag Editor".into(),
            result.unwrap_or_else(|error| format!("Could not unlock Colors menus: {error}")),
        ));
    }
}
