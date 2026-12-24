//! Keep prompt drafts and async responses together. Only the launcher starts games.
use super::*;
mod colors;
pub(in crate::app) enum ShellAction {
    Wait,
    Import(crate::file_dialog::Purpose),
    ReplaceCard {
        id: String,
        path: std::path::PathBuf,
    },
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
        running: bool,
    ) -> ShellAction {
        if self.card_import.is_some() {
            return self.ui_gtshell_card_import(ctx, navigation, running);
        }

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
    fn ui_gtshell_card_import(
        &mut self,
        ctx: &egui::Context,
        navigation: &mut crate::controller_ui::Navigation,
        running: bool,
    ) -> ShellAction {
        let Some(path) = self.card_import.as_ref() else {
            return ShellAction::Wait;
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
        if cancel || confirm {
            navigation.stop_repeat();
        }
        self.card_decision(cancel, confirm, running)
    }

    fn card_decision(&mut self, cancel: bool, confirm: bool, running: bool) -> ShellAction {
        if cancel {
            self.card_import = None;
        }
        if !confirm {
            return ShellAction::Wait;
        }
        let Some(path) = self.card_import.take() else {
            return ShellAction::Wait;
        };
        if running {
            self.data_notice = Some("Stop the running game before importing an SD card.".into());
            return ShellAction::Wait;
        }
        let Some((game, _)) = &self.shell else {
            return ShellAction::Wait;
        };
        let id = game.id.clone();
        self.begin_import("Importing SD card…");
        ShellAction::ReplaceCard { id, path }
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

#[test]
fn card_confirmation_is_consumed_even_when_rejected() {
    let mut p = StartupPrompts::default();
    p.review_card("card.zip".into());
    assert!(matches!(
        p.card_decision(true, true, false),
        ShellAction::Wait
    ));
    assert!(p.card_import.is_none() && !p.data_importing && p.data_notice.is_none());
    p.review_card("card.zip".into());
    assert!(matches!(
        p.card_decision(false, true, true),
        ShellAction::Wait
    ));
    assert!(p.card_import.is_none() && !p.data_importing && p.data_notice.is_some());
}
