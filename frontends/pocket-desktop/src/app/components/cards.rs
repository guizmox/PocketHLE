use super::*;
#[derive(Default)]
pub(in crate::app) struct CardCache {
    icons: std::collections::HashMap<String, Option<egui::TextureHandle>>,
    identity: std::collections::HashMap<String, (bool, Option<String>)>,
    display: std::collections::HashMap<String, (ScreenPref, pocket_library::analysis::CardDisplay)>,
    analysis: std::collections::HashMap<String, GameAnalysis>,
}
impl CardCache {
    pub(in crate::app) fn clear_artwork(&mut self) {
        self.icons.clear();
        self.identity.clear();
    }
    pub(in crate::app) fn clear_display(&mut self) {
        self.display.clear();
    }
    pub(in crate::app) fn clear_analysis(&mut self) {
        self.analysis.clear();
        self.clear_display();
    }
    pub(in crate::app) fn invalidate_identity(&mut self, id: &str) {
        self.identity.remove(id);
    }
    pub(in crate::app) fn invalidate_display(&mut self, id: &str) {
        self.display.remove(id);
    }
    pub(in crate::app) fn invalidate_analysis(&mut self, id: &str) {
        self.analysis.remove(id);
    }
    pub(in crate::app) fn display_for(
        &mut self,
        game: &GameEntry,
        root: &std::path::Path,
        giz: bool,
    ) -> pocket_library::analysis::CardDisplay {
        match self.display.get(&game.id) {
            Some((pref, display)) if *pref == game.settings.screen => *display,
            _ => {
                let display = pocket_library::analysis::game_card_display(game, root, giz);
                self.display
                    .insert(game.id.clone(), (game.settings.screen, display));
                display
            }
        }
    }
    pub(in crate::app) fn details(
        &mut self,
        game: &GameEntry,
        root: &std::path::Path,
    ) -> GameAnalysis {
        self.analysis
            .entry(game.id.clone())
            .or_insert_with(|| {
                let mut analysis = analyze_game(game, root);
                if !is_gizmondo_game(game, root) {
                    analysis.dependencies =
                        pocket_core::dependencies::information(&game.launch_path(root), root);
                }
                analysis
            })
            .clone()
    }

    pub(in crate::app) fn clear(&mut self) {
        *self = Self::default();
    }
    pub(in crate::app) fn invalidate_settings(&mut self, id: &str) {
        self.display.remove(id);
        self.analysis.remove(id);
    }
    pub(in crate::app) fn metadata(
        &mut self,
        game: &GameEntry,
        root: &std::path::Path,
    ) -> &(bool, Option<String>) {
        self.identity
            .entry(game.id.clone())
            .or_insert_with(|| pocket_library::analysis::game_card_identity(game, root))
    }
    pub(in crate::app) fn icon(
        &mut self,
        root: &std::path::Path,
        ctx: &egui::Context,
        game: &GameEntry,
    ) -> Option<(egui::TextureId, Vec2)> {
        let texture = self.icons.entry(game.id.clone()).or_insert_with(|| {
            let path = game.icon_path(root)?;
            let bytes = std::fs::read(path).ok()?;
            let image = load_image_bytes(&bytes).ok()?;
            Some(ctx.load_texture(
                format!("icon-{}", game.id),
                image,
                egui::TextureOptions::LINEAR,
            ))
        });
        texture
            .as_ref()
            .map(|texture| (texture.id(), texture.size_vec2()))
    }
}
