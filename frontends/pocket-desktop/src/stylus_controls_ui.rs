use super::*;
use pocket_library::stylus_grid::{ControlsMode, HostInput, StylusGrid, TouchAction};

// Assignment labels and status messages must not change the modal bounds.
fn editor_window<'a>(ctx: &egui::Context, title: &str) -> egui::Window<'a> {
    let size = (ctx.available_rect().size() - Vec2::splat(48.0))
        .min(Vec2::new(600.0, 680.0))
        .max(Vec2::splat(100.0));
    egui::Window::new(title)
        .id(egui::Id::new("stylus_controls_editor"))
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
        .fixed_size(size)
}

pub(super) struct StylusEditor {
    pub waiting: Option<usize>,
    selected: Option<usize>,
    message: String,
    testing: bool,
    preview: pocket_core::kernel::touch_steering::TouchSteering,
    axes: (i16, i16),
    point: (f32, f32),
    portrait: bool,
    capture_held: std::collections::HashSet<String>,
    captured_until_up: std::collections::HashSet<String>,
    modifiers: [bool; 4],
}
impl StylusEditor {
    pub fn reserved_input_attempt(&mut self) {
        self.message = "This input is reserved by PocketHLE-Reborn. Choose another input.".into();
    }
    pub fn new(testing: bool, portrait: bool) -> Self {
        Self {
            waiting: None,
            selected: None,
            message: String::new(),
            testing,
            preview: Default::default(),
            axes: (0, 0),
            point: (0.5, 0.5),
            portrait,
            capture_held: Default::default(),
            captured_until_up: Default::default(),
            modifiers: [false; 4],
        }
    }
    fn preview_event(&mut self, e: Option<InputEvent>) {
        if let Some(InputEvent::PointerDown { x, y } | InputEvent::PointerMove { x, y }) = e {
            self.point = (f32::from(x) / 400.0, f32::from(y) / 400.0);
        }
    }
    pub fn owns_stick_input(&self, control: &str) -> bool {
        self.testing || self.waiting.is_some() || self.captured_until_up.contains(control)
    }
    pub fn axis(&mut self, horizontal: bool, value: f32) {
        let v = (value.clamp(-1.0, 1.0) * 1000.0) as i16;
        if horizontal {
            self.axes.0 = v;
        } else {
            self.axes.1 = v;
        }
        let e = self.preview.position(self.axes.0, self.axes.1, 0, 400, 400);
        self.preview_event(e);
    }
    fn key(&mut self, vk: u16, down: bool) {
        let e = if down {
            InputEvent::KeyDown { vk }
        } else {
            InputEvent::KeyUp { vk }
        };
        let e = self.preview.input(e, 0, 400, 400);
        self.preview_event(e);
    }
}
impl PocketLauncher {
    fn grid_settings(&self) -> Option<&pocket_library::stylus_grid::StylusGrid> {
        (self.screen == Screen::Run
            && !self.running_is_gizmondo
            && self.running_controls_mode == ControlsMode::Grid)
            .then_some(&self.running_stylus_grid)
    }
    pub(super) fn grid_assigned(&self, input: &HostInput) -> bool {
        if matches!(input,HostInput::Keyboard(key) if self.library.config().stylus_keyboard_reserved(key))
        {
            return false;
        }

        self.grid_settings().is_some_and(|s| {
            s.cell_for(input, self.library.config().gamepad_fullscreen.as_deref())
                .is_some()
        })
    }
    fn send_grid_action(&self, action: TouchAction) {
        let Some(frame) = self.presentation.frame() else {
            return;
        };
        let (x, y) = match action {
            TouchAction::Down(x, y) | TouchAction::Move(x, y) | TouchAction::Up(x, y) => (x, y),
        };
        let (x, y) = pocket_library::stylus_grid::guest_point(
            x,
            y,
            rotation_turns(self.game_rotation),
            frame.width,
            frame.height,
        );
        self.send_input(match action {
            TouchAction::Down(..) => InputEvent::PointerDown { x, y },
            TouchAction::Move(..) => InputEvent::PointerMove { x, y },
            TouchAction::Up(..) => InputEvent::PointerUp { x, y },
        });
    }
    pub(super) fn cancel_grid(&mut self) {
        if let Some(action) = self.grid.cancel() {
            self.send_grid_action(action);
        }
    }
    pub(super) fn route_grid(&mut self, input: HostInput, down: bool) -> bool {
        if matches!(&input,HostInput::Keyboard(key) if self.library.config().stylus_keyboard_reserved(key))
        {
            return false;
        }

        let Some(mut grid) = self.grid_settings().cloned() else {
            return false;
        };
        // A physical touch owns the stylus until it is released. Assigned buttons
        // remain muted; they need a fresh press afterwards to begin a new stroke.
        if self.stylus.primary_held() {
            return grid
                .cell_for(&input, self.library.config().gamepad_fullscreen.as_deref())
                .is_some();
        }
        if let Some(frame) = self.presentation.frame() {
            let quarter_turn = !rotation_turns(self.game_rotation).is_multiple_of(2);
            grid.orient((frame.height > frame.width) ^ quarter_turn);
        }
        let (consumed, action) = self.grid.route(
            &grid,
            input,
            down,
            self.library.config().gamepad_fullscreen.as_deref(),
        );
        if let Some(action) = action {
            if matches!(action, TouchAction::Down(..)) {
                self.stylus.cancel_click();
            }
            self.send_grid_action(action);
        }
        consumed
    }
    pub(super) fn grid_modifier_edges(&mut self, ctx: &egui::Context) -> Vec<(HostInput, bool)> {
        let mods = ctx.input(|i| i.modifiers);
        let now = [mods.shift, mods.ctrl, mods.alt, mods.mac_cmd];
        let editor = self.stylus.editor_mut().map(|editor| &mut editor.modifiers);
        self.grid.modifier_edges(now, editor)
    }
    pub(super) fn route_grid_axis(&mut self, right: bool, horizontal: bool, value: f32) {
        let prefix = if right { "RightStick" } else { "LeftStick" };
        let (neg, pos) = if horizontal {
            ("Left", "Right")
        } else {
            ("Up", "Down")
        };
        // Release before pressing so a sign change never briefly selects both sides.
        let mut edges = vec![
            (format!("{prefix}{neg}"), -value),
            (format!("{prefix}{pos}"), value),
        ];
        edges.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (name, strength) in edges {
            let input = HostInput::Controller(name);
            let down = self.grid.axis_pressed(&input, strength);
            self.route_grid(input, down);
        }
    }
    pub(super) fn capture_grid_axis(
        &mut self,
        ctx: &egui::Context,
        right: bool,
        horizontal: bool,
        value: f32,
    ) -> bool {
        let Some(editor) = self.stylus.editor_mut() else {
            return false;
        };
        let prefix = if right { "RightStick" } else { "LeftStick" };
        let (negative, positive) = if horizontal {
            ("Left", "Right")
        } else {
            ("Up", "Down")
        };
        let mut pressed = None;
        for (direction, strength) in [(negative, -value), (positive, value)] {
            let name = format!("{prefix}{direction}");
            if strength >= 0.18 {
                if editor.capture_held.insert(name.clone()) {
                    pressed = Some(name);
                }
            } else if strength < 0.14 {
                editor.capture_held.remove(&name);
                editor.captured_until_up.remove(&name);
            }
        }
        let consume = !editor.testing || right;
        if editor.waiting.is_some() {
            if let Some(name) = pressed {
                if let Some(editor) = self.stylus.editor_mut() {
                    editor.captured_until_up.insert(name.clone());
                }
                self.stylus_editor_input(HostInput::Controller(name), true);
            }
        }
        ctx.request_repaint();
        consume
    }
    fn stylus_editor_input(&mut self, input: HostInput, down: bool) -> bool {
        let Some(mut editor) = self.stylus.take_editor() else {
            return false;
        };
        if editor.testing {
            let vk = match &input {
                HostInput::Keyboard(n) => self.library.config().keybindings.vk_for_key(n),
                HostInput::Controller(n) => self
                    .library
                    .config()
                    .gamepad_bindings
                    .get(n)
                    .map(|b| b.vk()),
            };
            if let Some(vk) = vk {
                editor.key(vk, down);
            }
        } else if down {
            if let Some(cell) = editor.waiting {
                let grid = &mut self.running_stylus_grid;
                if matches!(&input,HostInput::Keyboard(key) if self.library.config().stylus_keyboard_reserved(key))
                {
                    editor.message="This key is currently assigned to the stylus. Reassign it in Keyboard bindings before using it in a grid.".into();
                    self.stylus.open_editor(editor);
                    return true;
                }
                match grid.bind(
                    cell,
                    input,
                    self.library.config().gamepad_fullscreen.as_deref(),
                ) {
                    Ok(()) => {
                        editor.waiting = None;
                        editor.message = "Assigned.".into();
                        self.grid.mark_dirty();
                    }
                    Err(error) => editor.message = error.into(),
                }
            }
        }
        self.stylus.open_editor(editor);
        true
    }
    pub(super) fn stylus_editor_keyboard(&mut self, ctx: &egui::Context) -> bool {
        if self.screen != Screen::GameSettings && !(self.grid.live() && self.screen == Screen::Run)
        {
            self.stylus.close_editor();
            return false;
        }
        if self.screen == Screen::GameSettings && self.grid.preview() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.grid.show_preview(false);
                self.controller_ui.stop_repeat();
            }
            return true;
        }
        if self.stylus.editor().is_none() {
            return false;
        }
        if !ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
            if let Some(e) = self.stylus.editor_mut() {
                e.preview.cancel();
                e.axes = (0, 0);
                e.modifiers = [false; 4];
                e.point = (0.5, 0.5);
            }
            return true;
        }
        let swallow = self
            .stylus
            .editor()
            .is_some_and(|e| e.waiting.is_some() || e.testing);
        for (input, down) in self.grid_modifier_edges(ctx) {
            self.stylus_editor_input(input, down);
        }
        for event in ctx.input(|i| i.events.clone()) {
            if let egui::Event::Key {
                key,
                pressed,
                repeat,
                ..
            } = event
            {
                if pressed && repeat {
                    continue;
                }
                if key == egui::Key::Escape {
                    if pressed {
                        if self.stylus.editor().is_some_and(|e| e.waiting.is_some()) {
                            if let Some(e) = self.stylus.editor_mut() {
                                e.waiting = None;
                                e.message = "Assignment cancelled.".into();
                            }
                        } else if self.grid.live() && self.screen == Screen::Run {
                            self.toggle_live_grid();
                        } else {
                            self.stylus.close_editor();
                        }
                    }
                } else {
                    self.stylus_editor_input(HostInput::Keyboard(key.name().into()), pressed);
                }
            }
        }
        if swallow {
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(
                        e,
                        egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Paste(_)
                    )
                })
            });
        }
        true
    }
    pub(super) fn stylus_editor_pad(
        &mut self,
        ctx: &egui::Context,
        control: &str,
        down: bool,
    ) -> bool {
        let Some(editor) = self.stylus.editor() else {
            return false;
        };
        if !down {
            self.controller_ui.release(control);
        }
        if editor.waiting.is_some() || editor.testing {
            if down && control == "North" && editor.testing {
                self.stylus.close_editor();
            } else {
                self.stylus_editor_input(HostInput::Controller(control.into()), down);
            }
        } else if down {
            if control == "North" {
                if !self.controller_ui.back(ctx) {
                    self.toggle_live_grid();
                }
            } else if matches!(control, "Start" | "Select" | "Mode" | "Misc1") {
                if let Some(e) = self.stylus.editor_mut() {
                    e.message = "Reserved PocketHLE-Reborn input.".into();
                }
            } else {
                self.controller_ui.press(control);
            }
        } else {
            self.controller_ui.release(control);
        }
        ctx.request_repaint();
        true
    }
    fn live_grid_portrait(&self) -> bool {
        self.presentation.frame().is_some_and(|frame| {
            (frame.height > frame.width) ^ self.game_rotation.is_quarter_turn()
        })
    }

    fn save_live_grid(&mut self) -> bool {
        if !self.grid.dirty() {
            return true;
        }
        let Some(game) = self.running_game.as_ref() else {
            return false;
        };
        let id = &game.id;
        let Some(mut settings) = self.library.get(id).map(|game| game.settings.clone()) else {
            self.status = "Could not save touch grid: game not found.".into();
            return false;
        };
        settings.pocketpc_stylus_grid = self.running_stylus_grid.clone();
        if let Err(error) = self.library.update_settings(id, settings) {
            self.status = format!("Could not save touch grid: {error}");
            return false;
        }
        self.grid.mark_saved();
        true
    }

    fn toggle_live_grid(&mut self) {
        if self.stylus.editing() {
            if !self.save_live_grid() {
                if let Some(editor) = self.stylus.editor_mut() {
                    editor.message.clone_from(&self.status);
                }
                return;
            }
            self.stylus.close_editor();
            self.controller_ui.stop_repeat();
            self.stylus.take_primary();
            return;
        }
        self.release_all_keys();
        if let Some((x, y)) = self.stylus.take_primary() {
            self.send_input(InputEvent::PointerUp { x, y });
        }
        let portrait = self.live_grid_portrait();
        self.running_stylus_grid.orient(portrait);
        self.stylus.open_editor(StylusEditor::new(false, portrait));
    }

    fn resize_live_grid(&mut self, columns: u8, rows: u8) {
        if (columns, rows)
            == (
                self.running_stylus_grid.columns,
                self.running_stylus_grid.rows,
            )
        {
            return;
        }
        self.cancel_grid();
        self.running_stylus_grid.resize(columns, rows);
        self.grid.mark_dirty();
        if let Some(editor) = self.stylus.editor_mut() {
            editor.selected = None;
            editor.waiting = None;
            editor.message = "Grid size changed. Assignments cleared.".into();
        } else {
            self.save_live_grid();
        }
    }

    pub(super) fn live_grid_chord(&mut self, control: &str, down: bool) -> bool {
        let index = match control {
            "LeftTrigger" => 0,
            "RightTrigger" => 1,
            "LeftTrigger2" => 2,
            "RightTrigger2" => 3,
            "LeftThumb" => 4,
            "RightThumb" => 5,
            _ => return false,
        };
        if self.grid.chord_pressed(index, down) {
            if index >= 4 {
                if let Some(cell) = self.stylus.editor_mut().and_then(|editor| {
                    editor.waiting = None;
                    editor.message = "Assignment cleared.".into();
                    editor.selected
                }) {
                    self.running_stylus_grid
                        .bindings
                        .retain(|binding| binding.cell != cell);
                    self.grid.mark_dirty();
                }
            } else if index >= 2 {
                if !self.stylus.editing() {
                    self.toggle_live_grid();
                }
            } else {
                let grid = &self.running_stylus_grid;
                let size = (grid.columns.max(grid.rows), grid.columns.min(grid.rows));
                let sizes = pocket_library::stylus_grid::StylusGrid::SIZES;
                let next = sizes
                    .iter()
                    .position(|candidate| *candidate == size)
                    .map_or(0, |i| (i + 1) % sizes.len());
                let (columns, rows) = sizes[next];
                let (columns, rows) = if self.live_grid_portrait() {
                    (rows, columns)
                } else {
                    (columns, rows)
                };
                self.resize_live_grid(columns, rows);
            }
        }
        true
    }

    pub(super) fn ui_live_grid(&mut self, ui: &mut egui::Ui, rect: Rect, controls_top: f32) {
        let portrait = self.live_grid_portrait();
        if (self.running_stylus_grid.columns < self.running_stylus_grid.rows) != portrait {
            self.cancel_grid();
            self.running_stylus_grid.orient(portrait);
            if let Some(editor) = self.stylus.editor_mut() {
                editor.selected = None;
                editor.waiting = None;
            }
        }
        let (columns, rows) = (
            self.running_stylus_grid.columns,
            self.running_stylus_grid.rows,
        );
        let editing = self.stylus.editing();
        if editing {
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(153));
        }
        let clip = ui.clip_rect();
        let center = rect.center().x.clamp(clip.left(), clip.right());
        let half_width = (center - clip.left()).min(clip.right() - center);
        let controls = Rect::from_center_size(
            Pos2::new(center, controls_top + 30.0),
            Vec2::new((2.0 * half_width - 16.0).max(1.0), 52.0),
        );
        crate::controller_ui::page_scope(ui, "live_grid", |ui| {
            for row in 0..rows {
                for column in 0..columns {
                    let size = rect.size() / Vec2::new(columns.into(), rows.into());
                    let cell_rect = Rect::from_min_size(
                        rect.min + size * Vec2::new(column.into(), row.into()),
                        size,
                    );
                    let cell = usize::from(row) * usize::from(columns) + usize::from(column);
                    let binding = self
                        .running_stylus_grid
                        .bindings
                        .iter()
                        .find(|binding| binding.cell == cell);
                    let label = binding
                        .map(|binding| crate::controller_labels::grid(ui.ctx(), &binding.input))
                        .unwrap_or_else(|| (cell + 1).to_string());
                    ui.painter().rect_stroke(
                        cell_rect,
                        0.0,
                        egui::Stroke::new(1.0, Color32::from_white_alpha(150)),
                    );
                    ui.painter().text(
                        cell_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        label,
                        egui::FontId::proportional(12.0),
                        Color32::WHITE,
                    );
                    if editing {
                        ui.allocate_ui_at_rect(cell_rect, |ui| {
                            let response = crate::controller_ui::add_sized_enabled(
                                ui,
                                true,
                                cell_rect.size(),
                                egui::Button::new(" ").frame(false),
                            );
                            if response.has_focus() {
                                if let Some(editor) = self.stylus.editor_mut() {
                                    if editor.waiting.is_none() {
                                        editor.selected = Some(cell);
                                    }
                                }
                            }
                            if response.has_focus()
                                || self
                                    .stylus
                                    .editor()
                                    .is_some_and(|editor| editor.selected == Some(cell))
                            {
                                ui.painter().rect_stroke(
                                    cell_rect.shrink(2.0),
                                    0.0,
                                    egui::Stroke::new(2.0, Color32::LIGHT_BLUE),
                                );
                            }
                            if response.clicked() {
                                if let Some(editor) = self.stylus.editor_mut() {
                                    editor.selected = Some(cell);
                                    editor.waiting = Some(cell);
                                    editor.message = "Press an input to assign it.".into();
                                }
                            }
                        });
                    }
                }
            }
            ui.allocate_ui_at_rect(controls, |ui| {
                let row_width_id = ui.id().with("live_grid_controls_width");
                let row_width = ui
                    .data_mut(|data| data.get_temp::<f32>(row_width_id))
                    .unwrap_or(202.0);
                ui.horizontal(|ui| {
                    let padding = ((ui.available_width() - row_width) / 2.0).max(0.0);
                    if padding > 0.0 {
                        ui.add_space(padding);
                    }
                    let row = ui.horizontal(|ui| {
                        crate::controller_ui::ComboBox::from_id_source("live_grid_size")
                            .selected_text(format!("{columns} × {rows}"))
                            .show_ui(ui, |ui| {
                                for (c, r) in pocket_library::stylus_grid::StylusGrid::SIZES {
                                    let (c, r) = if portrait { (r, c) } else { (c, r) };
                                    if crate::controller_ui::button(ui, format!("{c} × {r}"))
                                        .clicked()
                                    {
                                        self.resize_live_grid(c, r);
                                    }
                                }
                            });
                        let label = if editing {
                            "Resume Game"
                        } else {
                            "Configure Grid"
                        };
                        if crate::controller_ui::button(ui, label).clicked() {
                            self.toggle_live_grid();
                        }
                        if !editing {
                            return;
                        }
                        let clear = crate::controller_ui::add_enabled(
                            ui,
                            !self.running_stylus_grid.bindings.is_empty(),
                            egui::Button::new("Clear Grid"),
                        );
                        let selected = self.stylus.editor().and_then(|e| e.selected).unwrap_or(0);
                        crate::controller_ui::grid_layout(
                            ui.ctx(),
                            columns.into(),
                            rows.into(),
                            selected,
                            &clear,
                        );
                        if clear.clicked() {
                            self.running_stylus_grid.bindings.clear();
                            self.grid.mark_dirty();
                            if let Some(editor) = self.stylus.editor_mut() {
                                editor.waiting = None;
                                editor.message = "Grid cleared.".into();
                            }
                        }
                    });
                    ui.data_mut(|data| data.insert_temp(row_width_id, row.response.rect.width()));
                });
                ui.vertical_centered(|ui| {
                    ui.small("L1 + R1  Grid size  ·  L2 + R2  Edit  ·  L3 + R3  Clear selected");
                    if let Some(editor) = self.stylus.editor() {
                        ui.label(&editor.message);
                    }
                });
            });
        });
    }

    pub(super) fn ui_grid_preview(&mut self, ctx: &egui::Context, grid: &StylusGrid) {
        let mut open = true;
        let mut done = false;
        editor_window(ctx, "View Grid")
            .open(&mut open)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "stylus_grid_preview", |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label(format!("{} × {}", grid.columns, grid.rows));
                        let columns = usize::from(grid.columns.max(1));
                        let rows = usize::from(grid.rows.max(1));
                        let max_height = (ctx.available_rect().height() - 150.0).max(64.0);
                        let side = (ui.available_width() / columns as f32)
                            .min(max_height / rows as f32)
                            .clamp(14.0, 70.0);
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(side * columns as f32, side * rows as f32),
                            Sense::hover(),
                        );
                        for row in 0..rows {
                            for column in 0..columns {
                                let cell = row * columns + column;
                                let rect = Rect::from_min_size(
                                    rect.min + Vec2::new(column as f32 * side, row as f32 * side),
                                    Vec2::splat(side),
                                );
                                let label = grid
                                    .bindings
                                    .iter()
                                    .find(|binding| binding.cell == cell)
                                    .map(|binding| {
                                        crate::controller_labels::grid(ctx, &binding.input)
                                    })
                                    .unwrap_or_else(|| (cell + 1).to_string());
                                ui.painter().rect_stroke(
                                    rect,
                                    0.0,
                                    egui::Stroke::new(1.0, Color32::GRAY),
                                );
                                ui.painter()
                                    .with_clip_rect(ui.clip_rect().intersect(rect))
                                    .text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        &label,
                                        egui::FontId::proportional(11.0),
                                        Color32::WHITE,
                                    );
                                ui.interact(rect, ui.id().with(cell), Sense::hover())
                                    .on_hover_text(label);
                            }
                        }
                        done = crate::controller_ui::button(ui, "Done").clicked();
                    });
                });
            });
        self.grid.show_preview(open && !done);
    }

    pub(super) fn ui_stylus_editor(&mut self, ctx: &egui::Context) {
        let Some(editor) = self.stylus.editor() else {
            return;
        };
        let mut open = true;
        let mut done = false;
        editor_window(ctx, "Test touch steering")
            .open(&mut open)
            .show(ctx, |ui| {
                crate::controller_ui::page_scope(ui, "stylus_steering_test", |ui| {
                    ui.label(
                        "Try your arrows / D-pad and left stick. Release to return to the centre.",
                    );
                    let ratio = if editor.portrait {
                        3.0 / 4.0
                    } else {
                        4.0 / 3.0
                    };
                    let max_height = (ctx.available_rect().height() - 260.0).clamp(130.0, 360.0);
                    let width = ui
                        .available_width()
                        .min(480.0)
                        .min(max_height * ratio)
                        .max(100.0);
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(width, width / ratio), Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(rect, 4.0, Color32::from_rgb(18, 32, 48));
                    painter.line_segment(
                        [
                            egui::pos2(rect.center().x, rect.top()),
                            egui::pos2(rect.center().x, rect.bottom()),
                        ],
                        egui::Stroke::new(1.0, Color32::GRAY),
                    );
                    painter.line_segment(
                        [
                            egui::pos2(rect.left(), rect.center().y),
                            egui::pos2(rect.right(), rect.center().y),
                        ],
                        egui::Stroke::new(1.0, Color32::GRAY),
                    );
                    painter.circle_filled(
                        rect.min
                            + Vec2::new(
                                editor.point.0 * rect.width(),
                                editor.point.1 * rect.height(),
                            ),
                        7.0,
                        Color32::from_rgb(255, 100, 65),
                    );
                    done = crate::controller_ui::button(ui, "Done").clicked();
                });
            });
        if !open || done {
            self.stylus.close_editor();
            self.controller_ui.stop_repeat();
        }
    }
}
