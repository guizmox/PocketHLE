//! Library cards and their context actions.
use super::*;
impl PocketLauncher {
    pub(super) fn ui_game_card(
        &mut self,
        ui: &mut egui::Ui,
        game_index: usize,
        size: Vec2,
        selected: bool,
    ) {
        let (card_rect, card_response) = ui.allocate_exact_size(size, Sense::click());
        if selected && self.deck_scroll_selection {
            ui.scroll_to_rect(card_rect, Some(egui::Align::Center));
            self.deck_scroll_selection = false;
        }
        if !ui.is_rect_visible(card_rect) {
            return;
        }
        let game = &self.library.games()[game_index].clone();
        let stroke = if selected {
            egui::Stroke::new(2.0_f32, Color32::from_rgb(95, 170, 225))
        } else {
            egui::Stroke::new(1.0_f32, Color32::from_rgb(82, 86, 96))
        };
        ui.painter()
            .rect(card_rect, 14.0, Color32::from_rgb(35, 38, 46), stroke);

        let menu_rect = Rect::from_min_size(
            Pos2::new(card_rect.right() - 36.0, card_rect.top() + 3.0),
            Vec2::splat(30.0),
        );
        let mut menu_ui = ui.child_ui(menu_rect, egui::Layout::right_to_left(egui::Align::Center));
        let popup_id = egui::Id::new("library_game_menu");
        let menu_response = crate::controller_ui::button(&mut menu_ui, "   ");
        if menu_response.clicked() {
            if self
                .game_menu
                .as_ref()
                .is_some_and(|(id, _)| id == &game.id)
            {
                self.game_menu = None;
                ui.memory_mut(|m| m.close_popup());
            } else {
                self.selected_game = Some(game.id.clone());
                self.game_menu = Some((game.id.clone(), 0));
                self.game_menu_activate = false;
                ui.memory_mut(|m| m.open_popup(popup_id));
            }
        }
        if let Some((_, selection)) = self.game_menu.as_ref().filter(|(id, _)| id == &game.id) {
            let selection = *selection;
            let activate = std::mem::take(&mut self.game_menu_activate);
            let mut chosen = None;
            egui::popup_below_widget(ui, popup_id, &menu_response, |ui| {
                ui.set_min_width(170.0);
                let gizmondo = self.library_tab == crate::deck_navigation::LibraryTab::Gizmondo;
                for (index, (action, label)) in GAME_MENU_LABELS
                    .into_iter()
                    .enumerate()
                    .filter(|(action, _)| !gizmondo || *action != 5)
                    .enumerate()
                {
                    let enabled = !matches!(action, 4 | 5)
                        || (self.running_game.is_none() && self.pending_run.is_none());
                    if (ui
                        .add_enabled(
                            enabled,
                            egui::SelectableLabel::new(index == selection, label),
                        )
                        .clicked()
                        || (activate && index == selection))
                        && enabled
                    {
                        chosen = Some(action);
                    }
                }
            });
            if let Some(index) = chosen {
                self.game_menu = None;
                self.deck_nav_repeat = None;
                ui.memory_mut(|m| m.close_popup());
                self.game_menu_parent =
                    matches!(index, 0 | 2 | 3).then(|| (game.id.clone(), index));
                match index {
                    0 => {
                        self.cards.invalidate_analysis(&game.id);
                        self.information_game = Some(game.id.clone());
                    }
                    1 => self.spawn_run(game),
                    2 => {
                        self.rename_draft = Some((game.id.clone(), game.display_name.clone(), true))
                    }
                    3 => {
                        self.game_settings_draft =
                            Some((game.id.clone(), game.settings.clone(), None));
                        self.screen = Screen::GameSettings;
                    }
                    4 => {
                        self.data_game = Some(game.id.clone());
                        self.open_file_dialog(
                            crate::file_dialog::Purpose::AddData,
                            None,
                            String::new(),
                        );
                    }
                    5 => match self.library.launch_executables(&game.id) {
                        Ok(choices) => {
                            self.executable_picker.reset();
                            self.launch_executable_choices = Some((game.id.clone(), choices))
                        }
                        Err(error) => {
                            self.add_data = Some(DataPrompt::Notice {
                                title: "Could not list executables",
                                message: error.to_string(),
                            });
                        }
                    },
                    6 => {
                        self.remove_game = Some(crate::remove_game::Prompt {
                            id: game.id.clone(),
                            name: game.display_name.clone(),
                        });
                        self.deck_library_actions.clear();
                        self.deck_nav_repeat = None;
                        self.game_menu = None;
                        self.game_menu_parent = None;
                    }
                    7 => {
                        ui.ctx().output_mut(|o| o.copied_text = game.id.clone());
                        self.game_id_popup = Some(game.id.clone());
                    }
                    _ => unreachable!(),
                }
            } else if !ui.memory(|m| m.is_popup_open(popup_id)) {
                self.game_menu = None;
                self.deck_nav_repeat = None;
            }
        }

        let icon_rect = Rect::from_min_size(
            Pos2::new(card_rect.left(), card_rect.top() + 4.0),
            Vec2::new(size.x, 126.0),
        );
        let (giz, title_id) = self
            .cards
            .metadata(&self.library.games()[game_index], self.library.root())
            .clone();
        let display = self.cards.display_for(game, self.library.root(), giz);
        if giz {
            let artwork = if game.icon.as_deref() == Some(std::path::Path::new("cartridge.png")) {
                self.cards.icon(self.library.root(), ui.ctx(), game)
            } else {
                None
            };
            draw_gizmondo_sd(
                ui,
                icon_rect,
                &game.display_name,
                title_id.as_deref(),
                artwork,
            );
        } else {
            let device = Rect::from_center_size(icon_rect.center(), Vec2::new(82.0, 116.0));
            let painter = ui.painter();
            painter.rect(
                device,
                10.0,
                Color32::from_rgb(98, 112, 130),
                egui::Stroke::new(1.5, Color32::from_rgb(158, 174, 193)),
            );
            let screen = Rect::from_min_max(
                device.min + Vec2::new(8.0, 11.0),
                device.max - Vec2::new(8.0, 24.0),
            );
            painter.rect_filled(screen, 3.0, Color32::from_rgb(38, 61, 80));
            let artwork = self.cards.icon(self.library.root(), ui.ctx(), game);
            let mut center = screen.center();
            if let Some((texture, size)) = artwork {
                let available = if display.target.is_some() {
                    center.y -= 9.0;
                    Vec2::splat(52.0)
                } else {
                    screen.shrink(5.0).size()
                };
                let scale = (available.x / size.x).min(available.y / size.y);
                painter.image(
                    texture,
                    Rect::from_center_size(center, size * scale),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
                center.y = screen.bottom() - 11.0;
            }
            if display.target.is_some() || artwork.is_none() {
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    display.target.unwrap_or("Pocket PC"),
                    egui::FontId::proportional(if display.target.is_some_and(|s| s.len() > 10) {
                        10.0
                    } else {
                        11.0
                    }),
                    Color32::from_rgb(220, 234, 246),
                );
            }
            painter.circle_filled(
                Pos2::new(device.center().x, device.bottom() - 12.0),
                5.0,
                Color32::from_rgb(204, 214, 225),
            );
        }

        let dots = menu_response.rect.center();
        for dx in [-6.0, 0.0, 6.0] {
            ui.painter().circle_filled(
                dots + Vec2::new(dx, 0.0),
                1.8,
                Color32::from_rgb(210, 218, 228),
            );
        }
        menu_response.clone().on_hover_text("Game actions");

        let label_rect = Rect::from_min_size(
            Pos2::new(card_rect.left(), card_rect.bottom() - 78.0),
            Vec2::new(size.x, 78.0),
        );
        ui.painter()
            .rect_filled(label_rect, 0.0, Color32::from_rgb(28, 29, 32));
        let mut text_ui = ui.child_ui(
            label_rect.shrink2(Vec2::new(10.0, 7.0)),
            egui::Layout::top_down(egui::Align::Min),
        );
        text_ui.spacing_mut().item_spacing.y = 1.0;
        library_title(&mut text_ui, &game.id, &game.display_name);
        let (width, height) = display.size;
        let caption = match display.graphics_api {
            Some(api) => format!("{width}×{height} • {api}"),
            None => format!("{width}×{height}"),
        };
        text_ui.label(
            RichText::new(caption)
                .size(12.0)
                .color(Color32::from_gray(185)),
        );
        if game.settings.has_custom_settings(self.library.config()) {
            text_ui.label(
                RichText::new("Custom settings")
                    .size(11.0)
                    .color(Color32::from_rgb(215, 181, 116)),
            );
        }
        if let Some(id) = title_id {
            text_ui.label(
                RichText::new(id)
                    .monospace()
                    .size(11.0)
                    .color(Color32::from_gray(145)),
            );
        }

        if card_response.clicked() && !menu_response.clicked() {
            self.selected_game = Some(game.id.clone());
        }
        if card_response.double_clicked() {
            self.spawn_run(game);
        }
    }
}
