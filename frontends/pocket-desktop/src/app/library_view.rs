//! Library tabs, game grid and information dialog. Events stay in library_events.
use super::*;
use crate::deck_navigation::LibraryTab;

pub(super) fn initial_tab(entries: &[GameEntry], root: &std::path::Path) -> LibraryTab {
    if entries.iter().any(|game| is_gizmondo_game(game, root)) {
        LibraryTab::Gizmondo
    } else {
        LibraryTab::PocketPc
    }
}

// Catalogue changes are applied outside the grid. Keep indices for this
// frame and copy a full entry only for a visible card or a launch.
#[derive(Default)]
struct Catalogue {
    gizmondo: Vec<usize>,
    pocketpc: Vec<usize>,
    wince: Vec<usize>,
}

impl Catalogue {
    fn prepare(entries: &[GameEntry], mut is_gizmondo: impl FnMut(&GameEntry) -> bool) -> Self {
        let mut lists = Self::default();
        for (index, game) in entries.iter().enumerate() {
            if game.is_windows_ce() {
                lists.wince.push(index);
            } else if is_gizmondo(game) {
                lists.gizmondo.push(index);
            } else {
                lists.pocketpc.push(index);
            }
        }
        lists
    }

    // Recordings owns its gallery and must not clear the selected game.
    fn into_games(self, tab: LibraryTab) -> Option<Vec<usize>> {
        match tab {
            LibraryTab::Gizmondo => Some(self.gizmondo),
            LibraryTab::PocketPc => Some(self.pocketpc),
            LibraryTab::WindowsCe => Some(self.wince),
            LibraryTab::Recordings => None,
        }
    }
}

fn reconcile_selection(selected: &mut Option<String>, visible: &[usize], entries: &[GameEntry]) {
    if selected
        .as_ref()
        .is_none_or(|id| !visible.iter().any(|&i| &entries[i].id == id))
    {
        *selected = visible.first().map(|&i| entries[i].id.clone());
    }
}

impl PocketLauncher {
    fn ui_library_tabs(&mut self, ui: &mut egui::Ui, catalogue: &Catalogue) {
        let Catalogue {
            gizmondo,
            pocketpc,
            wince,
        } = catalogue;
        let previous_tab = self.library_tab;
        ui.horizontal(|ui| {
            for (tab, label, count) in
                frontend_choices::library_tabs(gizmondo.len(), pocketpc.len(), wince.len())
            {
                let text = match count {
                    Some(n) => format!("{label} ({n})"),
                    None => label.to_owned(),
                };
                crate::controller_ui::selectable_value(ui, &mut self.library_tab, tab, text);
            }
        });
        if self.library_tab != previous_tab {
            self.game_menu = None;
            self.game_menu_parent = None;
            self.deck_nav_repeat = None;
            ui.memory_mut(|m| m.close_popup());
        }
        ui.separator();
    }

    pub(super) fn ui_library(&mut self, ui: &mut egui::Ui) {
        let root = self.library.root();
        let catalogue = Catalogue::prepare(self.library.games(), |game| {
            self.cards.metadata(game, root).0
        });
        self.ui_library_tabs(ui, &catalogue);
        let Some(mut games) = catalogue.into_games(self.library_tab) else {
            let actions = std::mem::take(&mut self.deck_library_actions);
            self.recordings_gallery
                .show(ui, self.library.root(), actions);
            return;
        };
        let total = games.len();
        ui.horizontal(|ui| {
            ui.heading("Library");
            if self
                .deck_library_actions
                .iter()
                .any(|action| action == "West")
            {
                self.deck_library_actions.clear();
                self.deck_nav_repeat = None;
                self.controller_ui.open_keyboard(
                    ui.make_persistent_id("library_search"),
                    self.library_query.clone(),
                );
            }
            if library_search::field(ui, &mut self.library_query) {
                self.selected_game = None;
                self.deck_scroll_selection = true;
            }
            library_search::filter(&mut games, &self.library_query, |i| {
                &self.library.games()[i].display_name
            });
            if !self.library_query.trim().is_empty() {
                ui.label(format!("{} / {total}", games.len()));
            }
        });
        if self
            .game_menu
            .as_ref()
            .is_some_and(|(id, _)| !games.iter().any(|&i| &self.library.games()[i].id == id))
        {
            self.game_menu = None;
            ui.memory_mut(|m| m.close_popup());
        }
        reconcile_selection(&mut self.selected_game, &games, self.library.games());
        if games.is_empty() {
            let import = self.deck_library_actions.iter().any(|a| a == "South")
                && self.library_query.is_empty();
            self.deck_library_actions.clear();
            ui.add_space(80.0);
            ui.vertical_centered(|ui| {
                if total != 0 {
                    ui.heading("No matching games");
                    ui.label("Try another title or press Esc to clear the filter.");
                    return;
                }
                ui.label(
                    RichText::new("No games yet")
                        .heading()
                        .color(Color32::from_gray(160)),
                );
                ui.add_space(8.0);
                ui.label("Use Import to add an application to this platform.");
                ui.add_space(20.0);
                if crate::controller_ui::button(ui, "Import .CAB / .ZIP / .RAR / .MSI / .VHD...")
                    .clicked()
                    || import
                {
                    self.spawn_import_dialog();
                }
            });
            return;
        }

        {
            for control in std::mem::take(&mut self.deck_library_actions) {
                let index = self
                    .selected_game
                    .as_ref()
                    .and_then(|id| {
                        games
                            .iter()
                            .position(|&i| &self.library.games()[i].id == id)
                    })
                    .unwrap_or(0);
                if let Some((_, selection)) = self.game_menu.as_mut() {
                    match control.as_str() {
                        "South" => self.game_menu_activate = true,
                        "North" => {
                            self.game_menu = None;
                            ui.memory_mut(|m| m.close_popup());
                            self.deck_nav_repeat = None;
                        }
                        direction => {
                            if let Some(next) = crate::deck_navigation::menu_index(
                                *selection,
                                direction,
                                cards::menu_entries(self.library_tab).count(),
                            ) {
                                *selection = next;
                            }
                        }
                    }
                    continue;
                }
                if control == "South" {
                    let game = self.library.games()[games[index]].clone();
                    self.deck_nav_repeat = None;
                    self.spawn_run(&game);
                    return;
                }
                if control == "East" {
                    let game = &self.library.games()[games[index]];
                    self.game_menu = Some((game.id.clone(), 0));
                    self.game_menu_activate = false;
                    ui.memory_mut(|m| m.open_popup(egui::Id::new("library_game_menu")));
                    self.deck_nav_repeat = None;
                    continue;
                }
                if let Some(next) = crate::deck_navigation::next_index(
                    index,
                    games.len(),
                    self.library_columns,
                    &control,
                ) {
                    self.selected_game = Some(self.library.games()[games[next]].id.clone());
                    self.deck_scroll_selection |= next != index;
                }
            }
        }
        let selected = self.selected_game.clone();

        ui.add_space(8.0);
        ScrollArea::vertical().show(ui, |ui| {
            let gap = 12.0;
            let card_size = Vec2::new(190.0, 210.0);
            let columns = ((ui.available_width() + gap) / (card_size.x + gap))
                .floor()
                .max(1.0) as usize;
            self.library_columns = columns;
            egui::Grid::new("library_grid")
                .num_columns(columns)
                .min_col_width(card_size.x)
                .max_col_width(card_size.x)
                .min_row_height(card_size.y)
                .spacing(Vec2::splat(gap))
                .show(ui, |ui| {
                    for (index, &game) in games.iter().enumerate() {
                        self.ui_game_card(
                            ui,
                            game,
                            card_size,
                            selected.as_deref() == Some(&self.library.games()[game].id),
                        );
                        if (index + 1) % columns == 0 {
                            ui.end_row();
                        }
                    }
                    if !games.len().is_multiple_of(columns) {
                        ui.end_row();
                    }
                });
        });
    }

    pub(super) fn ui_game_information(&mut self, ctx: &egui::Context) {
        let Some(game) = self
            .information_game
            .as_ref()
            .and_then(|id| self.library.games().iter().find(|g| &g.id == id))
            .cloned()
        else {
            self.information_game = None;
            return;
        };
        let mut open = true;
        // Keep the title bar/close button inside the host viewport, including
        // small Deck windows and a viewport resized while this dialog is open.
        let bounds = ctx.screen_rect().shrink(8.0);
        let content_size = Vec2::new(
            (bounds.width() - 24.0).clamp(1.0, 560.0),
            (bounds.height() - 60.0).clamp(1.0, 540.0),
        );
        egui::Window::new("Information")
            .id(egui::Id::new("game_information"))
            .open(&mut open)
            .constrain_to(bounds)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(content_size)
            .collapsible(false)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "game_details", |ui| {
                    self.ui_game_details(ui, &game)
                })
            });
        if !open || self.screen != Screen::Library {
            self.information_game = None;
        }
    }

    fn ui_game_details(&mut self, ui: &mut egui::Ui, game: &GameEntry) {
        let root = self.library.root().to_path_buf();
        let analysis = self.cards.details(game, &root);
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_source("game_details")
            .show(ui, |ui| {
                ui.heading(RichText::new(&game.display_name).size(24.0));
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&analysis.platform).strong());
                    if let Some(id) = &analysis.title_id {
                        ui.label(RichText::new(id).monospace());
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if crate::controller_ui::sized_button(
                        ui,
                        egui::vec2(110.0, 34.0),
                        RichText::new("▶  PLAY").strong(),
                    )
                    .clicked()
                    {
                        self.spawn_run(game);
                    }
                    if crate::controller_ui::button(ui, "Application settings").clicked() {
                        self.game_settings_draft =
                            Some((game.id.clone(), game.settings.clone(), None));
                        self.screen = Screen::GameSettings;
                    }
                });
                ui.add_space(12.0);
                for (title, rows) in frontend_choices::information(&analysis) {
                    detail_section(ui, title, rows);
                }
                if !analysis.evidence.is_empty() {
                    egui::CollapsingHeader::new("Technical details / detection evidence").show(
                        ui,
                        |ui| {
                            for line in &analysis.evidence {
                                ui.label(RichText::new(line).monospace().size(11.0));
                            }
                        },
                    );
                }
            });
    }
}

fn detail_section(ui: &mut egui::Ui, title: &str, rows: &[(String, String)]) {
    if rows.is_empty() {
        return;
    }
    ui.separator();
    ui.label(
        RichText::new(title)
            .strong()
            .size(12.0)
            .color(Color32::from_gray(150)),
    );
    let column_width = ((ui.available_width() - 12.0) * 0.5).max(1.0);
    egui::Grid::new(format!("detail-{title}"))
        .min_col_width(0.0)
        .max_col_width(column_width)
        .num_columns(2)
        .spacing(Vec2::new(12.0, 4.0))
        .show(ui, |ui| {
            for (label, value) in rows {
                ui.label(RichText::new(label).color(Color32::from_gray(165)));
                if value == "✓ Detected" || value == "✓ Resource detected" {
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::new(13.0, 13.0), egui::Sense::hover());
                        let stroke = egui::Stroke::new(1.7_f32, Color32::from_rgb(55, 145, 215));
                        let a = Pos2::new(rect.left() + 2.0, rect.center().y);
                        let b = Pos2::new(rect.left() + 5.0, rect.bottom() - 3.0);
                        let c = Pos2::new(rect.right() - 1.5, rect.top() + 2.5);
                        ui.painter().line_segment([a, b], stroke);
                        ui.painter().line_segment([b, c], stroke);
                        ui.label(value.trim_start_matches('✓').trim());
                    });
                } else {
                    ui.add(egui::Label::new(value).wrap(true));
                }
                ui.end_row();
            }
        });
    ui.add_space(5.0);
}

#[cfg(test)]
mod tests;
