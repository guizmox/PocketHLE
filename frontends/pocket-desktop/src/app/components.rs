//! State with a lifetime shorter than the launcher. Session transitions
//! must release all UI references before the shared renderer is retired.
use super::*;
#[derive(Default)]
pub(super) struct CardCache {
    icons: std::collections::HashMap<String, Option<egui::TextureHandle>>,
    identity: std::collections::HashMap<String, (bool, Option<String>)>,
    display: std::collections::HashMap<String, (ScreenPref, pocket_library::analysis::CardDisplay)>,
    analysis: std::collections::HashMap<String, GameAnalysis>,
}
#[derive(Default)]
pub(super) struct ImportQueue {
    pub(super) names: std::collections::VecDeque<(String, String)>,
    pub(super) pending: Option<PreparedImport>,
    pub(super) setups: std::collections::VecDeque<pocket_library::import_setup::Platform>,
    pub(super) current_setup: Option<import_setup_ui::ImportSetupDraft>,
    pub(super) options:
        std::collections::VecDeque<(String, pocket_library::gpu_profile::ImportAdvice)>,
    pub(super) updating: bool,
    pub(super) demo: Option<(String, String)>,
}
#[derive(Default)]
pub(super) struct Gamepads {
    pub(super) devices: Vec<(usize, String)>,
    pub(super) selected: Option<usize>,
    pub(super) held: std::collections::HashMap<(usize, String), u16>,
    pub(super) error: Option<String>,
    pub(super) menu_press: Option<(usize, Instant)>,
    pub(super) view_press: Option<(usize, Instant)>,
    pub(super) host_press: std::collections::HashMap<(usize, String), Instant>,
}
#[derive(Default)]
pub(super) struct FramePresentation {
    pub(super) snapshot: Option<FrameSnapshot>,
    pub(super) texture: Option<egui::TextureHandle>,
    pub(super) uploaded_image_id: Option<u64>,
    pub(super) status: Option<String>,
    pub(super) rate_badge: Option<(Instant, String)>,
    pub(super) stats: FrameStats,
}
pub(super) struct StylusInput {
    pub(super) keyboard: std::collections::HashSet<String>,
    pub(super) gamepad: std::collections::HashMap<(usize, String), f32>,
    pub(super) touch: [f32; 4],
    pub(super) last: (i16, i16),
    pub(super) pointer: pocket_library::stylus::StylusPointer,
    pub(super) clock: Instant,
    pub(super) tick: Instant,
    pub(super) editor: Option<StylusEditor>,
    pub(super) pointer_down_at: Option<(u16, u16)>,
    pub(super) right_pointer_down_at: Option<(u16, u16)>,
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
#[derive(Default)]
pub(super) struct GridSession {
    pub(super) launch_confirmation: bool,
    pub(super) preview: bool,
    pub(super) dirty: bool,
    pub(super) live: bool,
    pub(super) launch_id: Option<String>,
    pub(super) chords: [bool; 6],
    pub(super) router: GridRouter,
    pub(super) modifiers: [bool; 4],
}
#[derive(Default)]
pub(super) struct StartupPrompts {
    pub(super) colors: Option<(
        GameEntry,
        Vec<pocket_library::ColorsLanguage>,
        LauncherConfig,
    )>,
    pub(super) colors_notice: Option<(String, String)>,
    pub(super) shell: Option<(GameEntry, pocket_library::gizmondo_profile::Settings)>,
    pub(super) data_notice: Option<String>,
    pub(super) data_importing: bool,
    pub(super) card_import: Option<std::path::PathBuf>,
}
#[derive(Default)]
pub(super) struct RuntimeNotices {
    pub(super) gps_rx: Option<Receiver<(f64, f64)>>,
    pub(super) dependency_rx: Option<Receiver<String>>,
    pub(super) dependency: Option<String>,
    pub(super) gps: Option<(String, Instant)>,
}

impl Gamepads {
    /// A key can be held by two physical controls at the same time.
    pub(super) fn release(&mut self, key: &(usize, String)) -> Option<u16> {
        let vk = self.held.remove(key)?;
        (!self.held.values().any(|other| *other == vk)).then_some(vk)
    }
}
impl FramePresentation {
    pub(super) fn begin(&mut self) {
        self.release_image();
        self.status = None;
        self.stats.reset();
        self.rate_badge = None;
    }
    pub(super) fn release_image(&mut self) {
        self.snapshot = None;
        self.texture = None;
        self.uploaded_image_id = None;
    }
}
impl StylusInput {
    pub(super) fn clear_motion(&mut self) {
        self.keyboard.clear();
        self.gamepad.clear();
        self.touch = [0.; 4];
    }
}
impl GridSession {
    /// A preview is scoped to the requested launch, even when CE disables it.
    pub(super) fn begin(&mut self, id: &str, windows_ce: bool) {
        let requested = self.launch_id.take();
        self.live = !windows_ce && requested.as_deref() == Some(id);
    }
}
impl CardCache {
    pub(super) fn clear_artwork(&mut self) {
        self.icons.clear();
        self.identity.clear();
    }
    pub(super) fn clear_display(&mut self) {
        self.display.clear();
    }
    pub(super) fn clear_analysis(&mut self) {
        self.analysis.clear();
        self.clear_display();
    }
    pub(super) fn invalidate_identity(&mut self, id: &str) {
        self.identity.remove(id);
    }
    pub(super) fn invalidate_display(&mut self, id: &str) {
        self.display.remove(id);
    }
    pub(super) fn invalidate_analysis(&mut self, id: &str) {
        self.analysis.remove(id);
    }
    pub(super) fn display_for(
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
    pub(super) fn details(&mut self, game: &GameEntry, root: &std::path::Path) -> GameAnalysis {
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

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
    pub(super) fn invalidate_settings(&mut self, id: &str) {
        self.display.remove(id);
        self.analysis.remove(id);
    }
    pub(super) fn metadata(
        &mut self,
        game: &GameEntry,
        root: &std::path::Path,
    ) -> &(bool, Option<String>) {
        self.identity
            .entry(game.id.clone())
            .or_insert_with(|| pocket_library::analysis::game_card_identity(game, root))
    }
    pub(super) fn icon(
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
    fn duplicate_bindings_release_only_the_last_control() {
        let mut pad = Gamepads::default();
        let a = (1, "South".to_string());
        let b = (2, "North".to_string());
        pad.held.insert(a.clone(), 42);
        pad.held.insert(b.clone(), 42);
        assert_eq!(pad.release(&a), None);
        assert_eq!(pad.release(&b), Some(42));
        assert_eq!(pad.release(&b), None);
    }
    #[test]
    fn retirement_preserves_summary_until_the_next_launch() {
        let mut frame = FramePresentation {
            status: Some("done".into()),
            uploaded_image_id: Some(12),
            ..Default::default()
        };
        frame.release_image();
        assert_eq!(frame.uploaded_image_id, None);
        assert_eq!(frame.status.as_deref(), Some("done"));
        frame.begin();
        assert!(frame.status.is_none());
    }
}
