//! Direct launcher actions, grouped into a compact two-row toolbar.
use eframe::egui::{self, Color32, RichText, Stroke, Ui, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Library,
    Import,
    Backup,
    Restore,
    Emulator,
    Game,
    Input,
    ActSync,
    Platforms,
    Upscale,
    Filter,
    Shaders,
    Rotation,
    Fullscreen,
    Screenshot,
    Recording,
    SaveSnapshot,
    RestoreSnapshot,
    About,
    Resume,
}

pub struct State<'a> {
    pub selected: Option<Action>,
    pub resume: bool,
    pub import: bool,
    pub backup: bool,
    pub game: bool,
    pub frame: bool,
    pub capture: bool,
    pub recording: bool,
    pub snapshot: bool,
    pub restore_snapshot: bool,
    pub snapshot_timestamp: Option<&'a str>,
    pub encoding: bool,
    pub upscale: bool,
    pub fullscreen: bool,
    pub filter: &'a str,
    pub filter_help: &'a str,
    pub rotation: u32,
}

fn button(ui: &mut Ui, action: Action, state: &State<'_>, width: f32) -> bool {
    use Action::*;
    let label = match action {
        Library => "Library (F8)".into(),
        Import => "Import".into(),
        Backup => "Backup".into(),
        Restore => "Restore".into(),
        Emulator => "Emulator".into(),
        Game => "Game options".into(),
        Input => "Input".into(),
        ActSync => "ActSync (F4)".into(),
        Platforms => "Platforms".into(),
        Upscale => "Upscale ×2".into(),
        Shaders => "Shaders (F3)".into(),
        Filter => format!("Scaling Filter (F9)\n{}", state.filter),
        Rotation => format!("Rotation: {}° (F7)", state.rotation),
        Fullscreen => "Fullscreen (F12)".into(),
        Screenshot => "Screenshot (F10)".into(),
        Recording if state.recording => "Stop video (F11)".into(),
        Recording if state.encoding => "Saving video…".into(),
        Recording => "Record video (F11)".into(),
        About => "About".into(),
        SaveSnapshot => "Save Snapshot (F5)".into(),
        RestoreSnapshot => "Restore Snapshot (F6)".into(),
        Resume => "Return to game".into(),
    };
    let enabled = match action {
        Import => state.import,
        Backup | Restore => state.backup,
        Game => state.game,
        Upscale | Rotation => state.frame,
        Filter => state.capture,
        Screenshot => state.capture,
        Recording => state.recording || (state.capture && !state.encoding),
        Resume => state.resume,
        SaveSnapshot => state.snapshot,
        RestoreSnapshot => state.restore_snapshot && state.snapshot_timestamp.is_some(),
        _ => true,
    };
    let active = state.selected == Some(action)
        || (action == Upscale && state.upscale)
        || (action == Fullscreen && state.fullscreen);
    let (fill, border) = if action == Recording && state.recording {
        (
            Color32::from_rgb(78, 32, 38),
            Color32::from_rgb(206, 78, 87),
        )
    } else if active {
        (
            Color32::from_rgb(40, 56, 70),
            Color32::from_rgb(96, 161, 201),
        )
    } else {
        (Color32::from_rgb(40, 44, 51), Color32::from_rgb(65, 70, 79))
    };
    ui.push_id(action, |ui| {
        let response = crate::controller_ui::add_sized_enabled(
            ui,
            enabled,
            Vec2::new(width, 32.0),
            egui::Button::new(label)
                .wrap(true)
                .rounding(4.0)
                .fill(fill)
                .stroke(Stroke::new(1.0, border)),
        );
        let response = match action {
            Library => response.on_hover_text("Return to the game library (F8)"),
            Import => response.on_hover_text("Import .CAB / .ZIP / .RAR / .VHD"),
            Backup => {
                response.on_hover_text("Save a ZIP backup of the library; stop the game first")
            }
            Restore => response.on_hover_text("Restore a ZIP library backup; stop the game first"),
            Shaders => response
                .on_hover_text("Click to open Shaders. Press F3 to toggle the display shader."),
            Filter => response.on_hover_text(format!(
                "{}\nActivate to select the next scaling filter",
                state.filter_help
            )),
            Rotation => response.on_hover_text("Next rotation: 0° → 90° → 180° → 270°"),
            Screenshot => response
                .on_hover_text("Save the displayed game pixels, with filtering and rotation"),
            SaveSnapshot | RestoreSnapshot => {
                if let Some(timestamp) = state.snapshot_timestamp {
                    response.on_hover_text(timestamp)
                } else {
                    response
                }
            }
            Recording => response
                .on_hover_text("Record the displayed game and audio; activate again to stop"),
            _ => response,
        };
        response.clicked()
    })
    .inner
}

fn group(
    ui: &mut Ui,
    title: &str,
    rows: &[&[Action]],
    column_width: f32,
    state: &State<'_>,
    selected: &mut Option<Action>,
) {
    ui.vertical(|ui| {
        const GAP: f32 = 6.0;
        ui.spacing_mut().item_spacing = Vec2::splat(GAP);
        let columns = rows.iter().map(|row| row.len()).max().unwrap_or(0).max(1);
        let span = (column_width + GAP) * columns as f32;
        ui.set_width(span - GAP);
        ui.label(
            RichText::new(title)
                .size(11.0)
                .color(Color32::from_gray(163)),
        );
        for &row in rows.iter().filter(|row| !row.is_empty()) {
            ui.horizontal(|ui| {
                let width = span / row.len() as f32 - GAP;
                for action in row {
                    if button(ui, *action, state, width) {
                        *selected = Some(*action);
                    }
                }
            });
        }
    });
}

fn separator(ui: &mut Ui) {
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, 88.0), egui::Sense::hover());
    ui.painter().line_segment(
        [rect.left_top(), rect.left_bottom()],
        Stroke::new(1.0, Color32::from_gray(65)),
    );
    ui.add_space(6.0);
}

pub const NAV_HINT: &str =
    "D-pad / left stick ↑↓: navigate   ←→: adjust   {South}: open / select   {North}: back   Left/right trigger: toolbar   L3: switch section";

pub fn show_hint(ctx: &egui::Context, hint: &str) {
    // A bottom panel otherwise starts with the previous frame's height and
    // clips the last line after a resize or controller label change.
    let frame = egui::Frame::side_top_panel(&ctx.style());
    let margin = frame.total_margin().sum();
    let width = (ctx.available_rect().width() - margin.x).max(1.0);
    let text = crate::controller_labels::text(ctx, hint);
    let galley = ctx.fonts(|fonts| {
        fonts.layout(
            text,
            egui::FontId::proportional(12.0),
            Color32::from_gray(175),
            width,
        )
    });
    egui::TopBottomPanel::bottom("controller_hint")
        .frame(frame)
        .exact_height(galley.size().y + margin.y)
        .show(ctx, |ui| {
            ui.label(galley);
        });
}

pub struct Output {
    pub action: Option<Action>,
}

pub fn show(ui: &mut Ui, state: &State<'_>) -> Output {
    use Action::*;
    let mut action = None;
    egui::ScrollArea::horizontal()
        .id_source("main_toolbar_buttons")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                group(
                    ui,
                    "GAME LIBRARY",
                    &[
                        &[Library, Import],
                        if state.resume {
                            &[Resume]
                        } else {
                            &[Backup, Restore]
                        },
                    ],
                    80.0,
                    state,
                    &mut action,
                );
                separator(ui);
                group(
                    ui,
                    "SETTINGS",
                    &[&[Emulator, Game], &[Input, Platforms]],
                    98.0,
                    state,
                    &mut action,
                );
                separator(ui);
                group(
                    ui,
                    "FEATURES",
                    &[
                        &[Upscale, Filter, Rotation, Shaders],
                        &[Fullscreen, Screenshot, Recording, ActSync],
                    ],
                    123.0,
                    state,
                    &mut action,
                );
                separator(ui);
                if state.snapshot || state.restore_snapshot {
                    group(
                        ui,
                        "SNAPSHOT",
                        &[&[SaveSnapshot], &[RestoreSnapshot]],
                        128.0,
                        state,
                        &mut action,
                    );
                    separator(ui);
                }
                group(ui, "ABOUT", &[&[About]], 80.0, state, &mut action);
            });
        });
    ui.separator();
    Output { action }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller_ui::{self, Navigation};

    fn state() -> State<'static> {
        State {
            selected: None,
            resume: false,
            import: true,
            backup: true,
            game: true,
            frame: true,
            capture: true,
            recording: false,
            snapshot: false,
            restore_snapshot: false,
            snapshot_timestamp: None,
            encoding: false,
            upscale: true,
            fullscreen: false,
            filter: "Reconstruction",
            filter_help: "GPU reconstruction",
            rotation: 270,
        }
    }

    fn frame(
        ctx: &egui::Context,
        nav: &mut Navigation,
        state: &State<'_>,
        width: f32,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<Action>, egui::Id) {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(width, 400.0),
            )),
            events,
            ..Default::default()
        };
        nav.prepare_input(ctx, &mut raw, true);
        let mut action = None;
        let mut page = egui::Id::NULL;
        let output = ctx.run(raw, |ctx| {
            controller_ui::begin_frame(ctx);
            egui::TopBottomPanel::top("toolbar_test").show(ctx, |ui| {
                controller_ui::toolbar_scope(ui, |ui| action = show(ui, state).action)
            });
            egui::CentralPanel::default().show(ctx, |ui| {
                controller_ui::page_scope(ui, "toolbar_test_page", |ui| {
                    page = controller_ui::button(ui, "Page control").id
                })
            });
            nav.show(ctx);
        });
        (output, action, page)
    }

    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> egui::Rect {
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, text)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|shape| find(&shape.shape, text))
            .unwrap_or_else(|| panic!("missing toolbar text: {text}"))
    }

    fn click(
        ctx: &egui::Context,
        nav: &mut Navigation,
        state: &State<'_>,
        point: egui::Pos2,
    ) -> Option<Action> {
        let event = |pressed| egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let width = ctx.screen_rect().width();
        frame(
            ctx,
            nav,
            state,
            width,
            vec![egui::Event::PointerMoved(point), event(true)],
        );
        frame(ctx, nav, state, width, vec![event(false)]).1
    }

    #[test]
    fn grouped_buttons_have_current_modes_and_no_overlapping_labels() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let (output, _, _) = frame(&ctx, &mut nav, &state(), 1280.0, vec![]);
        let labels = [
            "Library (F8)",
            "Import",
            "Backup",
            "Restore",
            "Emulator",
            "Game options",
            "Input",
            "Platforms",
            "Upscale ×2",
            "Scaling Filter (F9)\nReconstruction",
            "Rotation: 270° (F7)",
            "Shaders (F3)",
            "Fullscreen (F12)",
            "Screenshot (F10)",
            "Record video (F11)",
            "ActSync (F4)",
            "About",
        ];
        let rects: Vec<_> = labels
            .iter()
            .map(|label| text_rect(&output.shapes, label))
            .collect();
        for (i, rect) in rects.iter().enumerate() {
            assert!(
                rect.height() <= 32.,
                "{} uses more than two lines: {:?}",
                labels[i],
                rect
            );
            for (j, other) in rects.iter().enumerate().skip(i + 1) {
                assert!(
                    !rect.intersects(*other),
                    "{} overlaps {}",
                    labels[i],
                    labels[j]
                );
            }
        }
        assert!(
            text_rect(&output.shapes, "GAME LIBRARY").left()
                < text_rect(&output.shapes, "SETTINGS").left()
        );
        assert!(
            text_rect(&output.shapes, "FEATURES").left()
                < text_rect(&output.shapes, "ABOUT").left()
        );
        assert_eq!(
            click(
                &ctx,
                &mut nav,
                &state(),
                text_rect(&output.shapes, "Scaling Filter (F9)\nReconstruction").center()
            ),
            Some(Action::Filter)
        );
    }

    #[test]
    fn snapshot_and_about_fit_at_standard_window_width() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut state = state();
        state.snapshot = true;
        state.restore_snapshot = true;
        state.snapshot_timestamp = Some("2026-11-16 20:00:00 UTC");
        let (output, _, _) = frame(&ctx, &mut nav, &state, 1240.0, vec![]);
        for (label, action) in [
            ("Scaling Filter (F9)\nReconstruction", Action::Filter),
            ("Save Snapshot (F5)", Action::SaveSnapshot),
            ("Restore Snapshot (F6)", Action::RestoreSnapshot),
            ("Platforms", Action::Platforms),
            ("Shaders (F3)", Action::Shaders),
            ("ActSync (F4)", Action::ActSync),
            ("Screenshot (F10)", Action::Screenshot),
            ("Record video (F11)", Action::Recording),
            ("About", Action::About),
        ] {
            let rect = text_rect(&output.shapes, label);
            assert!(rect.right() < 1240.0, "{label} is clipped");
            assert_eq!(click(&ctx, &mut nav, &state, rect.center()), Some(action));
        }
    }

    #[test]
    fn returning_to_a_running_game_does_not_add_a_toolbar_row() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut state = state();
        state.snapshot = true;
        let (library, _, _) = frame(&ctx, &mut nav, &state, 640.0, vec![]);
        state.resume = true;
        state.backup = false;
        let (running, _, _) = frame(&ctx, &mut nav, &state, 640.0, vec![]);
        let resume = text_rect(&running.shapes, "Return to game");
        assert!(resume.left() >= 0.0 && resume.right() < 640.0);
        assert!(resume.top() >= text_rect(&running.shapes, "Library (F8)").bottom());
        assert_eq!(
            text_rect(&library.shapes, "Page control").top(),
            text_rect(&running.shapes, "Page control").top()
        );
        assert_eq!(
            click(&ctx, &mut nav, &state, resume.center()),
            Some(Action::Resume)
        );
    }

    #[test]
    fn recording_state_is_red_and_saving_state_cannot_start_another_recording() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let mut state = state();
        state.recording = true;
        let (output, _, _) = frame(&ctx, &mut nav, &state, 1280.0, vec![]);
        let point = text_rect(&output.shapes, "Stop video (F11)").center();
        fn red(shape: &egui::Shape, point: egui::Pos2) -> bool {
            match shape {
                egui::Shape::Rect(rect) => {
                    rect.rect.contains(point) && rect.fill == Color32::from_rgb(78, 32, 38)
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| red(shape, point)),
                _ => false,
            }
        }
        assert!(output.shapes.iter().any(|shape| red(&shape.shape, point)));
        assert_eq!(
            click(&ctx, &mut nav, &state, point),
            Some(Action::Recording)
        );
        state.recording = false;
        state.encoding = true;
        let (output, _, _) = frame(&ctx, &mut nav, &state, 1280.0, vec![]);
        assert_eq!(
            click(
                &ctx,
                &mut nav,
                &state,
                text_rect(&output.shapes, "Saving video…").center()
            ),
            None
        );
    }

    #[test]
    fn navigation_hint_wraps_without_clipping_the_last_command() {
        let ctx = egui::Context::default();
        crate::controller_labels::install_symbol_fallback(&ctx);
        for width in [360., 1280., 360.] {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(width, 480.),
                )),
                ..Default::default()
            };
            let output = ctx.run(raw, |ctx| show_hint(ctx, NAV_HINT));
            let (clip, galley) = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text().ends_with("L3: switch section") => {
                        Some((s.clip_rect, t))
                    }
                    _ => None,
                })
                .expect("complete navigation legend");
            let bounds = egui::Rect::from_min_size(galley.pos, galley.galley.size());
            assert!(clip.contains_rect(bounds), "{clip:?} {bounds:?}");
            assert_eq!(galley.galley.rows.len() > 1, width == 360.);
        }
    }

    #[test]
    fn triggers_cycle_enabled_buttons_without_activating_them() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let state = State {
            backup: false,
            game: false,
            ..state()
        };
        frame(&ctx, &mut nav, &state, 1280.0, vec![]);
        for (control, label) in [
            ("RightTrigger2", "Library (F8)"),
            ("LeftTrigger2", "About"),
            ("RightTrigger2", "Library (F8)"),
            ("RightTrigger2", "Import"),
            ("RightTrigger2", "Emulator"),
            ("RightTrigger2", "Input"),
            ("LeftTrigger2", "Emulator"),
            ("LeftTrigger2", "Import"),
        ] {
            nav.press(control);
            let (out, action, _) = frame(&ctx, &mut nav, &state, 1280.0, vec![]);
            assert!(action.is_none());
            let response = ctx
                .read_response(ctx.memory(|m| m.focused()).unwrap())
                .unwrap();
            assert!(
                response
                    .rect
                    .contains(text_rect(&out.shapes, label).center()),
                "{label}"
            );
        }
        nav.press("South");
        assert_eq!(
            frame(&ctx, &mut nav, &state, 1280.0, vec![]).1,
            Some(Action::Import)
        );
    }

    #[test]
    fn controller_moves_between_real_rows_and_l3_returns_to_page() {
        let ctx = egui::Context::default();
        let mut nav = Navigation::default();
        let state = state();
        let (_, _, page) = frame(&ctx, &mut nav, &state, 1280.0, vec![]);
        ctx.memory_mut(|m| m.request_focus(page));
        frame(&ctx, &mut nav, &state, 1280.0, vec![]);
        nav.press("LeftThumb");
        let (output, _, _) = frame(&ctx, &mut nav, &state, 1280.0, vec![]);
        let focused = ctx
            .read_response(ctx.memory(|m| m.focused()).unwrap())
            .unwrap();
        assert!(focused
            .rect
            .contains(text_rect(&output.shapes, "Library (F8)").center()));
        nav.press("DPadDown");
        let (output, _, _) = frame(&ctx, &mut nav, &state, 1280.0, vec![]);
        nav.release("DPadDown");
        let focused = ctx
            .read_response(ctx.memory(|m| m.focused()).unwrap())
            .unwrap();
        assert!(focused
            .rect
            .contains(text_rect(&output.shapes, "Backup").center()));
        for label in [
            "Restore",
            "Input",
            "Platforms",
            "Fullscreen (F12)",
            "Screenshot (F10)",
            "Record video (F11)",
            "ActSync (F4)",
        ] {
            nav.press("DPadRight");
            let (output, _, _) = frame(&ctx, &mut nav, &state, 1280.0, vec![]);
            nav.release("DPadRight");
            let focused = ctx
                .read_response(ctx.memory(|m| m.focused()).unwrap())
                .unwrap();
            assert!(
                focused
                    .rect
                    .contains(text_rect(&output.shapes, label).center()),
                "{label}"
            );
        }
        nav.press("LeftThumb");
        frame(&ctx, &mut nav, &state, 1280.0, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(page));
    }

    #[test]
    fn narrow_windows_keep_the_toolbar_bounded_and_reveal_controller_focus() {
        for width in [360.0, 800.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut nav = Navigation::default();
            let state = state();
            let (output, _, page) = frame(&ctx, &mut nav, &state, width, vec![]);
            assert!(
                text_rect(&output.shapes, "Page control").top() < 135.0,
                "toolbar grew beyond two rows"
            );
            ctx.memory_mut(|m| m.request_focus(page));
            nav.press("LeftThumb");
            frame(&ctx, &mut nav, &state, width, vec![]);
            for _ in 0..8 {
                nav.press("DPadRight");
                frame(&ctx, &mut nav, &state, width, vec![]);
                nav.release("DPadRight");
            }
            for _ in 0..12 {
                frame(&ctx, &mut nav, &state, width, vec![]);
            }
            let (output, _, _) = frame(&ctx, &mut nav, &state, width, vec![]);
            let rect = text_rect(&output.shapes, "About");
            assert!(
                rect.center().x >= 0.0 && rect.center().x <= width,
                "controller focus must reveal the button"
            );
        }
    }
}
